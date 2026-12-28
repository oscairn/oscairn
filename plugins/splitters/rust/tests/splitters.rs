// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Rust Split and Join through their exported clap_entry: parameters and their texts, state
//! (including the C++ build's text state), every mode, hostile events and states, and no allocation
//! while processing.
use oscairn_plugin::clap_sys::audio_buffer::clap_audio_buffer;
use oscairn_plugin::clap_sys::entry::clap_plugin_entry;
use oscairn_plugin::clap_sys::events::*;
use oscairn_plugin::clap_sys::ext::params::{clap_plugin_params, CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_STEPPED};
use oscairn_plugin::clap_sys::ext::state::{clap_plugin_state, CLAP_EXT_STATE};
use oscairn_plugin::clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use oscairn_plugin::clap_sys::host::clap_host;
use oscairn_plugin::clap_sys::plugin::clap_plugin;
use oscairn_plugin::clap_sys::process::{clap_process, clap_process_status, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_ERROR};
use oscairn_plugin::clap_sys::stream::{clap_istream, clap_ostream};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr};
use std::ptr::{null, null_mut};

struct Counting;
thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u32> = const { Cell::new(0) };
}
// SAFETY: System's allocator, with a thread-local count beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        // SAFETY: the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: the caller's, from alloc.
        unsafe { System.dealloc(p, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

const SPLIT_ID: &CStr = c"org.oscairn.split";
const JOIN_ID: &CStr = c"org.oscairn.join";

#[repr(C)]
#[derive(Clone, Copy)]
union Raw {
    header: clap_event_header,
    param: clap_event_param_value,
    note: clap_event_note,
    midi: clap_event_midi,
}

fn param_event(time: u32, id: u32, value: f64) -> Raw {
    let mut raw: Raw = unsafe { std::mem::zeroed() };
    raw.param = clap_event_param_value {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_param_value>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: id,
        cookie: null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    };
    raw
}

fn note_event(time: u32, key: i16, velocity: f64) -> Raw {
    let mut raw: Raw = unsafe { std::mem::zeroed() };
    raw.note = clap_event_note {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_note>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_NOTE_ON,
            flags: 0,
        },
        note_id: -1,
        port_index: 0,
        channel: 0,
        key,
        velocity,
    };
    raw
}

fn midi_event(time: u32, data: [u8; 3]) -> Raw {
    let mut raw: Raw = unsafe { std::mem::zeroed() };
    raw.midi = clap_event_midi {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_midi>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_MIDI,
            flags: 0,
        },
        port_index: 0,
        data,
    };
    raw
}

unsafe extern "C" fn no_extension(_: *const clap_host, _: *const c_char) -> *const c_void {
    null()
}
unsafe extern "C" fn no_op(_: *const clap_host) {}
struct ListCtx {
    events: *const Raw,
    count: u32,
}
unsafe extern "C" fn list_size(l: *const clap_input_events) -> u32 {
    // SAFETY: our list, its ctx a pointer to our ListCtx.
    unsafe { (*(*l).ctx.cast::<ListCtx>()).count }
}
unsafe extern "C" fn list_get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
    // SAFETY: our list, its ctx a pointer to our ListCtx.
    let ctx = unsafe { &*(*l).ctx.cast::<ListCtx>() };
    unsafe { &*ctx.events.add(i as usize) }.header_ptr()
}
unsafe extern "C" fn list_push(l: *const clap_output_events, _: *const clap_event_header) -> bool {
    // SAFETY: our list, its ctx a pointer to the pushed count.
    unsafe { *(*l).ctx.cast::<u32>() += 1 };
    true
}

impl Raw {
    fn header_ptr(&self) -> *const clap_event_header {
        std::ptr::from_ref(self).cast()
    }
}

struct Instance {
    plugin: *const clap_plugin,
    _host: Box<clap_host>,
}

impl Drop for Instance {
    fn drop(&mut self) {
        let p = self.plugin;
        // SAFETY: a live, active plugin, stopped and destroyed as CLAP orders it.
        unsafe {
            if let Some(stop) = (*p).stop_processing {
                stop(p);
            }
            if let Some(deactivate) = (*p).deactivate {
                deactivate(p);
            }
            if let Some(destroy) = (*p).destroy {
                destroy(p);
            }
        }
    }
}

fn test_host() -> Box<clap_host> {
    Box::new(clap_host {
        clap_version: oscairn_plugin::CLAP_VERSION,
        host_data: null_mut(),
        name: c"oscairn-splitters test".as_ptr(),
        vendor: c"".as_ptr(),
        url: c"".as_ptr(),
        version: c"0".as_ptr(),
        get_extension: Some(no_extension),
        request_restart: Some(no_op),
        request_process: Some(no_op),
        request_callback: Some(no_op),
    })
}

/// A plugin created and initialized but not yet activated.
fn create_plugin(id: &CStr) -> (*const clap_plugin, Box<clap_host>) {
    let host = test_host();
    // SAFETY: the entry and factory called as a host calls them, on the main thread.
    unsafe {
        let entry: &'static clap_plugin_entry = &oscairn_splitters::clap_entry;
        assert!((entry.init.expect("init"))(c"".as_ptr()));
        let factory = (entry.get_factory.expect("get_factory"))(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>();
        let factory = &*factory;
        let plugin = (factory.create_plugin.expect("create_plugin"))(factory, &*host, id.as_ptr());
        let p = plugin.as_ref().expect("plugin created");
        assert!((p.init.expect("plugin init"))(plugin));
        (plugin, host)
    }
}

impl Instance {
    fn new(id: &CStr, rate: f64, max_frames: u32) -> Instance {
        let host = test_host();
        // SAFETY: the entry and factory called as a host calls them, on the main thread.
        unsafe {
            let entry: &'static clap_plugin_entry = &oscairn_splitters::clap_entry;
            assert!((entry.init.expect("init"))(c"".as_ptr()));
            let factory = (entry.get_factory.expect("get_factory"))(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>();
            let factory = &*factory;
            let plugin = (factory.create_plugin.expect("create_plugin"))(factory, &*host, id.as_ptr());
            let p = plugin.as_ref().expect("plugin created");
            assert!((p.init.expect("plugin init"))(plugin));
            assert!((p.activate.expect("activate"))(plugin, rate, 1, max_frames));
            assert!((p.start_processing.expect("start"))(plugin));
            Instance { plugin, _host: host }
        }
    }

    fn params(&self) -> &clap_plugin_params {
        // SAFETY: the plugin's params extension table, while the plugin lives.
        unsafe {
            let p = &*self.plugin;
            (p.get_extension.expect("get_extension"))(self.plugin, CLAP_EXT_PARAMS.as_ptr().cast())
                .cast::<clap_plugin_params>()
                .as_ref()
                .expect("params extension")
        }
    }

    fn state(&self) -> &clap_plugin_state {
        // SAFETY: as params.
        unsafe {
            let p = &*self.plugin;
            (p.get_extension.expect("get_extension"))(self.plugin, CLAP_EXT_STATE.as_ptr().cast())
                .cast::<clap_plugin_state>()
                .as_ref()
                .expect("state extension")
        }
    }

    fn value(&self, id: u32) -> Option<f64> {
        let params = self.params();
        let mut value = f64::NAN;
        // SAFETY: the plugin's call with our out value.
        unsafe { (params.get_value.expect("get_value"))(self.plugin, id, &mut value) }.then_some(value)
    }

    fn value_text(&self, id: u32, value: f64) -> Option<String> {
        let params = self.params();
        let mut text = [0 as c_char; 128];
        // SAFETY: the plugin's call with our buffer.
        let ok = unsafe { (params.value_to_text.expect("value_to_text"))(self.plugin, id, value, text.as_mut_ptr(), text.len() as u32) };
        ok.then(|| {
            // SAFETY: NUL-terminated by the plugin.
            unsafe { CStr::from_ptr(text.as_ptr()) }.to_str().unwrap().to_owned()
        })
    }

    fn text_value(&self, id: u32, text: &CStr) -> Option<f64> {
        let params = self.params();
        let mut value = f64::NAN;
        // SAFETY: the plugin's call with our NUL-terminated text.
        unsafe { (params.text_to_value.expect("text_to_value"))(self.plugin, id, text.as_ptr(), &mut value) }.then_some(value)
    }

    fn save(&self) -> Vec<u8> {
        unsafe extern "C" fn write(s: *const clap_ostream, buffer: *const c_void, size: u64) -> i64 {
            // SAFETY: our stream, its ctx our Vec; the plugin's bytes.
            unsafe { (*(*s).ctx.cast::<Vec<u8>>()).extend_from_slice(std::slice::from_raw_parts(buffer.cast::<u8>(), size as usize)) };
            size as i64
        }
        let mut bytes = Vec::new();
        let stream = clap_ostream { ctx: std::ptr::from_mut(&mut bytes).cast(), write: Some(write) };
        // SAFETY: the plugin's state extension and our stream.
        let ok = unsafe { (self.state().save.expect("save"))(self.plugin, &stream) };
        assert!(ok);
        bytes
    }

    fn load(&self, bytes: &[u8]) -> bool {
        unsafe extern "C" fn read(s: *const clap_istream, buffer: *mut c_void, size: u64) -> i64 {
            // SAFETY: our stream, its ctx a cursor over the bytes.
            let rest = unsafe { &mut *(*s).ctx.cast::<&[u8]>() };
            let n = rest.len().min(size as usize);
            // SAFETY: our buffer of size bytes.
            unsafe { std::ptr::copy_nonoverlapping(rest.as_ptr(), buffer.cast::<u8>(), n) };
            *rest = &rest[n..];
            n as i64
        }
        let mut rest = bytes;
        let stream = clap_istream { ctx: std::ptr::from_mut(&mut rest).cast(), read: Some(read) };
        // SAFETY: the plugin's state extension and our stream.
        unsafe { (self.state().load.expect("load"))(self.plugin, &stream) }
    }

    // inputs and outputs are flat: channel 2*port and 2*port+1 for every stereo port.
    fn process(&self, inputs: &mut [Vec<f32>], outputs: &mut [Vec<f32>], events: &mut [Raw], frames: u32) -> clap_process_status {
        let in_counts = [2u32; 4];
        let out_counts = [2u32; 4];
        self.process_ports(inputs, outputs, &in_counts, &out_counts, events, frames)
    }

    fn process_ports(
        &self,
        inputs: &mut [Vec<f32>],
        outputs: &mut [Vec<f32>],
        in_counts: &[u32],
        out_counts: &[u32],
        events: &mut [Raw],
        frames: u32,
    ) -> clap_process_status {
        let in_ports = inputs.len() / 2;
        let out_ports = outputs.len() / 2;
        let mut in_ptrs = [[null_mut::<f32>(); 2]; 4];
        let mut out_ptrs = [[null_mut::<f32>(); 2]; 4];
        for p in 0..in_ports {
            for c in 0..2 {
                in_ptrs[p][c] = inputs[2 * p + c].as_mut_ptr();
            }
        }
        for p in 0..out_ports {
            for c in 0..2 {
                out_ptrs[p][c] = outputs[2 * p + c].as_mut_ptr();
            }
        }
        let mut in_bufs: [clap_audio_buffer; 4] = unsafe { std::mem::zeroed() };
        let mut out_bufs: [clap_audio_buffer; 4] = unsafe { std::mem::zeroed() };
        for p in 0..in_ports {
            in_bufs[p] = clap_audio_buffer {
                data32: in_ptrs[p].as_mut_ptr(),
                data64: null_mut(),
                channel_count: in_counts.get(p).copied().unwrap_or(2),
                latency: 0,
                constant_mask: 0,
            };
        }
        for p in 0..out_ports {
            out_bufs[p] = clap_audio_buffer {
                data32: out_ptrs[p].as_mut_ptr(),
                data64: null_mut(),
                channel_count: out_counts.get(p).copied().unwrap_or(2),
                latency: 0,
                constant_mask: 0,
            };
        }
        let mut list_ctx = ListCtx { events: events.as_ptr(), count: events.len() as u32 };
        let in_events = clap_input_events { ctx: std::ptr::from_mut(&mut list_ctx).cast(), size: Some(list_size), get: Some(list_get) };
        let mut pushed = 0u32;
        let out_events = clap_output_events { ctx: std::ptr::from_mut(&mut pushed).cast(), try_push: Some(list_push) };
        let process = clap_process {
            steady_time: 0,
            frames_count: frames,
            transport: null(),
            audio_inputs: if in_ports == 0 { null() } else { in_bufs.as_ptr() },
            audio_outputs: if out_ports == 0 { null_mut() } else { out_bufs.as_mut_ptr() },
            audio_inputs_count: in_ports as u32,
            audio_outputs_count: out_ports as u32,
            in_events: &in_events,
            out_events: &out_events,
        };
        // SAFETY: active plugin, all buffers and events live through the call.
        let status = unsafe { ((*self.plugin).process.expect("process"))(self.plugin, &process) };
        assert_eq!(pushed, 0, "Split and Join send no output events");
        status
    }
}

fn values(instance: &Instance) -> Vec<f64> {
    // SAFETY: the plugin's params extension, called as a host calls it.
    let count = unsafe { (instance.params().count.expect("count"))(instance.plugin) } as u32;
    (1..=count).map(|id| instance.value(id).unwrap()).collect()
}

fn sine(frames: usize, rate: f64, freq: f64, amp: f64, phase: f64) -> Vec<f32> {
    (0..frames).map(|i| (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / rate + phase).sin()) as f32).collect()
}

#[test]
fn descriptors_parameters_and_value_texts() {
    // SAFETY: the entry's factory, called as a host calls it.
    unsafe {
        let entry: &'static clap_plugin_entry = &oscairn_splitters::clap_entry;
        assert!((entry.init.expect("init"))(c"".as_ptr()));
        let factory = (entry.get_factory.expect("get_factory"))(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>();
        let factory = &*factory;
        assert_eq!((factory.get_plugin_count.expect("count"))(factory), 2);
        let descriptors: Vec<_> = (0..2).map(|i| &*(factory.get_plugin_descriptor.expect("descriptor"))(factory, i)).collect();
        assert!(factory.get_plugin_descriptor.expect("descriptor")(factory, 2).is_null());
        assert_eq!(CStr::from_ptr(descriptors[0].id), SPLIT_ID);
        assert_eq!(CStr::from_ptr(descriptors[1].id), JOIN_ID);
        assert_eq!(CStr::from_ptr(descriptors[0].name), c"Oscairn Split");
        assert_eq!(CStr::from_ptr(descriptors[1].name), c"Oscairn Join");
        assert_eq!(CStr::from_ptr(descriptors[0].vendor), c"Oscairn");
        assert_eq!(CStr::from_ptr(descriptors[0].version), c"0.1.3");
        assert_eq!(CStr::from_ptr(descriptors[0].url), c"https://github.com/oscairn/oscairn");
        let features = |d: &oscairn_plugin::clap_sys::plugin::clap_plugin_descriptor| {
            let mut out = Vec::new();
            let mut p = d.features;
            while !(*p).is_null() {
                out.push(CStr::from_ptr(*p).to_owned());
                p = p.add(1);
            }
            out
        };
        assert_eq!(features(descriptors[0]), [c"audio-effect".to_owned(), c"utility".to_owned(), c"stereo".to_owned()]);
        assert_eq!(features(descriptors[1]), [c"audio-effect".to_owned(), c"utility".to_owned(), c"stereo".to_owned()]);
        let host = test_host();
        let split = factory.create_plugin.expect("create")(factory, &*host, SPLIT_ID.as_ptr());
        let join = factory.create_plugin.expect("create")(factory, &*host, JOIN_ID.as_ptr());
        assert!(!split.is_null() && !join.is_null());
        assert!(factory.create_plugin.expect("create")(factory, &*host, c"org.example.other".as_ptr()).is_null());
        for p in [split, join] {
            // SAFETY: instances made above; destroyed after init, as CLAP allows.
            let p = p.cast_mut();
            assert!(((*p).init.expect("init"))(p));
            (*p).destroy.expect("destroy")(p);
        }
    }

    let split = Instance::new(SPLIT_ID, 48000.0, 64);
    let params = split.params();
    assert_eq!(unsafe { (params.count.expect("count"))(split.plugin) }, 5);
    let mut info: oscairn_plugin::clap_sys::ext::params::clap_param_info = unsafe { std::mem::zeroed() };
    assert!(unsafe { (params.get_info.expect("info"))(split.plugin, 0, &mut info) });
    assert_eq!(info.id, 1);
    assert_eq!(unsafe { CStr::from_ptr(info.name.as_ptr()) }, c"Mode");
    assert_eq!(info.min_value, 0.0);
    assert_eq!(info.max_value, 2.0);
    assert_eq!(info.default_value, 0.0);
    assert_eq!(info.flags, CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED);
    assert!(unsafe { (params.get_info.expect("info"))(split.plugin, 4, &mut info) });
    assert_eq!(info.id, 5);
    assert_eq!(unsafe { CStr::from_ptr(info.name.as_ptr()) }, c"Crossover 3");
    assert_eq!(info.min_value, 20.0);
    assert_eq!(info.max_value, 20000.0);
    assert_eq!(info.default_value, 8000.0);
    assert_eq!(info.flags, CLAP_PARAM_IS_AUTOMATABLE);
    assert!(!unsafe { (params.get_info.expect("info"))(split.plugin, 5, &mut info) });

    assert_eq!(split.value_text(1, 0.0).as_deref(), Some("Left / right"));
    assert_eq!(split.value_text(1, 0.5).as_deref(), Some("Mid / side"));
    assert_eq!(split.value_text(1, 1.5).as_deref(), Some("Bands"));
    assert_eq!(split.value_text(1, 2.5).as_deref(), Some("Bands"));
    assert_eq!(split.value_text(2, 3.0).as_deref(), Some("3"));
    assert_eq!(split.value_text(3, 200.0).as_deref(), Some("200 Hz"));
    assert_eq!(split.value_text(3, 1000.0).as_deref(), Some("1.00 kHz"));
    assert_eq!(split.value_text(4, 1999.5).as_deref(), Some("2.00 kHz"));
    assert_eq!(split.value_text(5, 20000.0).as_deref(), Some("20.00 kHz"));
    assert_eq!(split.text_value(1, c"1"), Some(1.0));
    assert_eq!(split.text_value(1, c"1.5"), Some(1.5));
    assert_eq!(split.text_value(3, c"200.5"), Some(200.5));
    assert_eq!(split.text_value(3, c"300 Hz"), Some(300.0));
    assert_eq!(split.text_value(3, c"30000"), None, "out of range is refused, not clamped");
    assert_eq!(split.text_value(3, c"19.9"), None);
    assert_eq!(split.text_value(3, c"1e3"), Some(1000.0));
    assert_eq!(split.text_value(3, c"abc"), None);
    assert_eq!(split.text_value(3, c"nan"), None);
    assert_eq!(split.text_value(3, c"inf"), None);
    assert_eq!(split.text_value(3, c"20000.1"), None);
    assert_eq!(split.text_value(3, c"0x1F4"), Some(500.0));
    assert_eq!(split.text_value(3, c"0x"), None);
    assert_eq!(split.text_value(1, c"0x"), Some(0.0));
    assert_eq!(split.text_value(1, c"1e-400"), Some(0.0));
    assert_eq!(split.text_value(1, c"-0").map(f64::to_bits), Some((-0.0f64).to_bits()));
    assert_eq!(split.value_text(1, f64::NAN), None);
    assert_eq!(split.value_text(3, f64::INFINITY), None);
    assert_eq!(split.value_text(1, 0.0), Some("Left / right".to_owned()));
    assert_eq!(split.value_text(1, 1.0), Some("Mid / side".to_owned()));
    assert_eq!(split.value_text(1, 2.0), Some("Bands".to_owned()));

    let join = Instance::new(JOIN_ID, 48000.0, 64);
    assert_eq!(unsafe { join.params().count.expect("count")(join.plugin) }, 1);
    assert_eq!(join.value_text(1, 2.0).as_deref(), Some("Sum"));
    assert_eq!(join.value_text(1, 0.0).as_deref(), Some("Left / right"));
    assert_eq!(join.value_text(1, 1.0).as_deref(), Some("Mid / side"));
}

#[test]
fn left_right_mid_side_and_sum_modes() {
    let frames = 64;
    let left = sine(frames, 48000.0, 440.0, 0.5, 0.0);
    let right = sine(frames, 48000.0, 660.0, 0.4, 0.7);

    // Split left/right: lane 1 carries the left channel on both sides, lane 2 the right.
    let split = Instance::new(SPLIT_ID, 48000.0, 64);
    let mut inputs = vec![left.clone(), right.clone()];
    let mut outputs = vec![vec![0.0f32; frames]; 8];
    assert_eq!(split.process(&mut inputs, &mut outputs, &mut [param_event(0, 1, 0.0)], frames as u32), CLAP_PROCESS_CONTINUE);
    assert_eq!(outputs[0], left);
    assert_eq!(outputs[1], left);
    assert_eq!(outputs[2], right);
    assert_eq!(outputs[3], right);
    assert!(outputs[4..].iter().all(|c| c.iter().all(|&x| x == 0.0)));

    // Split mid/side: lane 1 is (L+R)/2, lane 2 is (L-R)/2, each on both sides.
    let mut inputs = vec![left.clone(), right.clone()];
    let mut outputs = vec![vec![0.0f32; frames]; 8];
    assert_eq!(split.process(&mut inputs, &mut outputs, &mut [param_event(0, 1, 1.0)], frames as u32), CLAP_PROCESS_CONTINUE);
    for i in 0..frames {
        let mid = ((left[i] as f64 + right[i] as f64) / 2.0) as f32;
        let side = ((left[i] as f64 - right[i] as f64) / 2.0) as f32;
        assert_eq!(outputs[0][i].to_bits(), mid.to_bits());
        assert_eq!(outputs[1][i].to_bits(), mid.to_bits());
        assert_eq!(outputs[2][i].to_bits(), side.to_bits());
        assert_eq!(outputs[3][i].to_bits(), side.to_bits());
    }

    // Join left/right: input 1 folded to mono is left, input 2 right.
    let join = Instance::new(JOIN_ID, 48000.0, 64);
    let mut inputs =
        vec![left.clone(), left.clone(), right.clone(), right.clone(), vec![0.25; frames], vec![0.5; frames], vec![0.0; frames], vec![0.0; frames]];
    let mut outputs = vec![vec![0.0f32; frames]; 2];
    assert_eq!(join.process(&mut inputs, &mut outputs, &mut [param_event(0, 1, 0.0)], frames as u32), CLAP_PROCESS_CONTINUE);
    assert_eq!(outputs[0], left);
    assert_eq!(outputs[1], right);

    // Join mid/side: L = M + S, R = M - S.
    let mut inputs = vec![
        vec![0.5; frames],
        vec![0.5; frames],
        vec![0.25; frames],
        vec![0.25; frames],
        vec![0.0; frames],
        vec![0.0; frames],
        vec![0.0; frames],
        vec![0.0; frames],
    ];
    let mut outputs = vec![vec![0.0f32; frames]; 2];
    assert_eq!(join.process(&mut inputs, &mut outputs, &mut [param_event(0, 1, 1.0)], frames as u32), CLAP_PROCESS_CONTINUE);
    assert!(outputs[0].iter().all(|&x| x == 0.75));
    assert!(outputs[1].iter().all(|&x| x == 0.25));

    // Join sum: every input added, left and right channels separately.
    let mut inputs = vec![
        vec![0.1; frames],
        vec![0.2; frames],
        vec![0.3; frames],
        vec![0.4; frames],
        vec![0.5; frames],
        vec![0.6; frames],
        vec![0.7; frames],
        vec![0.8; frames],
    ];
    let mut outputs = vec![vec![0.0f32; frames]; 2];
    assert_eq!(join.process(&mut inputs, &mut outputs, &mut [param_event(0, 1, 2.0)], frames as u32), CLAP_PROCESS_CONTINUE);
    let expected_l = (0.1f32 as f64 + 0.3 + 0.5 + 0.7) as f32;
    let expected_r = (0.2f32 as f64 + 0.4 + 0.6 + 0.8) as f32;
    assert!(outputs[0].iter().all(|&x| x.to_bits() == expected_l.to_bits()));
    assert!(outputs[1].iter().all(|&x| x.to_bits() == expected_r.to_bits()));

    // A mono input on any lane folds channel 0 into the right channel.
    for mono_lane in 0..4usize {
        for mode in 0..3i32 {
            let mut inputs = vec![
                vec![0.25f32; frames],
                vec![0.5; frames],
                vec![0.5; frames],
                vec![0.75; frames],
                vec![0.1; frames],
                vec![0.2; frames],
                vec![0.3; frames],
                vec![0.4; frames],
            ];
            let mut counts = [2u32; 4];
            counts[mono_lane] = 1;
            let mut outputs = vec![vec![0.0f32; frames]; 2];
            let mut events = [param_event(0, 1, f64::from(mode))];
            assert_eq!(join.process_ports(&mut inputs, &mut outputs, &counts, &[2], &mut events, frames as u32), CLAP_PROCESS_CONTINUE);
            let mut il = [0.0f64; 4];
            let mut ir = [0.0f64; 4];
            for k in 0..4 {
                il[k] = f64::from(inputs[2 * k][0]);
                ir[k] = if k == mono_lane { il[k] } else { f64::from(inputs[2 * k + 1][0]) };
            }
            let (left, right) = match mode {
                0 => ((il[0] + ir[0]) / 2.0, (il[1] + ir[1]) / 2.0),
                1 => {
                    let m = (il[0] + ir[0]) / 2.0;
                    let d = (il[1] + ir[1]) / 2.0;
                    (m + d, m - d)
                }
                _ => (il.iter().sum(), ir.iter().sum()),
            };
            let (left, right) = (left as f32, right as f32);
            assert!(outputs[0].iter().all(|&x| x.to_bits() == left.to_bits()), "mono lane {mono_lane} mode {mode} left");
            assert!(outputs[1].iter().all(|&x| x.to_bits() == right.to_bits()), "mono lane {mono_lane} mode {mode} right");
        }
    }
}

#[test]
fn parameter_events_apply_at_block_start() {
    let frames = 64;
    let split = Instance::new(SPLIT_ID, 48000.0, 64);
    let mut inputs = vec![vec![1.0f32; frames], vec![0.5f32; frames]];
    let mut outputs = vec![vec![0.0f32; frames]; 8];
    // Mode is default Left / right; the event at frame 32 changes it to Mid / side, which C++ applies
    // to the whole block because it reads every event before rendering.
    let mut events = [param_event(32, 1, 1.0)];
    assert_eq!(split.process(&mut inputs, &mut outputs, &mut events, frames as u32), CLAP_PROCESS_CONTINUE);
    assert!(outputs[0].iter().all(|&x| x == 0.75));
    assert!(outputs[2].iter().all(|&x| x == 0.25));
}

#[test]
fn non_finite_parameter_events_are_ignored() {
    let frames = 16;
    let split = Instance::new(SPLIT_ID, 48000.0, 64);
    let mut inputs = vec![vec![0.25f32; frames], vec![-0.25f32; frames]];
    let mut outputs = vec![vec![0.0f32; frames]; 8];
    let mut events = [param_event(0, 1, 1.0), param_event(0, 1, f64::NAN), param_event(0, 1, f64::INFINITY), param_event(0, 1, f64::NEG_INFINITY)];
    assert_eq!(split.process(&mut inputs, &mut outputs, &mut events, frames as u32), CLAP_PROCESS_CONTINUE);
    assert_eq!(split.value(1), Some(1.0));
}

#[test]
fn activation_refuses_rates_outside_one_to_768000() {
    for id in [SPLIT_ID, JOIN_ID] {
        for rate in [0.0, 0.5, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 1e6, 768000.5] {
            let (plugin, _host) = create_plugin(id);
            // SAFETY: a plugin created and initialized above.
            let activated = unsafe { ((*plugin).activate.expect("activate"))(plugin, rate, 1, 64) };
            assert!(!activated, "{id:?} refused rate {rate}");
            // SAFETY: not activated, destroyed as CLAP allows.
            unsafe { ((*plugin).destroy.expect("destroy"))(plugin) };
        }
        for rate in [1.0, 44100.0, 48000.0, 96000.0, 768000.0] {
            let (plugin, _host) = create_plugin(id);
            // SAFETY: a plugin created and initialized above.
            let activated = unsafe { ((*plugin).activate.expect("activate"))(plugin, rate, 1, 64) };
            assert!(activated, "{id:?} accepted rate {rate}");
            // SAFETY: activated above, stopped and destroyed as CLAP orders it.
            unsafe {
                ((*plugin).deactivate.expect("deactivate"))(plugin);
                ((*plugin).destroy.expect("destroy"))(plugin);
            }
        }
    }
}

#[test]
fn bands_split_and_join_and_crossovers() {
    let frames = 256;
    let rate = 48000.0;
    for bands in 2..=4u32 {
        let split = Instance::new(SPLIT_ID, rate, 256);
        let join = Instance::new(JOIN_ID, rate, 256);
        let mut inputs = vec![sine(frames, rate, 1000.0, 0.5, 0.0), sine(frames, rate, 1000.0, 0.5, 0.0)];
        let mut lanes = vec![vec![0.0f32; frames]; 8];
        // Out-of-order crossovers sort: 4000, 150, 8000 -> 150, 4000, 8000.
        let events = [param_event(0, 1, 2.0), param_event(0, 2, f64::from(bands)), param_event(0, 3, 4000.0), param_event(0, 4, 150.0)];
        assert_eq!(split.process(&mut inputs, &mut lanes, &mut events.clone(), frames as u32), CLAP_PROCESS_CONTINUE);
        // Feed the lanes back through Join sum: after the filters settle, the sum is flat (within a small tolerance).
        let mut joined = vec![vec![0.0f32; frames]; 2];
        let mut sum_energy = 0.0f64;
        let mut in_energy = 0.0f64;
        for block in 0..8 {
            if block > 0 {
                let mut events = [param_event(0, 1, 2.0), param_event(0, 2, f64::from(bands)), param_event(0, 3, 4000.0), param_event(0, 4, 150.0)];
                assert_eq!(split.process(&mut inputs, &mut lanes, &mut events, frames as u32), CLAP_PROCESS_CONTINUE);
            }
            let mut join_events = [param_event(0, 1, 2.0)];
            assert_eq!(join.process(&mut lanes, &mut joined, &mut join_events, frames as u32), CLAP_PROCESS_CONTINUE);
            if block == 7 {
                for i in 0..frames {
                    sum_energy += f64::from(joined[0][i]).powi(2);
                    in_energy += f64::from(inputs[0][i]).powi(2);
                }
            }
        }
        let ratio_db = 10.0 * (sum_energy / in_energy).log10();
        assert!(ratio_db.abs() < 0.05, "{bands} bands summed: {ratio_db} dB");
    }
}

#[test]
fn state_round_trip_and_cpp_state() {
    let split = Instance::new(SPLIT_ID, 48000.0, 64);
    let mut events = [param_event(0, 1, 2.0), param_event(0, 2, 3.0), param_event(0, 3, 150.0), param_event(0, 4, 2500.0), param_event(0, 5, 9000.0)];
    split.process(&mut [], &mut [], &mut events, 0);
    let saved = split.save();
    assert_eq!(saved, b"oscairn-split-1 2 3 150 2500 9000\n", "the C++ build's text state");

    let fresh = Instance::new(SPLIT_ID, 48000.0, 64);
    assert!(fresh.load(&saved));
    for (id, value) in [(1u32, 2.0f64), (2, 3.0), (3, 150.0), (4, 2500.0), (5, 9000.0)] {
        assert_eq!(fresh.value(id).unwrap().to_bits(), value.to_bits());
    }
    assert_eq!(fresh.save(), saved, "save after load is byte for byte the same");

    // The C++ build's text state loads through load_foreign and keeps its exact values.
    let cpp = b"oscairn-split-1 1 3 150 2500 9000\n";
    let foreign = Instance::new(SPLIT_ID, 48000.0, 64);
    assert!(foreign.load(cpp));
    assert_eq!(values(&foreign), [1.0, 3.0, 150.0, 2500.0, 9000.0]);
    // The C++ build's classic-istringstream forms: leading whitespace and tabs. A hex float is
    // parsed by libc++'s stream, but libstdc++'s reads only the leading "0" and then fails; the Rust
    // parser follows the platform's C++ library, as the differential compares them.
    let odd = Instance::new(SPLIT_ID, 48000.0, 64);
    if cfg!(target_env = "gnu") {
        assert!(!odd.load(b" \toscairn-split-1\t0 2 0x1F4+2000+8000\n"));
    } else {
        assert!(odd.load(b" \toscairn-split-1\t0 2 0x1F4+2000+8000\n"));
        assert_eq!(values(&odd), [0.0, 2.0, 500.0, 2000.0, 8000.0]);
    }
    // Exactly 256 bytes is accepted; 257 is refused.
    let mut padded = b"oscairn-split-1 0 2 200 2000 8000".to_vec();
    padded.resize(256, b' ');
    let boundary = Instance::new(SPLIT_ID, 48000.0, 64);
    assert!(boundary.load(&padded));
    padded.push(b' ');
    let over = Instance::new(SPLIT_ID, 48000.0, 64);
    assert!(!over.load(&padded));
    assert_eq!(over.value(1), Some(0.0), "a refused state leaves the values as they were");

    // Join's own header and mode.
    let join = Instance::new(JOIN_ID, 48000.0, 64);
    assert!(join.load(b"oscairn-join-1 2\n"));
    assert_eq!(join.value(1), Some(2.0));
    let join_round = Instance::new(JOIN_ID, 48000.0, 64);
    let join_saved = join.save();
    assert!(join_round.load(&join_saved));
    assert_eq!(join_round.save(), b"oscairn-join-1 2\n");

    // Refused states: empty, oversized, NUL, wrong header, out of range, non-finite, trailing bytes, truncated.
    let bad: &[&[u8]] = &[
        b"",
        b"oscairn-split-1",
        b"oscairn-split-1 0 2 200 2000",
        b"oscairn-split-1 0 2 200 2000 8000 x",
        b"oscairn-split-1 0 2 200 2000 8000\0",
        b"oscairn-join-1 0 2 200 2000 8000\n",
        b"OSCAIRN-SPLIT-1 0 2 200 2000 8000\n",
        b"oscairn-split-1 3 2 200 2000 8000\n",
        b"oscairn-split-1 0 5 200 2000 8000\n",
        b"oscairn-split-1 0 2 19.9 2000 8000\n",
        b"oscairn-split-1 0 2 200 2000 20000.1\n",
        b"oscairn-split-1 0 2 nan 2000 8000\n",
        b"oscairn-split-1 0 2 inf 2000 8000\n",
        b"oscairn-split-1 0 2 200abc 2000 8000\n",
    ];
    for bytes in bad {
        let instance = Instance::new(SPLIT_ID, 48000.0, 64);
        assert!(!instance.load(bytes), "state {bytes:?} should be refused");
        assert_eq!(values(&instance), [0.0, 2.0, 200.0, 2000.0, 8000.0]);
    }
    let mut huge = b"oscairn-split-1 0 2 200 2000 8000".to_vec();
    huge.extend(std::iter::repeat(b' ').take(300));
    assert!(!Instance::new(SPLIT_ID, 48000.0, 64).load(&huge));
}

#[test]
fn negative_zero_state_saves_as_minus_zero() {
    // The C++ build stores and saves negative zero for a stepped parameter (-0 is in range and
    // std::to_chars general-17 writes "-0"); an event and a loaded state both keep it.
    let split = Instance::new(SPLIT_ID, 48000.0, 64);
    let mut inputs = vec![vec![0.0f32; 8], vec![0.0f32; 8]];
    let mut outputs = vec![vec![0.0f32; 8]; 8];
    let mut events = [param_event(0, 1, -0.0)];
    assert_eq!(split.process(&mut inputs, &mut outputs, &mut events, 8), CLAP_PROCESS_CONTINUE);
    assert_eq!(split.value(1).unwrap().to_bits(), (-0.0f64).to_bits());
    assert_eq!(split.save(), b"oscairn-split-1 -0 2 200 2000 8000\n");

    let loaded = Instance::new(SPLIT_ID, 48000.0, 64);
    assert!(loaded.load(b"oscairn-split-1 -0 2 200 2000 8000\n"));
    assert_eq!(loaded.value(1).unwrap().to_bits(), (-0.0f64).to_bits());
    assert_eq!(loaded.save(), b"oscairn-split-1 -0 2 200 2000 8000\n");

    let join = Instance::new(JOIN_ID, 48000.0, 64);
    assert!(join.load(b"oscairn-join-1 -0\n"));
    assert_eq!(join.save(), b"oscairn-join-1 -0\n");
}

#[test]
fn bad_buffers_return_error_and_leave_outputs_untouched() {
    let frames = 16;
    let split = Instance::new(SPLIT_ID, 48000.0, 64);
    let mut inputs = vec![vec![0.5f32; frames], vec![-0.5f32; frames]];
    let mut events = [param_event(0, 1, 1.0)];
    let untouched = |outputs: &[Vec<f32>]| outputs.iter().all(|c| c.iter().all(|&x| x == -777.0));

    // Lane 4 (port 3) missing its right channel (channel count 1).
    let mut outputs = vec![vec![-777.0f32; frames]; 8];
    let out_counts = [2u32, 2, 2, 1];
    assert_eq!(split.process_ports(&mut inputs, &mut outputs, &[2; 4], &out_counts, &mut events, frames as u32), CLAP_PROCESS_ERROR);
    assert!(untouched(&outputs), "outputs untouched on missing lane 4 right channel");

    // Missing input right channel.
    let mut outputs = vec![vec![-777.0f32; frames]; 8];
    assert_eq!(split.process_ports(&mut inputs, &mut outputs, &[1, 2, 2, 2], &[2; 4], &mut events, frames as u32), CLAP_PROCESS_ERROR);
    assert!(untouched(&outputs), "outputs untouched on missing input right channel");

    // Only three output ports (Lane 4 absent).
    let mut outputs = vec![vec![-777.0f32; frames]; 6];
    assert_eq!(split.process_ports(&mut inputs, &mut outputs, &[2; 4], &[2; 4], &mut events, frames as u32), CLAP_PROCESS_ERROR);
    assert!(untouched(&outputs), "outputs untouched with three output ports");

    // No input port.
    let mut outputs = vec![vec![-777.0f32; frames]; 8];
    assert_eq!(split.process_ports(&mut [], &mut outputs, &[2; 4], &[2; 4], &mut events, frames as u32), CLAP_PROCESS_ERROR);
    assert!(untouched(&outputs), "outputs untouched with no input port");

    let join = Instance::new(JOIN_ID, 48000.0, 64);
    let mut join_events = [param_event(0, 1, 1.0)];
    // Three input ports (Lane 4 absent).
    let mut inputs = vec![vec![0.25f32; frames]; 6];
    let mut outputs = vec![vec![-777.0f32; frames]; 2];
    assert_eq!(join.process_ports(&mut inputs, &mut outputs, &[2; 4], &[2; 4], &mut join_events, frames as u32), CLAP_PROCESS_ERROR);
    assert!(untouched(&outputs), "outputs untouched with three input ports");

    // Output mono (right channel absent).
    let mut inputs = vec![vec![0.25f32; frames]; 8];
    let mut outputs = vec![vec![-777.0f32; frames]; 2];
    assert_eq!(join.process_ports(&mut inputs, &mut outputs, &[2; 4], &[1, 2, 2, 2], &mut join_events, frames as u32), CLAP_PROCESS_ERROR);
    assert!(untouched(&outputs), "outputs untouched on mono output");
}

#[test]
fn hostile_events_do_not_panic_or_break_the_plugin() {
    let frames = 16;
    let split = Instance::new(SPLIT_ID, 48000.0, 32);
    let mut inputs = vec![vec![0.25f32; frames], vec![-0.25f32; frames]];
    let mut outputs = vec![vec![0.0f32; frames]; 8];
    let mut raw: Raw = unsafe { std::mem::zeroed() };
    // A per-note parameter event (must not change the parameter) and a malformed short event.
    raw.param = clap_event_param_value {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_param_value>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: 1,
        cookie: null_mut(),
        note_id: 1,
        port_index: 0,
        channel: 0,
        key: 60,
        value: 1.0,
    };
    let mut events = vec![
        raw,
        param_event(0, 0, 1.0),
        param_event(0, 6, 1.0),
        param_event(0, 999, 1.0),
        param_event(0, 1, -1e308),
        param_event(0, 2, 1e308),
        param_event(0, 3, f64::NAN),
        param_event(0, 4, f64::INFINITY),
        param_event(0, 5, f64::NEG_INFINITY),
        param_event(0, 1, 2.0),
        note_event(0, 60, 0.8),
        midi_event(0, [0x90, 60, 100]),
    ];
    let mut short: Raw = unsafe { std::mem::zeroed() };
    short.header = clap_event_header { size: 4, time: 0, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_PARAM_VALUE, flags: 0 };
    events.push(short);
    let mut wrong_space: Raw = unsafe { std::mem::zeroed() };
    wrong_space.param = clap_event_param_value {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_param_value>() as u32,
            time: 0,
            space_id: 42,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: 0,
        },
        param_id: 1,
        cookie: null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value: 0.0,
    };
    events.push(wrong_space);
    assert_eq!(split.process(&mut inputs, &mut outputs, &mut events, frames as u32), CLAP_PROCESS_CONTINUE);
    assert!(outputs.iter().all(|c| c.iter().all(|x| x.is_finite())));
    // The finite last event (Mode = 2) won; the per-note and malformed events changed nothing.
    assert_eq!(split.value(1), Some(2.0));

    // Extreme finite values clamp into range, and stepped values round half away from zero.
    let mut events = [param_event(0, 1, 0.5), param_event(0, 2, -1e308), param_event(0, 3, -1e308), param_event(0, 4, 1e308), param_event(0, 5, -0.0)];
    assert_eq!(split.process(&mut inputs, &mut outputs, &mut events, frames as u32), CLAP_PROCESS_CONTINUE);
    assert_eq!(split.value(1), Some(1.0));
    assert_eq!(split.value(2), Some(2.0));
    assert_eq!(split.value(3), Some(20.0));
    assert_eq!(split.value(4), Some(20000.0));
    assert_eq!(split.value(5), Some(20.0));

    // An empty block is processed, and the next block still renders.
    assert_eq!(split.process(&mut inputs, &mut outputs, &mut [], 0), CLAP_PROCESS_CONTINUE);
    assert_eq!(split.process(&mut inputs, &mut outputs, &mut [], frames as u32), CLAP_PROCESS_CONTINUE);
}

#[test]
fn processing_allocates_nothing() {
    let frames = 64;
    let split = Instance::new(SPLIT_ID, 48000.0, 64);
    let join = Instance::new(JOIN_ID, 48000.0, 64);
    let mut split_in = vec![sine(frames, 48000.0, 440.0, 0.5, 0.0), sine(frames, 48000.0, 660.0, 0.5, 0.0)];
    let mut split_out = vec![vec![0.0f32; frames]; 8];
    let mut join_in = vec![vec![0.25f32; frames]; 8];
    let mut join_out = vec![vec![0.0f32; frames]; 2];
    let mut events: Vec<Raw> = (0..64)
        .map(|i| match i % 8 {
            0 => param_event(0, 1, 2.0),
            1 => param_event(0, 2, 3.0),
            2 => param_event(0, 3, 150.0),
            3 => param_event(0, 4, 2500.0),
            4 => param_event(0, 5, 9000.0),
            5 => note_event(0, 60, 0.8),
            6 => midi_event(0, [0x90, 60, 100]),
            _ => param_event(0, 1, 2.0),
        })
        .collect();
    // Warm up the plugin and the SDK's lazy state before counting.
    split.process(&mut split_in, &mut split_out, &mut events, frames as u32);
    join.process(&mut join_in, &mut join_out, &mut events, frames as u32);
    COUNTING.with(|c| c.set(true));
    let s1 = split.process(&mut split_in, &mut split_out, &mut events, frames as u32);
    let s2 = join.process(&mut join_in, &mut join_out, &mut events, frames as u32);
    COUNTING.with(|c| c.set(false));
    assert_eq!(s1, CLAP_PROCESS_CONTINUE);
    assert_eq!(s2, CLAP_PROCESS_CONTINUE);
    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
}

/// Split in four bands (crossovers 150, 4000, 8000 Hz) at 48 kHz: one block of `first`, then `blocks` blocks of
/// silence; the lanes of each block after the first.
fn bands_after(first: Vec<f32>, blocks: usize) -> Vec<Vec<Vec<f32>>> {
    let frames = 256;
    let split = Instance::new(SPLIT_ID, 48000.0, 256);
    let settings = || [param_event(0, 1, 2.0), param_event(0, 2, 4.0), param_event(0, 3, 4000.0), param_event(0, 4, 150.0)];
    let mut inputs = vec![first.clone(), first];
    let mut lanes = vec![vec![0.0f32; frames]; 8];
    assert_eq!(split.process(&mut inputs, &mut lanes, &mut settings(), frames as u32), CLAP_PROCESS_CONTINUE);
    let mut inputs = vec![vec![0.0f32; frames]; 2];
    (0..blocks)
        .map(|_| {
            assert_eq!(split.process(&mut inputs, &mut lanes, &mut settings(), frames as u32), CLAP_PROCESS_CONTINUE);
            lanes.clone()
        })
        .collect()
}

#[test]
fn a_non_finite_input_sample_does_not_stay_in_the_filters() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut first = vec![0.25f32; 256];
        first[3] = bad;
        let after = bands_after(first, 1);
        assert!(after[0].iter().flatten().all(|x| x.is_finite()), "{bad} input");
    }
}

#[test]
fn a_decayed_tail_ends_in_zeros() {
    let mut first = vec![0.0f32; 256];
    first[0] = 1.0;
    let after = bands_after(first, 40);
    let silent = after.iter().position(|lanes| lanes.iter().flatten().all(|x| *x == 0.0));
    // Flushed, the tail is all zeros from block 24 (6 k samples); left to turn subnormal, from block 29.
    assert!(silent.is_some_and(|b| b <= 25), "first silent block: {silent:?}");
}

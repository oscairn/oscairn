// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Rust Basic Synth through its exported clap_entry: parameters and texts, state (including the
//! C++ build's text snapshot), every oscillator mode and output bus, hostile events and states,
//! voice budget, sample rates 44100/48000/96000 and no allocation while processing.
use oscairn_plugin::clap_sys::audio_buffer::clap_audio_buffer;
use oscairn_plugin::clap_sys::entry::clap_plugin_entry;
use oscairn_plugin::clap_sys::events::*;
use oscairn_plugin::clap_sys::ext::audio_ports::{clap_plugin_audio_ports, CLAP_EXT_AUDIO_PORTS};
use oscairn_plugin::clap_sys::ext::params::{
    clap_plugin_params, clap_param_info, CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_ENUM,
    CLAP_PARAM_IS_MODULATABLE, CLAP_PARAM_IS_STEPPED,
};
use oscairn_plugin::clap_sys::ext::state::{clap_plugin_state, CLAP_EXT_STATE};
use oscairn_plugin::clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use oscairn_plugin::clap_sys::host::clap_host;
use oscairn_plugin::clap_sys::plugin::clap_plugin;
use oscairn_plugin::clap_sys::process::{clap_process, clap_process_status, CLAP_PROCESS_CONTINUE, CLAP_PROCESS_ERROR, CLAP_PROCESS_SLEEP};
use oscairn_plugin::clap_sys::stream::{clap_istream, clap_ostream};
use oscairn_plugin::sys::ids::{OSCAIRN_EXT_SOUND_SNAPSHOTS, OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2};
use oscairn_plugin::sys::{
    oscairn_plugin_sound_snapshots, oscairn_plugin_voice_budget, oscairn_voice_budget_context,
    oscairn_voice_budget_importance, oscairn_voice_budget_note,
};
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

const PLUGIN_ID: &CStr = c"org.oscairn.basic-synth";

#[repr(C)]
#[derive(Clone, Copy)]
union Raw {
    header: clap_event_header,
    param: clap_event_param_value,
    modulation: clap_event_param_mod,
    note: clap_event_note,
    expression: clap_event_note_expression,
    midi: clap_event_midi,
}

fn param_event_at(time: u32, id: u32, value: f64, channel: i16, key: i16, note_id: i32, port: i16) -> Raw {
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
        note_id,
        port_index: port,
        channel,
        key,
        value,
    };
    raw
}
fn param_event(time: u32, id: u32, value: f64) -> Raw {
    param_event_at(time, id, value, -1, -1, -1, -1)
}
fn mod_event(time: u32, id: u32, amount: f64) -> Raw {
    let mut raw: Raw = unsafe { std::mem::zeroed() };
    raw.modulation = clap_event_param_mod {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_param_mod>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_MOD,
            flags: 0,
        },
        param_id: id,
        cookie: null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        amount,
    };
    raw
}
fn note_event(type_: u16, time: u32, key: i16, velocity: f64, channel: i16, note_id: i32) -> Raw {
    let mut raw: Raw = unsafe { std::mem::zeroed() };
    raw.note = clap_event_note {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_note>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_,
            flags: 0,
        },
        note_id,
        port_index: 0,
        channel,
        key,
        velocity,
    };
    raw
}
fn expression_event(time: u32, key: i16, value: f64, kind: clap_note_expression) -> Raw {
    let mut raw: Raw = unsafe { std::mem::zeroed() };
    raw.expression = clap_event_note_expression {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_note_expression>() as u32,
            time,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_NOTE_EXPRESSION,
            flags: 0,
        },
        expression_id: kind,
        note_id: -1,
        port_index: 0,
        channel: -1,
        key,
        value,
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
    // SAFETY: the event was passed by the caller.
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
        name: c"oscairn-basic-synth test".as_ptr(),
        vendor: c"".as_ptr(),
        url: c"".as_ptr(),
        version: c"0".as_ptr(),
        get_extension: Some(no_extension),
        request_restart: Some(no_op),
        request_process: Some(no_op),
        request_callback: Some(no_op),
    })
}

impl Instance {
    fn new(rate: f64, max_frames: u32) -> Instance {
        let host = test_host();
        // SAFETY: the entry and factory called as a host calls them, on the main thread.
        unsafe {
            let entry: &'static clap_plugin_entry = &oscairn_basic_synth::clap_entry;
            assert!((entry.init.expect("init"))(c"".as_ptr()));
            let factory = (entry.get_factory.expect("get_factory"))(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>();
            let factory = &*factory;
            let plugin = (factory.create_plugin.expect("create_plugin"))(factory, &*host, PLUGIN_ID.as_ptr());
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

    fn budget(&self) -> &oscairn_plugin_voice_budget {
        // SAFETY: as params.
        unsafe {
            let p = &*self.plugin;
            (p.get_extension.expect("get_extension"))(self.plugin, OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2.as_ptr().cast())
                .cast::<oscairn_plugin_voice_budget>()
                .as_ref()
                .expect("voice-budget extension")
        }
    }

    fn audio_ports(&self) -> &clap_plugin_audio_ports {
        // SAFETY: as params.
        unsafe {
            let p = &*self.plugin;
            (p.get_extension.expect("get_extension"))(self.plugin, CLAP_EXT_AUDIO_PORTS.as_ptr().cast())
                .cast::<clap_plugin_audio_ports>()
                .as_ref()
                .expect("audio-ports extension")
        }
    }

    fn sound_snapshots(&self) -> &oscairn_plugin_sound_snapshots {
        // SAFETY: as params.
        unsafe {
            let p = &*self.plugin;
            (p.get_extension.expect("get_extension"))(self.plugin, OSCAIRN_EXT_SOUND_SNAPSHOTS.as_ptr().cast())
                .cast::<oscairn_plugin_sound_snapshots>()
                .as_ref()
                .expect("sound-snapshots draft-5 extension")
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
            unsafe {
                (*(*s).ctx.cast::<Vec<u8>>())
                    .extend_from_slice(std::slice::from_raw_parts(buffer.cast::<u8>(), size as usize))
            };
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
            if n > 0 {
                // SAFETY: our buffer and the remaining bytes.
                unsafe { std::ptr::copy_nonoverlapping(rest.as_ptr(), buffer.cast::<u8>(), n) };
            }
            *rest = &rest[n..];
            n as i64
        }
        let mut source = bytes;
        let stream = clap_istream { ctx: std::ptr::from_mut(&mut source).cast(), read: Some(read) };
        // SAFETY: the plugin's state extension and our stream.
        unsafe { (self.state().load.expect("load"))(self.plugin, &stream) }
    }

    fn process(&self, outputs: &mut [Vec<f32>], events: &mut [Raw], frames: u32) -> clap_process_status {
        self.process_with_buses(outputs, events, frames, false)
    }

    fn process_with_buses(&self, outputs: &mut [Vec<f32>], events: &mut [Raw], frames: u32, pass_context_outputs: bool) -> clap_process_status {
        let mut ptrs = [[null_mut::<f32>(); 2]; 9];
        for p in 0..9 {
            ptrs[p] = [outputs[p * 2].as_mut_ptr(), outputs[p * 2 + 1].as_mut_ptr()];
        }
        let mut buffers = [clap_audio_buffer {
            data32: null_mut(),
            data64: null_mut(),
            channel_count: 2,
            latency: 0,
            constant_mask: 0,
        }; 9];
        for (p, buffer) in buffers.iter_mut().enumerate() {
            buffer.data32 = ptrs[p].as_mut_ptr();
        }
        if pass_context_outputs {
            let set = self.sound_snapshots().context_outputs.expect("context_outputs");
            // SAFETY: 8 stereo context output buffers (buses 1..=8) living through process().
            unsafe { set(self.plugin, buffers[1..].as_ptr(), 8) };
        }
        let mut list_ctx = ListCtx { events: events.as_ptr(), count: events.len() as u32 };
        let in_events = clap_input_events {
            ctx: std::ptr::from_mut(&mut list_ctx).cast(),
            size: Some(list_size),
            get: Some(list_get),
        };
        let mut out_count = 0u32;
        let out_events =
            clap_output_events { ctx: std::ptr::from_mut(&mut out_count).cast(), try_push: Some(list_push) };
        let process = clap_process {
            steady_time: 0,
            frames_count: frames,
            transport: null(),
            audio_inputs: null(),
            audio_outputs: buffers.as_mut_ptr(),
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &in_events,
            out_events: &out_events,
        };
        // SAFETY: the plugin's process call with our buffers, events and outputs.
        unsafe { ((*self.plugin).process.expect("process"))(self.plugin, &process) }
    }
}

fn outputs() -> Vec<Vec<f32>> {
    vec![vec![0.0f32; 256]; 18]
}

#[test]
fn parameters_and_texts() {
    let synth = Instance::new(48000.0, 256);
    let params = synth.params();
    assert_eq!(unsafe { (params.count.expect("count"))(synth.plugin) }, 14);
    let names = [
        "Brightness", "Level", "Pressure", "Oscillator", "Detune", "Pitch LFO rate", "Pitch LFO depth", "Output bus",
        "Pitch bend range", "Mod wheel", "Attack", "Decay", "Sustain", "Release",
    ];
    for (i, name) in names.iter().enumerate() {
        let mut info: clap_param_info = unsafe { std::mem::zeroed() };
        assert!(unsafe { (params.get_info.expect("info"))(synth.plugin, i as u32, &mut info) });
        assert_eq!(info.id, i as u32 + 1);
        assert_eq!(unsafe { CStr::from_ptr(info.name.as_ptr()) }.to_str().unwrap(), *name);
        assert_eq!(info.min_value, 0.0);
        let stepped = matches!(info.id, 4 | 8 | 10);
        let flags = CLAP_PARAM_IS_AUTOMATABLE
            | if stepped { CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_ENUM } else { CLAP_PARAM_IS_MODULATABLE };
        assert_eq!(info.flags, flags, "flags of {name}");
        assert_eq!(unsafe { CStr::from_ptr(info.module.as_ptr()) }.to_str().unwrap(), if info.id >= 11 { "Envelope" } else { "" });
        assert_eq!(synth.value(info.id), Some(info.default_value));
    }
    assert_eq!(synth.value(0), None);
    assert_eq!(synth.value(15), None);
    assert_eq!(synth.value_text(4, 0.0).as_deref(), Some("Saw"));
    assert_eq!(synth.value_text(4, 1.0).as_deref(), Some("Detuned saws"));
    assert_eq!(synth.value_text(4, 2.0).as_deref(), Some("Square"));
    assert_eq!(synth.value_text(10, 0.0).as_deref(), Some("Vibrato"));
    assert_eq!(synth.value_text(10, 1.0).as_deref(), Some("Off"));
    assert_eq!(synth.value_text(1, 0.35).as_deref(), Some("35%"));
    assert_eq!(synth.value_text(5, 7.0).as_deref(), Some("7.0 cents"));
    assert_eq!(synth.value_text(6, 6.5).as_deref(), Some("6.5 Hz"));
    assert_eq!(synth.value_text(8, 0.0).as_deref(), Some("Main"));
    for bus in 1..=8 {
        let expected = format!("Bus {bus}");
        assert_eq!(synth.value_text(8, f64::from(bus)).as_deref(), Some(expected.as_str()));
    }
    assert_eq!(synth.value_text(8, -0.1).as_deref(), Some("Main"));
    assert_eq!(synth.value_text(8, 0.5).as_deref(), Some("Bus 1"));
    assert_eq!(synth.value_text(8, 8.9).as_deref(), Some("Bus 8"));
    assert_eq!(synth.value_text(9, 2.0).as_deref(), Some("2.0 semitones"));
    assert_eq!(synth.value_text(11, 0.002).as_deref(), Some("0.002 s"));
    assert_eq!(synth.value_text(12, 0.25).as_deref(), Some("0.250 s"));
    assert_eq!(synth.value_text(13, 0.35).as_deref(), Some("35%"));
    assert_eq!(synth.value_text(14, 0.12).as_deref(), Some("0.120 s"));
    assert_eq!(synth.value_text(0, 0.0), None);
    assert_eq!(synth.value_text(15, 0.0), None);
    assert_eq!(synth.text_value(4, c"Saw"), Some(0.0));
    assert_eq!(synth.text_value(4, c"Square"), Some(2.0));
    assert_eq!(synth.text_value(10, c"Off"), Some(1.0));
    assert_eq!(synth.text_value(4, c"nope"), None);
    assert_eq!(synth.value_text(1, f64::NAN), None);
    assert_eq!(synth.value_text(1, f64::INFINITY), None);
    assert_eq!(synth.value_text(4, f64::NEG_INFINITY), None);
    assert_eq!(synth.text_value(1, c"50%"), Some(0.5));
    assert_eq!(synth.text_value(1, c" 50 %"), Some(0.5));
    assert_eq!(synth.text_value(1, c"50 % "), None);
    assert_eq!(synth.text_value(1, c"150%"), None);
    assert_eq!(synth.text_value(1, c"0x1p-1%"), Some(0.005));
    assert_eq!(synth.text_value(5, c"50 cents"), Some(50.0));
    assert_eq!(synth.text_value(5, c"60 cents"), None);
    assert_eq!(synth.text_value(4, c"1.5"), None);
    assert_eq!(synth.text_value(4, c"1"), Some(1.0));
    assert_eq!(synth.text_value(4, c"saw"), None);
    assert_eq!(synth.text_value(4, c"Saw"), Some(0.0));
    assert_eq!(synth.text_value(10, c"off"), None);
    assert_eq!(synth.text_value(10, c"Off"), Some(1.0));
    let bus_names = [c"Main", c"Bus 1", c"Bus 2", c"Bus 3", c"Bus 4", c"Bus 5", c"Bus 6", c"Bus 7", c"Bus 8"];
    for (bus, name) in bus_names.iter().enumerate() {
        assert_eq!(synth.text_value(8, name), Some(bus as f64));
    }
    assert_eq!(synth.text_value(8, c"Bus1"), Some(1.0));
    assert_eq!(synth.text_value(8, c"Bus  8"), Some(8.0));
    assert_eq!(synth.text_value(8, c"Bus +3"), Some(3.0));
    assert_eq!(synth.text_value(8, c"Bus \t3"), Some(3.0));
    assert_eq!(synth.text_value(8, c"main"), None);
    assert_eq!(synth.text_value(8, c"Bus 0"), None);
    assert_eq!(synth.text_value(8, c"Bus 9"), None);
    assert_eq!(synth.text_value(8, c"Bus 1x"), None);
    assert_eq!(synth.text_value(8, c"Bus 1 "), None);
    assert_eq!(synth.text_value(8, c"8"), Some(8.0));
    assert_eq!(synth.text_value(8, c"1.5"), None);
    assert_eq!(synth.text_value(8, c"0.1 "), None);
    assert_eq!(synth.text_value(8, c"1 "), Some(1.0));
    assert_eq!(synth.text_value(8, c"1x"), None);
}

#[test]
fn modes_buses_rates_and_note_paths() {
    for &rate in &[44100.0, 48000.0, 96000.0] {
        let synth = Instance::new(rate, 256);
        let mut out = outputs();
        for mode in 0..3 {
            let mut ev = [
                param_event(0, 4, f64::from(mode)),
                param_event(0, 5, 12.0),
                param_event(0, 1, 0.8),
                param_event(0, 6, 6.0),
                param_event(0, 7, 100.0),
                note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 1),
                note_event(CLAP_EVENT_NOTE_ON, 2, 67, 0.7, 1, 2),
                expression_event(3, 60, 0.9, CLAP_NOTE_EXPRESSION_PRESSURE),
                expression_event(4, 60, 1.5, CLAP_NOTE_EXPRESSION_VOLUME),
                midi_event(5, [0xb0, 1, 127]),
                midi_event(6, [0xe0, 0, 127]),
                note_event(CLAP_EVENT_NOTE_OFF, 10, 60, 0.0, 0, 1),
            ];
            assert_eq!(synth.process(&mut out, &mut ev, 64), CLAP_PROCESS_CONTINUE);
            assert!(out.iter().all(|c| c.iter().take(64).all(|x| x.is_finite())));
        }
        // Only Main is declared as a CLAP audio output port; buses 1..=8 are internal draft-5 context buses.
        assert_eq!(unsafe { (synth.audio_ports().count.expect("count"))(synth.plugin, false) }, 1);
        assert_eq!(unsafe { (synth.sound_snapshots().context_bus_count.expect("context_bus_count"))(synth.plugin) }, 8);
        // Without context_outputs from the host, every bus plays into main; with them, bus 1..=8 routes to its buffer.
        for provided in [false, true] {
            for bus in 0..9 {
                for c in &mut out {
                    c.fill(0.0);
                }
                let mut ev = [
                    param_event(0, 8, f64::from(bus)),
                    note_event(CLAP_EVENT_NOTE_ON, 0, 48, 0.9, 0, 10 + bus as i32),
                    note_event(CLAP_EVENT_NOTE_OFF, 8, 48, 0.0, 0, 10 + bus as i32),
                ];
                assert_eq!(synth.process_with_buses(&mut out, &mut ev, 64, provided), CLAP_PROCESS_CONTINUE);
                let peak = |port: u32| out[port as usize * 2].iter().take(64).fold(0.0f32, |a, b| a.max(b.abs()));
                let to = if provided { bus } else { 0 };
                assert!(peak(to) > 0.0, "bus {bus} produced sound on slot {to} at {rate}");
                assert!(bus == 0 || provided || peak(bus) == 0.0, "bus {bus} plays into main without context_outputs");
            }
        }
        // Sustain pedal holds a released key, then the pedal releases it; choke fades a voice.
        let mut ev = [
            midi_event(0, [0xb0, 64, 127]),
            note_event(CLAP_EVENT_NOTE_ON, 0, 62, 0.8, 0, 20),
            note_event(CLAP_EVENT_NOTE_OFF, 2, 62, 0.0, 0, 20),
            midi_event(4, [0xb0, 64, 0]),
            note_event(CLAP_EVENT_NOTE_ON, 6, 65, 0.8, 0, 21),
            note_event(CLAP_EVENT_NOTE_CHOKE, 8, 65, 0.0, 0, 21),
            midi_event(10, [0x90, 66, 100]),
            midi_event(12, [0x80, 66, 0]),
            midi_event(14, [0xd0, 80, 0]),
            midi_event(16, [0xa0, 64, 100]),
        ];
        assert_eq!(synth.process(&mut out, &mut ev, 64), CLAP_PROCESS_CONTINUE);
        assert!(out.iter().all(|c| c.iter().take(64).all(|x| x.is_finite())));
    }
}

#[test]
fn midi_all_notes_off_releases_and_all_sound_off_chokes() {
    for &rate in &[44100.0, 48000.0, 96000.0] {
        let synth = Instance::new(rate, 256);
        let mut out = outputs();
        let mut ev = [note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 1), midi_event(8, [0xb0, 123, 0])];
        assert_eq!(synth.process(&mut out, &mut ev, 256), CLAP_PROCESS_CONTINUE);
        for _ in 0..3 {
            assert_eq!(synth.process(&mut out, &mut [], 256), CLAP_PROCESS_CONTINUE);
        }
        let tail = out[0].iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(tail > 0.001, "CC 123 leaves the release tail at {rate}: peak {tail}");

        let synth = Instance::new(rate, 256);
        let mut out = outputs();
        let mut ev = [note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 1), midi_event(8, [0xb0, 120, 0])];
        assert_ne!(synth.process(&mut out, &mut ev, 256), CLAP_PROCESS_ERROR); // the choke may end in it
        for _ in 0..3 {
            assert_eq!(synth.process(&mut out, &mut [], 256), CLAP_PROCESS_SLEEP, "nothing sounds once choked");
        }
        let peak = out[0].iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert_eq!(peak, 0.0, "CC 120 chokes every note at {rate}: peak {peak}");
    }
}

/// Idle, the synth asks to sleep: from the start, and once its last voice has rung out; a note wakes it.
#[test]
fn it_sleeps_with_no_voice_sounding() {
    let synth = Instance::new(48000.0, 256);
    let mut out = outputs();
    assert_eq!(synth.process(&mut out, &mut [], 256), CLAP_PROCESS_SLEEP, "no voice yet");
    let mut ev = [note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 1)];
    assert_eq!(synth.process(&mut out, &mut ev, 256), CLAP_PROCESS_CONTINUE, "a note sounds");
    let mut ev = [note_event(CLAP_EVENT_NOTE_OFF, 0, 60, 0.0, 0, 1)];
    assert_eq!(synth.process(&mut out, &mut ev, 256), CLAP_PROCESS_CONTINUE, "its release rings");
    let blocks = (0..2000).take_while(|_| synth.process(&mut out, &mut [], 256) == CLAP_PROCESS_CONTINUE).count();
    assert!(blocks < 2000, "the release ends");
    assert_eq!(synth.process(&mut out, &mut [], 256), CLAP_PROCESS_SLEEP);
    assert!(out.iter().all(|c| c.iter().all(|&x| x == 0.0)), "silent once asleep");
}

#[test]
fn midi_pitch_bend_masks_the_high_bit() {
    for &rate in &[44100.0, 48000.0, 96000.0] {
        let reference = Instance::new(rate, 256);
        let masked = Instance::new(rate, 256);
        let mut ref_out = outputs();
        let mut out = outputs();
        let mut r_ev = [note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 1), midi_event(8, [0xe0, 0x7f, 0x7f])];
        let mut m_ev = [note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 1), midi_event(8, [0xe0, 0x7f, 0xff])];
        assert_eq!(reference.process(&mut ref_out, &mut r_ev, 256), CLAP_PROCESS_CONTINUE);
        assert_eq!(masked.process(&mut out, &mut m_ev, 256), CLAP_PROCESS_CONTINUE);
        assert_eq!(out, ref_out, "MSB high bit is ignored at {rate}");
        for _ in 0..3 {
            assert_eq!(reference.process(&mut ref_out, &mut [], 256), CLAP_PROCESS_CONTINUE);
            assert_eq!(masked.process(&mut out, &mut [], 256), CLAP_PROCESS_CONTINUE);
            assert_eq!(out, ref_out, "MSB high bit stays ignored at {rate}");
        }
    }
}

#[test]
fn voice_budget_reports_and_limits() {
    let synth = Instance::new(48000.0, 128);
    let mut out = outputs();
    let mut ev = [
        note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 1),
        note_event(CLAP_EVENT_NOTE_ON, 1, 64, 0.6, 1, 2),
        note_event(CLAP_EVENT_NOTE_ON, 2, 67, 0.4, 2, 3),
    ];
    assert_eq!(synth.process(&mut out, &mut ev, 32), CLAP_PROCESS_CONTINUE);
    let budget = synth.budget();
    let mut cost = 0.0;
    let voices = unsafe { (budget.active_voices.expect("active"))(synth.plugin, &mut cost) };
    assert_eq!(voices, 3);
    assert_eq!(cost, 0.0);
    let mut notes = [oscairn_voice_budget_note::default(); 8];
    let n = unsafe { (budget.notes.expect("notes"))(synth.plugin, notes.as_mut_ptr(), notes.len() as u32) };
    assert_eq!(n, 3);
    assert!(notes[..3].iter().all(|note| note.voices == 1 && note.loudness > 0.0));
    let mut importance = [oscairn_voice_budget_importance::default(); 8];
    let contexts =
        unsafe { (budget.importance.expect("importance"))(synth.plugin, importance.as_mut_ptr(), importance.len() as u32) };
    assert_eq!(contexts, 1);
    assert_eq!(importance[0].context, 0);
    assert_eq!(importance[0].voices, 3);
    assert_eq!(importance[0].count, 3);
    let limits = [oscairn_voice_budget_context { context: 0, limit: 1, reserve: 0, priority: 0, flags: 0 }];
    unsafe { (budget.set_limits.expect("limits"))(synth.plugin, 1, limits.as_ptr(), 1) };
    assert_eq!(synth.process(&mut out, &mut [], 64), CLAP_PROCESS_CONTINUE);
    let voices = unsafe { (budget.active_voices.expect("active"))(synth.plugin, &mut cost) };
    assert!(voices <= 3);
    // Raise the limits back and let the tails finish.
    unsafe { (budget.set_limits.expect("limits"))(synth.plugin, 0, null(), 0) };
    for _ in 0..40 {
        assert_eq!(synth.process(&mut out, &mut [], 128), CLAP_PROCESS_CONTINUE);
    }
    let voices = unsafe { (budget.active_voices.expect("active"))(synth.plugin, &mut cost) };
    assert!(voices <= 3);
}

#[test]
fn state_round_trip_cpp_snapshot_and_hostile_states() {
    let synth = Instance::new(48000.0, 128);
    let mut out = outputs();
    let mut ev = [
        param_event(0, 1, 0.5),
        param_event(0, 4, 2.0),
        param_event(0, 8, 3.0),
        param_event(0, 11, 0.25),
        param_event(0, 14, 0.5),
        note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 1),
    ];
    assert_eq!(synth.process(&mut out, &mut ev, 32), CLAP_PROCESS_CONTINUE);
    let saved = synth.save();
    assert!(saved.starts_with(b"oscairn-synth-2\n"), "the clap.state bytes are the bare snapshot C++ reads");
    assert_eq!(synth.save(), saved);
    // A C++ snapshot in its exact text form loads and saves back byte for byte.
    let cpp = b"oscairn-synth-2\n1 \"Default\" 0.5 0.75 0.5 2 7 0 0 3 2 0 0.25 0.5 0.5 0.25\n0\n0\n0\n0\n0\n0\n0\n0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 \n";
    assert!(synth.load(cpp));
    assert_eq!(synth.value(1), Some(0.5));
    assert_eq!(synth.value(2), Some(0.75));
    assert_eq!(synth.value(4), Some(2.0));
    assert_eq!(synth.value(8), Some(3.0));
    assert_eq!(synth.value(11), Some(0.25));
    assert_eq!(synth.value(14), Some(0.25));
    assert_eq!(synth.save(), cpp);
    // Loading the saved state restores the same values and renders.
    let other = Instance::new(48000.0, 128);
    assert!(other.load(cpp));
    assert_eq!(other.value(2), Some(0.75));
    let mut ev = [note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 1)];
    assert_eq!(other.process(&mut out, &mut ev, 32), CLAP_PROCESS_CONTINUE);
    assert!(out.iter().all(|c| c.iter().take(32).all(|x| x.is_finite())));
    // Empty, oversized, malformed and damaged states are refused without changing values.
    let before = other.value(1);
    let oversized = vec![b'x'; 16385];
    let mut foreign_bad = cpp.to_vec();
    foreign_bad[0] = b'X';
    let mut number_bad = cpp.to_vec();
    let at = number_bad.windows(6).position(|w| w == b" 0.5 0").expect("brightness token");
    number_bad[at + 1] = b'x';
    for bad in [&[][..], &oversized[..], b"oscairn-synth-2\n", b"OSCS\x01", &foreign_bad[..], &number_bad[..]] {
        assert!(!other.load(bad));
        assert_eq!(other.value(1), before);
    }
    // Valid trailing whitespace is accepted; extra bytes after the selection are refused.
    let mut trailing = cpp.to_vec();
    trailing.push(b'\n');
    assert!(other.load(&trailing));
    let mut extra = cpp.to_vec();
    extra.extend_from_slice(b"junk");
    assert!(!other.load(&extra));
}

#[test]
fn extreme_parameters_and_hostile_events_do_not_panic() {
    let synth = Instance::new(44100.0, 128);
    let mut out = outputs();
    let extremes = [0.0, -0.0, -1.0, 1e9, -1e9, 1e308, -1e308, 0.5, 1.5, 2.5, 7.5];
    let mut events = Vec::new();
    for id in 0..=15u32 {
        for &v in &extremes {
            events.push(param_event(0, id, v));
        }
    }
    for &v in &[f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        events.push(param_event(0, 1, v));
        events.push(param_event(0, 4, v));
        events.push(mod_event(0, 2, v));
    }
    events.push(param_event_at(0, 1, 0.5, -2, -1, -1, -1));
    events.push(param_event_at(0, 1, 0.5, 0, 60, 1, 0));
    events.push(param_event_at(0, 1, 0.5, 0, -1, -1, 1));
    events.push(mod_event(0, 4, 1.0));
    events.push(mod_event(0, 1, 0.25));
    events.push(expression_event(0, 60, 2.0, CLAP_NOTE_EXPRESSION_VOLUME));
    events.push(expression_event(0, 60, -1.0, CLAP_NOTE_EXPRESSION_PRESSURE));
    events.push(midi_event(0, [0xe0, 255, 255]));
    events.push(midi_event(0, [0xb0, 64, 255]));
    events.push(midi_event(0, [0xb0, 120, 0]));
    events.push(note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 1));
    events.push(note_event(CLAP_EVENT_NOTE_ON, 0, 60, 2.0, 15, 2));
    events.push(note_event(CLAP_EVENT_NOTE_CHOKE, 0, 60, 0.0, 0, 1));
    events.push(note_event(CLAP_EVENT_NOTE_OFF, 0, -1, 0.0, -1, -1));
    let mut wrong_space = param_event(0, 1, 0.5);
    wrong_space.header.space_id = 42;
    events.push(wrong_space);
    assert_ne!(synth.process(&mut out, &mut events, 64), CLAP_PROCESS_ERROR);
    assert!(out.iter().all(|c| c.iter().take(64).all(|x| x.is_finite())));
    // Empty block, then a normal block.
    assert_ne!(synth.process(&mut out, &mut [], 0), CLAP_PROCESS_ERROR);
    assert_ne!(synth.process(&mut out, &mut [], 64), CLAP_PROCESS_ERROR);
    // Reset ends voices; a note after reset sounds.
    unsafe {
        ((*synth.plugin).reset.expect("reset"))(synth.plugin);
    }
    let mut ev = [note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8, 0, 3)];
    assert_eq!(synth.process(&mut out, &mut ev, 64), CLAP_PROCESS_CONTINUE);
    assert!(out.iter().all(|c| c.iter().take(64).all(|x| x.is_finite())));
}

#[test]
fn processing_allocates_nothing() {
    let frames = 64;
    let synth = Instance::new(48000.0, frames as u32);
    let mut out = outputs();
    let mut events: Vec<Raw> = (0..96)
        .map(|i| match i % 12 {
            0 => param_event(0, 4, f64::from(i as u32 % 3)),
            1 => param_event(0, 1, 0.5),
            2 => param_event(0, 5, 7.0),
            3 => param_event(0, 6, 5.0),
            4 => param_event(0, 7, 50.0),
            5 => mod_event(0, 2, -0.2),
            6 => note_event(CLAP_EVENT_NOTE_ON, 0, 48 + (i % 24) as i16, 0.8, (i % 16) as i16, i as i32),
            7 => expression_event(0, 48 + (i % 24) as i16, 0.7, CLAP_NOTE_EXPRESSION_PRESSURE),
            8 => expression_event(0, 48 + (i % 24) as i16, 0.5, CLAP_NOTE_EXPRESSION_VOLUME),
            9 => midi_event(0, [0xb0, 1, 127]),
            10 => midi_event(0, [0xe0, 0, 127]),
            _ => note_event(CLAP_EVENT_NOTE_OFF, 0, 48 + (i % 24) as i16, 0.0, (i % 16) as i16, i as i32),
        })
        .collect();
    // Warm up the plugin, the SDK's lazily built factory and our own vectors.
    assert_eq!(synth.process(&mut out, &mut events, frames as u32), CLAP_PROCESS_CONTINUE);
    let budget = synth.budget();
    let mut notes = [oscairn_voice_budget_note::default(); 128];
    let mut importance = [oscairn_voice_budget_importance::default(); 8];
    let mut cost = 0.0;
    COUNTING.with(|c| c.set(true));
    let status = synth.process(&mut out, &mut events, frames as u32);
    let _ = unsafe { (budget.active_voices.expect("active"))(synth.plugin, &mut cost) };
    let _ = unsafe { (budget.notes.expect("notes"))(synth.plugin, notes.as_mut_ptr(), notes.len() as u32) };
    let _ = unsafe { (budget.importance.expect("importance"))(synth.plugin, importance.as_mut_ptr(), importance.len() as u32) };
    COUNTING.with(|c| c.set(false));
    assert_eq!(status, CLAP_PROCESS_CONTINUE);
    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
}

/// 64 frames of one note at `velocity` with brightness `brightness`, on a fresh instance at `rate`.
fn one_note(rate: f64, velocity: f64, brightness: f64) -> Vec<Vec<f32>> {
    let synth = Instance::new(rate, 256);
    let mut out = outputs();
    let mut ev = [param_event(0, 0, brightness), note_event(CLAP_EVENT_NOTE_ON, 0, 60, velocity, 0, 1)];
    assert_eq!(synth.process(&mut out, &mut ev, 64), CLAP_PROCESS_CONTINUE);
    out
}

#[test]
fn velocity_past_full_plays_as_full() {
    assert_eq!(one_note(48000.0, 5.0, 0.5), one_note(48000.0, 1.0, 0.5));
    assert_eq!(one_note(48000.0, -1.0, 0.5), one_note(48000.0, 0.0, 0.5));
}

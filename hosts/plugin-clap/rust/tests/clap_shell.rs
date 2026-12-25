// SPDX-License-Identifier: AGPL-3.0-or-later
//! A test host for Oscairn.clap (RFC 0047 step 2, #294), as hosts/plugin-clap/tests/clap_shell.cpp is: it loads the built .clap
//! through the CLAP C API, as a DAW does, and checks the descriptor and ports, activation at two sample rates, notes and MIDI at
//! several block sizes with sound from a test library's Performance, parameters and their automation, state save and restore, and
//! states that must be refused or kept. Every block is played under an allocation guard.
//!
//!   clap_shell Oscairn.clap basic-synth.clap
// A test host: every call is the plugin's own, on this one thread, and a failed check is a panic.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing, clippy::undocumented_unsafe_blocks)]

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::ext::{audio_ports::*, latency::*, note_ports::*, params::*, state::*, tail::*};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::{entry::*, events::*, factory::plugin_factory::*, host::clap_host, plugin::clap_plugin, plugin_features::*, process::*, version::*};
use oscairn_control::session::{ChainPlace, PartInput};
use oscairn_control::Session;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};
use std::time::{Duration, Instant};

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// Allocations and frees on this thread while a block is played (AllocationGuard.h's forbidAllocation).
struct Guard;
thread_local! { static FORBID: Cell<bool> = const { Cell::new(false) }; }
static ALLOCATED: AtomicU64 = AtomicU64::new(0);
fn counted() {
    if FORBID.try_with(Cell::get).unwrap_or(false) {
        ALLOCATED.fetch_add(1, SeqCst);
    }
}
unsafe impl GlobalAlloc for Guard {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        counted();
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        counted();
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        counted();
        unsafe { System.realloc(pointer, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: Guard = Guard;

const MAX_FRAMES: usize = 4096;
static FAILURES: AtomicU32 = AtomicU32::new(0);

fn check(ok: bool, what: impl AsRef<str>) {
    if !ok {
        eprintln!("FAIL: {}", what.as_ref());
        FAILURES.fetch_add(1, SeqCst);
    }
}

static VALUE_RESCANS: AtomicU32 = AtomicU32::new(0); // the plugin's requests to reread its parameters' values
unsafe extern "C" fn rescan(_: *const clap_host, flags: clap_param_rescan_flags) {
    if flags & CLAP_PARAM_RESCAN_VALUES != 0 {
        VALUE_RESCANS.fetch_add(1, SeqCst);
    }
}
unsafe extern "C" fn clear(_: *const clap_host, _: u32, _: clap_param_clear_flags) {}
unsafe extern "C" fn request_flush(_: *const clap_host) {}
static HOST_PARAMS: clap_host_params = clap_host_params { rescan: Some(rescan), clear: Some(clear), request_flush: Some(request_flush) };
unsafe extern "C" fn host_extension(_: *const clap_host, id: *const c_char) -> *const c_void {
    if unsafe { CStr::from_ptr(id) } == CLAP_EXT_PARAMS {
        std::ptr::from_ref(&HOST_PARAMS).cast()
    } else {
        null()
    }
}
unsafe extern "C" fn no_request(_: *const clap_host) {}
fn host() -> clap_host {
    clap_host {
        clap_version: CLAP_VERSION,
        host_data: null_mut(),
        name: c"clap_shell".as_ptr(),
        vendor: c"Oscairn".as_ptr(),
        url: c"".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: Some(host_extension),
        request_restart: Some(no_request),
        request_process: Some(no_request),
        request_callback: Some(no_request),
    }
}

/// The events of one block, in the order given (sorted by time).
#[derive(Clone, Copy)]
#[repr(C)]
union Event {
    header: clap_event_header,
    note: clap_event_note,
    midi: clap_event_midi,
    param: clap_event_param_value,
}
fn header(size: usize, time: u32, type_: u16) -> clap_event_header {
    clap_event_header { size: size as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags: 0 }
}
fn param_event(time: u32, id: u32, value: f64) -> Event {
    let param = clap_event_param_value {
        header: header(size_of::<clap_event_param_value>(), time, CLAP_EVENT_PARAM_VALUE),
        param_id: id,
        cookie: null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    };
    Event { param }
}
fn note_event(type_: u16, time: u32, key: i16, velocity: f64) -> Event {
    Event { note: clap_event_note { header: header(size_of::<clap_event_note>(), time, type_), note_id: -1, port_index: 0, channel: 0, key, velocity } }
}
fn midi_event(time: u32, a: u8, b: u8, c: u8) -> Event {
    Event { midi: clap_event_midi { header: header(size_of::<clap_event_midi>(), time, CLAP_EVENT_MIDI), port_index: 0, data: [a, b, c] } }
}
unsafe extern "C" fn size(list: *const clap_input_events) -> u32 {
    unsafe { &*(*list).ctx.cast::<Vec<Event>>() }.len() as u32
}
unsafe extern "C" fn get(list: *const clap_input_events, i: u32) -> *const clap_event_header {
    unsafe { &(*list).ctx.cast::<Vec<Event>>().as_ref().unwrap()[i as usize].header }
}
unsafe extern "C" fn refuse(_: *const clap_output_events, _: *const clap_event_header) -> bool {
    false
}

struct Instance {
    plugin: *const clap_plugin,
    left: Vec<f32>,
    right: Vec<f32>,
}
impl Instance {
    fn call<T>(&self, f: impl FnOnce(&clap_plugin) -> T) -> T {
        f(unsafe { &*self.plugin })
    }
    fn extension<T>(&self, id: &CStr) -> Option<&T> {
        unsafe { self.call(|p| (p.get_extension.unwrap()(self.plugin, id.as_ptr()).cast::<T>()).as_ref()) }
    }

    /// One block under the allocation guard: its peak, or -1 when the plugin refused it.
    fn block(&mut self, frames: usize, mut events: Vec<Event>) -> f32 {
        let input = clap_input_events { ctx: std::ptr::from_mut(&mut events).cast(), size: Some(size), get: Some(get) };
        let output = clap_output_events { ctx: null_mut(), try_push: Some(refuse) };
        let mut channels = [self.left.as_mut_ptr(), self.right.as_mut_ptr()];
        let mut buffer = clap_audio_buffer { data32: channels.as_mut_ptr(), data64: null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
        let process = clap_process {
            steady_time: -1,
            frames_count: frames as u32,
            transport: null(),
            audio_inputs: null(),
            audio_outputs: &mut buffer,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &input,
            out_events: &output,
        };
        FORBID.with(|f| f.set(true));
        let status = unsafe { self.call(|p| p.process.unwrap()(self.plugin, &process)) };
        FORBID.with(|f| f.set(false));
        if status == CLAP_PROCESS_ERROR {
            return -1.0;
        }
        self.left.iter().zip(&self.right).take(frames).fold(0.0, |peak, (l, r)| peak.max(l.abs()).max(r.abs()))
    }

    /// Blocks while a load runs, a note struck in each until one sounds: whether it did within a minute.
    fn settle(&mut self) -> bool {
        let until = Instant::now() + Duration::from_secs(60);
        while Instant::now() < until {
            if self.block(128, vec![note_event(CLAP_EVENT_NOTE_ON, 0, 60, 0.8)]) > 0.01 {
                self.ring_out(60);
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        false
    }

    fn ring_out(&mut self, key: i16) {
        self.block(128, vec![note_event(CLAP_EVENT_NOTE_OFF, 0, key, 0.5)]);
        for _ in 0..100 {
            self.block(480, vec![]);
        }
    }

    /// A note over blocks of these sizes, struck at the last frame of the first: the loudest the blocks were.
    fn play(&mut self, sizes: &[u32], as_midi: bool) -> f32 {
        let (mut peak, mut played) = (0.0f32, true);
        for (i, &frames) in sizes.iter().enumerate() {
            let mut events = vec![];
            if i == 0 {
                events.push(if as_midi { midi_event(sizes[0] - 1, 0x90, 60, 100) } else { note_event(CLAP_EVENT_NOTE_ON, sizes[0] - 1, 60, 0.8) });
            }
            let p = self.block(frames as usize, events);
            played = played && p >= 0.0;
            peak = peak.max(p);
        }
        check(played, "every block of the sequence is processed");
        self.ring_out(60);
        peak
    }

    /// The state saved, a part of it at a time.
    fn save(&self) -> (bool, Vec<u8>) {
        let state: &clap_plugin_state = self.extension(CLAP_EXT_STATE).unwrap();
        let mut bytes: Vec<u8> = Vec::new();
        unsafe extern "C" fn write(stream: *const clap_ostream, data: *const c_void, size: u64) -> i64 {
            let bytes = unsafe { &mut *(*stream).ctx.cast::<Vec<u8>>() };
            let n = size.min(size / 2 + 1) as usize;
            bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), n) });
            n as i64
        }
        let stream = clap_ostream { ctx: std::ptr::from_mut(&mut bytes).cast(), write: Some(write) };
        let saved = unsafe { state.save.unwrap()(self.plugin, &stream) };
        (saved, bytes)
    }

    /// A state loaded, a thousand bytes at a time.
    fn load(&self, bytes: &[u8]) -> bool {
        let state: &clap_plugin_state = self.extension(CLAP_EXT_STATE).unwrap();
        struct Source<'a>(&'a [u8], usize);
        unsafe extern "C" fn read(stream: *const clap_istream, buffer: *mut c_void, size: u64) -> i64 {
            let source = unsafe { &mut *(*stream).ctx.cast::<Source>() };
            let n = size.min(1000).min((source.0.len() - source.1) as u64) as usize;
            unsafe { std::ptr::copy_nonoverlapping(source.0.as_ptr().add(source.1), buffer.cast::<u8>(), n) };
            source.1 += n;
            n as i64
        }
        let mut source = Source(bytes, 0);
        let stream = clap_istream { ctx: std::ptr::from_mut(&mut source).cast(), read: Some(read) };
        unsafe { state.load.unwrap()(self.plugin, &stream) }
    }

    fn param(&self, id: u32) -> Option<f64> {
        let params: &clap_plugin_params = self.extension(CLAP_EXT_PARAMS)?;
        let mut value = -1.0;
        unsafe { params.get_value.unwrap()(self.plugin, id, &mut value) }.then_some(value)
    }

    fn start(&self, rate: f64) -> bool {
        unsafe { self.call(|p| p.activate.unwrap()(self.plugin, rate, 1, MAX_FRAMES as u32) && p.start_processing.unwrap()(self.plugin)) }
    }
    fn stop(&self) {
        unsafe {
            self.call(|p| p.stop_processing.unwrap()(self.plugin));
            self.call(|p| p.deactivate.unwrap()(self.plugin));
        }
    }
    fn destroy(self) {
        unsafe { self.call(|p| p.destroy.unwrap()(self.plugin)) };
    }
}

/// A plugin made and initialized, as the host does.
fn create(factory: *const clap_plugin_factory, host: &clap_host) -> Option<Instance> {
    let plugin = unsafe { (*factory).create_plugin.unwrap()(factory, host, c"org.oscairn.oscairn".as_ptr()) };
    if plugin.is_null() {
        return None;
    }
    if !unsafe { (*plugin).init.unwrap()(plugin) } {
        unsafe { (*plugin).destroy.unwrap()(plugin) };
        return None;
    }
    Some(Instance { plugin, left: vec![0.0; MAX_FRAMES], right: vec![0.0; MAX_FRAMES] })
}

fn contains(bytes: &[u8], text: &str) -> bool {
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}
fn text_of(chars: &[c_char]) -> String {
    unsafe { CStr::from_ptr(chars.as_ptr()) }.to_string_lossy().into_owned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [clap, synth] = args.as_slice() else { panic!("usage: clap_shell Oscairn.clap basic-synth.clap") };
    let home = std::env::temp_dir().join(format!("oscairn-clap-shell-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", &home); // the library the test builds, not the user's
    std::env::set_var("OSCAIRN_BUNDLED_PLUGINS", Path::new(synth).parent().unwrap());

    // The library: the Basic Synth alone (as plugin-core's test builds it).
    let performance = {
        let mut s = Session::new(48000.0, 512).unwrap();
        let part = s.add_part("Synth", PartInput::default(), None).unwrap();
        let node = s.add("synth", synth, "").unwrap();
        s.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
        s.commit().unwrap();
        s.save_performance_to_library("CLAP Synth", true).unwrap()
    };

    let host = host();
    let (path, binary): (CString, PathBuf) = {
        let bundle = Path::new(clap);
        let binary = if bundle.is_dir() { bundle.join("Contents/MacOS").join(bundle.file_stem().unwrap()) } else { bundle.to_owned() }; // a macOS bundle
        (CString::new(clap.as_str()).unwrap(), binary)
    };
    let binary = CString::new(binary.to_str().unwrap()).unwrap();
    let (entry, factory) = unsafe {
        let library = dlopen(binary.as_ptr(), 2); // RTLD_NOW
        assert!(!library.is_null(), "{clap} loads");
        let entry = dlsym(library, c"clap_entry".as_ptr()).cast::<clap_plugin_entry>().as_ref().expect("clap_entry");
        assert!(clap_version_is_compatible(entry.clap_version) && entry.init.unwrap()(path.as_ptr()));
        (entry, entry.get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>())
    };
    assert!(!factory.is_null(), "the .clap loads and has a plugin factory");

    unsafe {
        check((*factory).get_plugin_count.unwrap()(factory) == 1, "the factory has one plugin");
        let d = (*factory).get_plugin_descriptor.unwrap()(factory, 0).as_ref().expect("a descriptor");
        check(CStr::from_ptr(d.id).to_str() == Ok("org.oscairn.oscairn") && CStr::from_ptr(d.name).to_str() == Ok("Oscairn"), "its id and name");
        let mut features = vec![];
        let mut at = d.features;
        while !at.is_null() && !(*at).is_null() {
            features.push(CStr::from_ptr(*at).to_owned());
            at = at.add(1);
        }
        let has = |f: &CStr| features.iter().any(|x| x.as_c_str() == f);
        check(
            has(CLAP_PLUGIN_FEATURE_INSTRUMENT) && has(CLAP_PLUGIN_FEATURE_SAMPLER) && has(CLAP_PLUGIN_FEATURE_SYNTHESIZER) && has(CLAP_PLUGIN_FEATURE_STEREO),
            "its features: instrument, sampler, synthesizer, stereo",
        );
        check((*factory).get_plugin_descriptor.unwrap()(factory, 1).is_null(), "no second descriptor");
        check((*factory).create_plugin.unwrap()(factory, &host, c"org.example.other".as_ptr()).is_null(), "an ID that is not its own makes nothing");
    }

    // Picked by the environment (temporary, until the editor), at init.
    std::env::set_var("OSCAIRN_CLAP_PERFORMANCE", &performance);
    let mut a = create(factory, &host).expect("an instance is created and initialized");
    std::env::remove_var("OSCAIRN_CLAP_PERFORMANCE");

    unsafe {
        let audio: &clap_plugin_audio_ports = a.extension(CLAP_EXT_AUDIO_PORTS).expect("audio ports");
        let notes: &clap_plugin_note_ports = a.extension(CLAP_EXT_NOTE_PORTS).expect("note ports");
        check(audio.count.unwrap()(a.plugin, false) == 17 && audio.count.unwrap()(a.plugin, true) == 0, "the main output and 16 more, no input");
        let mut port = std::mem::zeroed::<clap_audio_port_info>();
        check(
            audio.get.unwrap()(a.plugin, 0, false, &mut port)
                && port.channel_count == 2
                && port.flags & CLAP_AUDIO_PORT_IS_MAIN != 0
                && CStr::from_ptr(port.port_type) == CLAP_PORT_STEREO,
            "the output is the main stereo port",
        );
        for i in 1..17 {
            check(
                audio.get.unwrap()(a.plugin, i, false, &mut port) && port.id == i && port.channel_count == 2 && port.flags & CLAP_AUDIO_PORT_IS_MAIN == 0 && text_of(&port.name) == format!("Out {i}"),
                format!("optional stereo output {i}"),
            );
        }
        check(!audio.get.unwrap()(a.plugin, 17, false, &mut port), "no more audio outputs");
        let mut note_port = std::mem::zeroed::<clap_note_port_info>();
        check(notes.count.unwrap()(a.plugin, true) == 1 && notes.count.unwrap()(a.plugin, false) == 0, "one note input, no note output");
        check(
            notes.get.unwrap()(a.plugin, 0, true, &mut note_port) && note_port.supported_dialects & CLAP_NOTE_DIALECT_CLAP != 0 && note_port.supported_dialects & CLAP_NOTE_DIALECT_MIDI != 0,
            "it takes CLAP and MIDI notes",
        );
        let latency: &clap_plugin_latency = a.extension(CLAP_EXT_LATENCY).expect("latency");
        let tail: &clap_plugin_tail = a.extension(CLAP_EXT_TAIL).expect("tail");
        check(latency.get.unwrap()(a.plugin) == 0, "latency 0");
        check(tail.get.unwrap()(a.plugin) == u32::MAX, "an infinite tail");
        check(a.extension::<c_void>(CLAP_EXT_STATE).is_some() && a.extension::<c_void>(CLAP_EXT_PARAMS).is_some(), "state and parameters");

        // Parameters: the universal controls, a fixed list with stable IDs.
        let params: &clap_plugin_params = a.extension(CLAP_EXT_PARAMS).unwrap();
        check(params.count.unwrap()(a.plugin) == 256, "the parameters: 8 knobs, 8 sliders, 2 wheels, the scene, and the slots to learn");
        let (names, ids) = (["Knob 1", "Knob 8", "Slider 1", "Slider 8", "Pitch Wheel", "Mod Wheel", "Scene"], [0u32, 7, 8, 15, 16, 17, 18]);
        let mut info = std::mem::zeroed::<clap_param_info>();
        for (name, id) in names.iter().zip(ids) {
            check(
                params.get_info.unwrap()(a.plugin, id, &mut info) && info.id == id && text_of(&info.name) == *name && info.flags & CLAP_PARAM_IS_AUTOMATABLE != 0,
                format!("parameter {name} at its ID, automatable"),
            );
            check((info.flags & CLAP_PARAM_IS_STEPPED != 0) == (id == 18), format!("{name} is {}", if id == 18 { "stepped" } else { "continuous" }));
        }
        check(!params.get_info.unwrap()(a.plugin, 256, &mut info), "no parameter past them");
        for i in 19..256 {
            check(
                params.get_info.unwrap()(a.plugin, i, &mut info)
                    && info.id == i
                    && text_of(&info.name) == format!("Slot {} (unassigned)", i + 1)
                    && (info.min_value, info.max_value) == (0.0, 1.0)
                    && info.flags == CLAP_PARAM_IS_AUTOMATABLE,
                format!("slot {} waits to be learned", i + 1),
            );
        }
        check(
            a.param(8) == Some(1.0) && a.param(16) == Some(0.5) && a.param(300).is_none(),
            "defaults: slider 1 up, the pitch wheel centered; an unknown ID has none",
        );
        let (mut text, mut value) = ([0 as c_char; 64], 0.0);
        let value_to_text = |id: u32, value: f64, text: &mut [c_char; 64]| params.value_to_text.unwrap()(a.plugin, id, value, text.as_mut_ptr(), 64);
        let text_to_value = |id: u32, text: &CStr, value: &mut f64| params.text_to_value.unwrap()(a.plugin, id, text.as_ptr(), value);
        check(
            value_to_text(0, 0.25, &mut text) && text_of(&text) == "25%" && text_to_value(0, c"25%", &mut value) && value == 0.25,
            "a knob's value as text and back",
        );
        check(
            value_to_text(18, 3.0, &mut text)
                && text_of(&text) == "Scene 3"
                && text_to_value(18, c"Scene 3", &mut value)
                && value == 3.0
                && text_to_value(18, c"Off", &mut value)
                && value == 0.0,
            "the scene as text and back",
        );
        check(!text_to_value(0, c"loud", &mut value), "text that is no value is refused");
    }

    // Two sample rates, blocks of several sizes with notes as CLAP events and as MIDI.
    for rate in [44100.0, 48000.0] {
        check(a.start(rate), format!("activates and starts at {rate}"));
        check(a.settle(), format!("the Performance picked at init loads and sounds at {rate}"));
        let sequences: Vec<Vec<u32>> =
            vec![vec![1; 4800], vec![64; 75], vec![128; 38], vec![480; 10], vec![1, 7, 512, 33, 480, 64, 2, 300, 128, 511, 17, 256, 1, 90, 512], vec![4096, 4096], vec![3000, 1100, 1]];
        for sizes in &sequences {
            for as_midi in [false, true] {
                let peak = a.play(sizes, as_midi);
                check(peak > 0.01, format!("notes sound at blocks of {}{} {} at {rate}: {peak}", sizes[0], if sizes.len() > 1 && sizes[1] != sizes[0] { " and varying" } else { "" }, if as_midi { "as MIDI" } else { "as CLAP events" }));
            }
        }
        a.stop();
    }

    check(a.start(48000.0), "activates again");
    // A block longer than the core's is played whole, each part of it in its place: nothing before the note, sound after it.
    a.left.fill(9.0);
    a.block(MAX_FRAMES, vec![note_event(CLAP_EVENT_NOTE_ON, 3000, 60, 0.8)]);
    let loudest = |a: &Instance, from: usize, to: usize| a.left[from..to].iter().fold(0.0f32, |peak, x| peak.max(x.abs()));
    check(
        loudest(&a, 0, 3000) < 0.001 && loudest(&a, 3000, MAX_FRAMES) > 0.01 && loudest(&a, 3000, MAX_FRAMES) < 2.0,
        "a note late in a long block sounds from its frame on",
    );
    a.ring_out(60);

    // The rest of MIDI: controllers, bend, both pressures and the sustain pedal go in beside notes without harm.
    check(
        a.block(
            512,
            vec![
                midi_event(0, 0xb0, 1, 64),
                midi_event(10, 0xe0, 0, 96),
                midi_event(20, 0xd0, 80, 0),
                midi_event(30, 0xb0, 64, 127),
                midi_event(40, 0x90, 64, 100),
                midi_event(50, 0xa0, 64, 70),
                midi_event(60, 0x80, 64, 0),
                midi_event(70, 0xb0, 64, 0),
                midi_event(80, 0xc0, 3, 0),
                note_event(CLAP_EVENT_NOTE_CHOKE, 90, 64, 0.0),
                note_event(CLAP_EVENT_NOTE_OFF, 100, -1, 0.0),
                midi_event(110, 0xf8, 0, 0),
            ],
        ) >= 0.0,
        "controllers, bend, pressure and sustain are taken",
    );
    check(a.block(0, vec![]) >= 0.0 && a.block(512, vec![note_event(CLAP_EVENT_NOTE_ON, 100_000, 60, 0.8)]) >= 0.0, "an empty block, and an event past the block's end, are taken");
    check(a.play(&[128, 128], false) > 0.01, "and it still sounds");

    // Automation: slider 1 plays part 1's level, as the device's fader does. Values come in process() and play at the control thread's
    // next tick; the slider is moved from where it rests so its pickup catches.
    let ticks = |a: &mut Instance| {
        for _ in 0..50 {
            a.block(128, vec![]);
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    a.block(128, vec![param_event(0, 8, 1.0), param_event(64, 8, 0.0)]);
    ticks(&mut a);
    check(a.param(8) == Some(0.0), "the automated value is the parameter's");
    check(a.play(&[128, 128, 128], false) < 0.001, "slider 1 down silences part 1");
    a.block(128, vec![param_event(0, 8, 1.0)]);
    ticks(&mut a);
    check(a.play(&[128, 128, 128], false) > 0.01, "and up brings it back");
    a.block(128, vec![param_event(0, 17, 0.7), param_event(1, 16, 0.9), param_event(2, 0, 0.3), param_event(3, 18, 2.0), param_event(4, 300, 1.0)]);
    ticks(&mut a);
    check(a.play(&[128, 128], false) > 0.01, "the wheels, a knob, a scene the Performance does not have and an unknown ID change nothing that silences it");
    a.block(128, vec![param_event(0, 16, 0.5), param_event(1, 17, 0.0)]);

    // flush() sets values outside process(), and the state keeps them.
    unsafe {
        let params: &clap_plugin_params = a.extension(CLAP_EXT_PARAMS).unwrap();
        let mut flushed = vec![param_event(0, 2, 0.25)];
        let input = clap_input_events { ctx: std::ptr::from_mut(&mut flushed).cast(), size: Some(size), get: Some(get) };
        let output = clap_output_events { ctx: null_mut(), try_push: Some(refuse) };
        params.flush.unwrap()(a.plugin, &input, &output);
    }
    check(a.param(2) == Some(0.25), "a value flushed is the parameter's");

    // State: save, destroy, restore in a new instance (no pick in the environment) and get the Performance.
    let (saved, state) = a.save();
    check(saved && state.len() > 8 && &state[..4] == b"OSPS" && contains(&state, &performance) && contains(&state, "CLAP Synth"), "the state is the core's, with the Performance's identity");
    a.stop();
    a.destroy();

    let mut b = create(factory, &host).expect("a second instance is created");
    let before = VALUE_RESCANS.load(SeqCst);
    check(b.load(&state), "it takes the saved state");
    check(VALUE_RESCANS.load(SeqCst) == before + 1, "a load asks the host to reread the parameters' values");
    check(b.param(2) == Some(0.25) && b.param(8) == Some(1.0), "the parameters' values come back with it, at once");
    check(b.start(44100.0), "activates at once after the state, while it loads"); // CLAP hosts activate in either order
    check(b.settle(), "and plays the same Performance");
    let (saved, again) = b.save();
    check(saved && contains(&again, &performance) && contains(&again, "CLAP Synth"), "its own save names the same Performance");

    // Refused: states that are not ours change nothing and do not crash.
    check(!b.load(&[]) && !b.load(&[1, 2, 3]), "an empty state and bytes that are no state are refused");
    let mut newer = state.clone();
    newer[4] = state[4] + 1;
    check(!b.load(&newer), "a state of a later version is refused");
    check(!b.load(&state[..state.len() / 2]), "a truncated state is refused");
    let noise: Vec<u8> = (0..100_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    check(!b.load(&noise), "noise is refused");
    let mut long = state[..32].to_vec();
    long[8..12].copy_from_slice(&[0xff, 0xff, 0xff, 0x7f]); // a string far longer than the state
    check(!b.load(&long), "a state whose lengths run past its end is refused");
    check(b.play(&[128, 128, 128], false) > 0.01, "the Performance plays on after them");

    // A state that is ours but whose Performance does not open: the one before plays on and the project's state comes back as it came,
    // so saving the project loses nothing.
    let mut broken = state.clone();
    let (from, to) = (b"\"version\":14", b"\"version\":99");
    let at = broken.windows(from.len()).position(|w| w == from);
    check(at.is_some(), "the state holds the Performance's document");
    if let Some(at) = at {
        broken[at..at + to.len()].copy_from_slice(to);
    }
    check(b.load(&broken), "a state whose Performance will not open is taken (it fails in the load)");
    for _ in 0..400 {
        b.block(128, vec![]);
        std::thread::sleep(Duration::from_millis(2)); // the load runs and fails
    }
    check(b.save().1 == broken, "its state comes back byte for byte");
    check(b.play(&[128, 128, 128], false) > 0.01, "and the Performance before it still plays");
    b.stop();
    b.destroy();

    // Destroyed while its load is running, and a plugin that never activated.
    std::env::set_var("OSCAIRN_CLAP_PERFORMANCE", &performance);
    create(factory, &host).expect("a third instance is created").destroy();
    create(factory, &host).expect("a fourth instance is created").destroy();

    unsafe { entry.deinit.unwrap()() };
    let _ = std::fs::remove_dir_all(&home);
    check(ALLOCATED.load(SeqCst) == 0, format!("the blocks allocated {} times", ALLOCATED.load(SeqCst)));
    let failures = FAILURES.load(SeqCst);
    assert_eq!(failures, 0, "{failures} failures");
    println!("oscairn.clap: all checks passed");
}

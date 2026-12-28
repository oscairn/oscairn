// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Rust Modular held to the C++ plugin it replaces (#451). tests/vectors/<os>-<arch>.txt is what that plugin
//! answered on that system: first everything it says of itself, as text; then one line per seeded run with a hash
//! (FNV-1a) of every output sample's bits and every parameter value after every block, and the length and hash of the
//! state it saved at the end. A run plays one of the 22 presets, or loads a generated state (patches of every module
//! type, cables, feedback, unknown types, values out of range, damaged numbers, every play and arpeggiator mode), and
//! then plays random blocks of 0 to 600 frames: CLAP and MIDI notes, chokes, sustain, all notes off, bend, wheel,
//! pressure, macros, level, preset changes, tempo, events out of order and past the block, resets, saving and
//! loading its own state, flushes and a new sample rate. No process call of the Rust plugin may allocate.
//!
//! The C++ is plugins/modular at the commit this file came with, built with JUCE 9.0.4 and -ffp-contract=off (Rust
//! does not fuse a multiply and an add); its math is the C library's, so a recording holds for the system it was made
//! on. Each C++ run is recorded in a process of its own: its modules draw random seeds from one counter for the whole
//! process, where the Rust plugin keeps one per instance. To record (macOS, or Linux in Docker for CI's Linux):
//!   OSCAIRN_MODULAR_RECORD=<oscairn-modular-cpp.clap> cargo test --release --test vectors
use oscairn_plugin::clap_sys::audio_buffer::clap_audio_buffer;
use oscairn_plugin::clap_sys::entry::clap_plugin_entry;
use oscairn_plugin::clap_sys::events::*;
use oscairn_plugin::clap_sys::ext::audio_ports::*;
use oscairn_plugin::clap_sys::ext::note_ports::*;
use oscairn_plugin::clap_sys::ext::params::*;
use oscairn_plugin::clap_sys::ext::state::*;
use oscairn_plugin::clap_sys::factory::plugin_factory::*;
use oscairn_plugin::clap_sys::host::clap_host;
use oscairn_plugin::clap_sys::plugin::clap_plugin;
use oscairn_plugin::clap_sys::process::*;
use oscairn_plugin::clap_sys::stream::{clap_istream, clap_ostream};
use oscairn_plugin::CLAP_VERSION;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void, CStr, CString};
use std::fmt::Write;
use std::mem::size_of;
use std::ptr::{from_ref, null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

struct Counting;
thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u32> = const { Cell::new(0) };
}
// SAFETY: System's allocator with a thread-local count beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            ALLOCATIONS.with(|n| n.set(n.get() + 1));
        }
        // SAFETY: the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: the caller's pointer, from alloc.
        unsafe { System.dealloc(p, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// xorshift64*.
struct Random(u64);
impl Random {
    fn new(seed: u64) -> Random {
        Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }
    fn below(&mut self, n: u32) -> u32 {
        (self.next() % u64::from(n)) as u32
    }
    fn one_in(&mut self, n: u32) -> bool {
        self.below(n) == 0
    }
    fn of<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len() as u32) as usize]
    }
    fn unit(&mut self) -> f64 {
        f64::from(self.below(1 << 24)) / f64::from(1 << 24)
    }
}

#[derive(Default)]
struct Hash(u64);
impl Hash {
    fn add(&mut self, bytes: &[u8]) {
        if self.0 == 0 {
            self.0 = 0xcbf2_9ce4_8422_2325;
        }
        for b in bytes {
            self.0 = (self.0 ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
        }
    }
}

/// An input event.
enum In {
    Note(clap_event_note),
    Expression(clap_event_note_expression),
    Param(clap_event_param_value),
    Midi(clap_event_midi),
}

impl In {
    fn header(&self) -> *const clap_event_header {
        match self {
            In::Note(e) => from_ref(e).cast(),
            In::Expression(e) => from_ref(e).cast(),
            In::Param(e) => from_ref(e).cast(),
            In::Midi(e) => from_ref(e).cast(),
        }
    }
}

fn header<T>(type_: u16, time: u32) -> clap_event_header {
    clap_event_header { size: size_of::<T>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_, flags: 0 }
}
fn note(type_: u16, key: i16, velocity: f64, time: u32) -> In {
    In::Note(clap_event_note { header: header::<clap_event_note>(type_, time), note_id: -1, port_index: 0, channel: 0, key, velocity })
}
fn param(id: u32, value: f64, time: u32) -> In {
    In::Param(clap_event_param_value {
        header: header::<clap_event_param_value>(CLAP_EVENT_PARAM_VALUE, time),
        param_id: id,
        cookie: null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    })
}
fn midi(data: [u8; 3], time: u32) -> In {
    In::Midi(clap_event_midi { header: header::<clap_event_midi>(CLAP_EVENT_MIDI, time), port_index: 0, data })
}

unsafe extern "C" fn list_size(l: *const clap_input_events) -> u32 {
    // SAFETY: our list, its ctx a Vec<In>.
    unsafe { (*(*l).ctx.cast::<Vec<In>>()).len() as u32 }
}
unsafe extern "C" fn list_get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
    // SAFETY: as list_size; an index the plugin was told of.
    unsafe { (&(*(*l).ctx.cast::<Vec<In>>()))[i as usize].header() }
}
unsafe extern "C" fn push(_: *const clap_output_events, _: *const clap_event_header) -> bool {
    true
}
static OUT: clap_output_events = clap_output_events { ctx: null_mut(), try_push: Some(push) };

unsafe extern "C" fn no_extension(_: *const clap_host, _: *const c_char) -> *const c_void {
    null()
}
unsafe extern "C" fn nothing(_: *const clap_host) {}
unsafe extern "C" fn callback(h: *const clap_host) {
    // SAFETY: our host, its data the instance's flag.
    unsafe { (*(*h).host_data.cast::<AtomicBool>()).store(true, Relaxed) };
}

unsafe extern "C" fn write(s: *const clap_ostream, data: *const c_void, n: u64) -> i64 {
    // SAFETY: our stream, its ctx a RefCell<Vec<u8>>; the plugin's bytes. Taken a little at a time.
    unsafe {
        let n = n.min(777) as usize;
        (*(*s).ctx.cast::<RefCell<Vec<u8>>>()).borrow_mut().extend_from_slice(std::slice::from_raw_parts(data.cast::<u8>(), n));
        n as i64
    }
}
unsafe extern "C" fn read(s: *const clap_istream, data: *mut c_void, n: u64) -> i64 {
    // SAFETY: our stream, its ctx a RefCell<&[u8]> of what is left; the plugin's buffer of n bytes.
    unsafe {
        let mut rest = (*(*s).ctx.cast::<RefCell<&[u8]>>()).borrow_mut();
        let k = rest.len().min(n as usize).min(1000);
        std::ptr::copy_nonoverlapping(rest.as_ptr(), data.cast::<u8>(), k);
        *rest = &rest[k..];
        k as i64
    }
}

/// The CLAP entry of the plugin under test: the C++ build being recorded, or this crate's.
fn entry() -> *const clap_plugin_entry {
    #[cfg(unix)]
    if let Ok(path) = std::env::var("OSCAIRN_MODULAR_PLUGIN") {
        extern "C" {
            fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
            fn dlsym(library: *mut c_void, name: *const c_char) -> *const c_void;
        }
        let file = CString::new(path.clone()).unwrap();
        // SAFETY: the plugin the caller names, kept loaded; 2 is RTLD_NOW.
        unsafe {
            let library = dlopen(file.as_ptr(), 2);
            assert!(!library.is_null(), "{path} does not load");
            return dlsym(library, c"clap_entry".as_ptr()).cast();
        }
    }
    &oscairn_modular::clap_entry
}

fn factory(entry: *const clap_plugin_entry) -> &'static clap_plugin_factory {
    // SAFETY: the plugin's entry, called as CLAP orders it.
    unsafe {
        assert!((*entry).init.unwrap()(c"".as_ptr()));
        &*(*entry).get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>()
    }
}

/// One plugin instance, activated.
struct Instance {
    p: &'static clap_plugin,
    _host: Box<clap_host>,
    called: Box<AtomicBool>,
    params: &'static clap_plugin_params,
    state: &'static clap_plugin_state,
    rust: bool,
    l: Vec<f32>,
    r: Vec<f32>,
}

impl Instance {
    fn new(rate: f64) -> Instance {
        let rust = std::env::var("OSCAIRN_MODULAR_PLUGIN").is_err();
        let f = factory(entry());
        let called = Box::new(AtomicBool::new(false));
        let host = Box::new(clap_host {
            clap_version: CLAP_VERSION,
            host_data: from_ref(&*called).cast_mut().cast(),
            name: c"vectors".as_ptr(),
            vendor: c"".as_ptr(),
            url: c"".as_ptr(),
            version: c"0".as_ptr(),
            get_extension: Some(no_extension),
            request_restart: Some(nothing),
            request_process: Some(nothing),
            request_callback: Some(callback),
        });
        // SAFETY: the plugin's factory and tables, used on this one thread as CLAP orders.
        unsafe {
            let p = &*f.create_plugin.unwrap()(f, &*host, c"org.oscairn.modular".as_ptr());
            assert!(p.init.unwrap()(p));
            let ext = |id: &CStr| p.get_extension.unwrap()(p, id.as_ptr());
            let params = &*ext(CLAP_EXT_PARAMS).cast::<clap_plugin_params>();
            let state = &*ext(CLAP_EXT_STATE).cast::<clap_plugin_state>();
            let mut i = Instance { p, _host: host, called, params, state, rust, l: vec![0.0; 1024], r: vec![0.0; 1024] };
            i.activate(rate);
            i
        }
    }

    fn activate(&mut self, rate: f64) {
        // SAFETY: as new.
        unsafe {
            assert!((self.p.activate.unwrap())(self.p, rate, 1, 1024));
            assert!((self.p.start_processing.unwrap())(self.p));
        }
    }

    fn deactivate(&mut self) {
        // SAFETY: as new.
        unsafe {
            (self.p.stop_processing.unwrap())(self.p);
            (self.p.deactivate.unwrap())(self.p);
        }
    }

    /// One block; the host's main-thread callback after it, when asked for.
    fn process(&mut self, frames: u32, events: &Vec<In>, tempo: Option<f64>) -> i32 {
        let status = self.process_only(frames, events, tempo);
        self.main_thread();
        status
    }

    /// One block, its main-thread callback left for later.
    fn process_only(&mut self, frames: u32, events: &Vec<In>, tempo: Option<f64>) -> i32 {
        let transport = tempo.map(|tempo| clap_event_transport {
            header: header::<clap_event_transport>(CLAP_EVENT_TRANSPORT, 0),
            flags: CLAP_TRANSPORT_HAS_TEMPO,
            song_pos_beats: 0,
            song_pos_seconds: 0,
            tempo,
            tempo_inc: 0.0,
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: 0,
            bar_number: 0,
            tsig_num: 4,
            tsig_denom: 4,
        });
        self.l[..frames as usize].fill(f32::NAN);
        self.r[..frames as usize].fill(f32::NAN);
        let mut channels = [self.l.as_mut_ptr(), self.r.as_mut_ptr()];
        let mut out = clap_audio_buffer { data32: channels.as_mut_ptr(), data64: null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
        let input = clap_input_events { ctx: from_ref(events).cast_mut().cast(), size: Some(list_size), get: Some(list_get) };
        let process = clap_process {
            steady_time: -1,
            frames_count: frames,
            transport: transport.as_ref().map_or(null(), from_ref),
            audio_inputs: null(),
            audio_outputs: &mut out,
            audio_inputs_count: 0,
            audio_outputs_count: 1,
            in_events: &input,
            out_events: &OUT,
        };
        ALLOCATIONS.with(|n| n.set(0));
        COUNTING.with(|c| c.set(self.rust));
        // SAFETY: the plugin, our buffers and lists for this call.
        let status = unsafe { (self.p.process.unwrap())(self.p, &process) };
        COUNTING.with(|c| c.set(false));
        assert_ne!(status, CLAP_PROCESS_ERROR);
        assert_eq!(ALLOCATIONS.with(Cell::get), 0, "a process call allocated");
        status
    }

    fn main_thread(&mut self) {
        if self.called.swap(false, Relaxed) {
            // SAFETY: as new.
            unsafe { (self.p.on_main_thread.unwrap())(self.p) };
        }
    }

    fn flush(&mut self, events: &Vec<In>) {
        let input = clap_input_events { ctx: from_ref(events).cast_mut().cast(), size: Some(list_size), get: Some(list_get) };
        // SAFETY: as new.
        unsafe { (self.params.flush.unwrap())(self.p, &input, &OUT) };
        self.main_thread();
    }

    fn reset(&mut self) {
        // SAFETY: as new.
        unsafe { (self.p.reset.unwrap())(self.p) };
    }

    fn value(&self, id: u32) -> f64 {
        let mut v = f64::NAN;
        // SAFETY: as new.
        assert!(unsafe { (self.params.get_value.unwrap())(self.p, id, &mut v) });
        v
    }

    fn save(&self) -> Vec<u8> {
        let bytes = RefCell::new(Vec::new());
        let stream = clap_ostream { ctx: from_ref(&bytes).cast_mut().cast(), write: Some(write) };
        // SAFETY: as new.
        assert!(unsafe { (self.state.save.unwrap())(self.p, &stream) });
        bytes.into_inner()
    }

    fn load(&mut self, bytes: &[u8]) -> bool {
        let rest = RefCell::new(bytes);
        let stream = clap_istream { ctx: from_ref(&rest).cast_mut().cast(), read: Some(read) };
        // SAFETY: as new.
        unsafe { (self.state.load.unwrap())(self.p, &stream) }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.deactivate();
        // SAFETY: as new; not used after.
        unsafe { (self.p.destroy.unwrap())(self.p) };
    }
}

/// Everything the plugin says of itself.
fn describe() -> String {
    let mut o = String::new();
    let i = Instance::new(48000.0);
    let p = i.p;
    // SAFETY: the plugin's own tables and texts, on this one thread, with our buffers' true sizes.
    unsafe {
        let text = |t: *const c_char| CStr::from_ptr(t).to_string_lossy().into_owned();
        let d = &*p.desc;
        // The version is left out: it moves with the binary (0.1.0 was the C++).
        for t in [d.id, d.name, d.vendor, d.url, d.manual_url, d.support_url, d.description] {
            writeln!(o, "descriptor {:?}", text(t)).unwrap();
        }
        for feature in (0..).map(|k| *d.features.add(k)).take_while(|t| !t.is_null()) {
            writeln!(o, "feature {:?}", text(feature)).unwrap();
        }
        let ports = &*p.get_extension.unwrap()(p, CLAP_EXT_AUDIO_PORTS.as_ptr()).cast::<clap_plugin_audio_ports>();
        for input in [true, false] {
            writeln!(o, "audio ports input={input} {}", ports.count.unwrap()(p, input)).unwrap();
            let mut info = std::mem::zeroed::<clap_audio_port_info>();
            if ports.get.unwrap()(p, 0, input, &mut info) {
                writeln!(o, "  id={} {:?} flags={} channels={} {:?}", info.id, text(info.name.as_ptr()), info.flags, info.channel_count, text(info.port_type))
                    .unwrap();
            }
        }
        let notes = &*p.get_extension.unwrap()(p, CLAP_EXT_NOTE_PORTS.as_ptr()).cast::<clap_plugin_note_ports>();
        for input in [true, false] {
            writeln!(o, "note ports input={input} {}", notes.count.unwrap()(p, input)).unwrap();
            let mut info = std::mem::zeroed::<clap_note_port_info>();
            if notes.get.unwrap()(p, 0, input, &mut info) {
                writeln!(o, "  id={} {}/{} {:?}", info.id, info.supported_dialects, info.preferred_dialect, text(info.name.as_ptr())).unwrap();
            }
        }
        let ext = i.params;
        let count = ext.count.unwrap()(p);
        writeln!(o, "params {count}").unwrap();
        let mut ids = Vec::new();
        for index in 0..count + 1 {
            let mut info = std::mem::zeroed::<clap_param_info>();
            if !ext.get_info.unwrap()(p, index, &mut info) {
                writeln!(o, "  {index} none").unwrap();
                continue;
            }
            writeln!(
                o,
                "  {index} {} flags={:x} {:?} {:?} {:?}..{:?} {:?} now {:?}",
                info.id,
                info.flags,
                text(info.module.as_ptr()),
                text(info.name.as_ptr()),
                info.min_value,
                info.max_value,
                info.default_value,
                i.value(info.id)
            )
            .unwrap();
            ids.push(info.id);
        }
        ids.extend([9, 99, 101, u32::MAX]);
        for &id in &ids {
            write!(o, "text {id}").unwrap();
            for value in [0.0, -0.0, 0.004, 0.005, 0.125, 0.5, 0.7, 1.0, 1.5, 2.5, 14.0, 21.0, 21.6, -1.0, 1e9, f64::INFINITY, f64::NAN] {
                let mut buffer = [0 as c_char; 256];
                let ok = ext.value_to_text.unwrap()(p, id, value, buffer.as_mut_ptr(), 256);
                write!(o, " {}", if ok { text(buffer.as_ptr()) } else { "refused".into() }).unwrap();
            }
            writeln!(o).unwrap();
            write!(o, "value {id}").unwrap();
            for t in ["Init", "Drone", "drone", "Lo-Fi Keys", "", "0", "1", "0.5", " 0.25", "0.5x", "1.5", "-0.1", "1e-1", ".5", "5.", "nan", "inf"] {
                let t = CString::new(t).unwrap();
                let mut value = 0.0f64;
                let ok = ext.text_to_value.unwrap()(p, id, t.as_ptr(), &mut value);
                write!(o, " {}", if ok { format!("{value:?}") } else { "refused".into() }).unwrap();
            }
            writeln!(o).unwrap();
        }
    }
    o.push_str(&hostile_states());
    o
}

/// What crafted and damaged states do: loaded or refused, and the values and patch after.
fn hostile_states() -> String {
    let good = String::from_utf8(Instance::new(48000.0).save()).unwrap();
    let patch = &good[good.find('<').unwrap()..];
    // The Rust plugin refuses XML deeper than 64 (its own test); the C++ had no limit.
    let deep = format!("{}{}", "<MODULE>".repeat(60), "</MODULE>".repeat(60));
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", vec![]),
        ("header only", b"oscairn-modular-1\n".to_vec()),
        ("its own", good.clone().into_bytes()),
        ("cut short", good.as_bytes()[..good.len() / 2].to_vec()),
        ("crlf", good.replace('\n', "\r\n").into_bytes()),
        ("nan value", format!("oscairn-modular-1\nnan 0 0 0 0 0 0 0 0.7 3\n{patch}").into_bytes()),
        ("value past 1", format!("oscairn-modular-1\n1.0000001 0 0 0 0 0 0 0 0.5 3\n{patch}").into_bytes()),
        ("preset past end", format!("oscairn-modular-1\n0 0 0 0 0 0 0 0 0.5 99\n{patch}").into_bytes()),
        ("eleven numbers", format!("oscairn-modular-1\n0 0 0 0 0 0 0 0 0.5 3 4\n{patch}").into_bytes()),
        ("not a patch", b"oscairn-modular-1\n0 0 0 0 0 0 0 0 0.5 3\n<OTHER/>\n".to_vec()),
        ("bad xml", b"oscairn-modular-1\n0 0 0 0 0 0 0 0 0.5 3\n<MODULAR_PATCH a=\"\n".to_vec()),
        ("deep", format!("oscairn-modular-1\n0 0 0 0 0 0 0 0 0.5 3\n<MODULAR_PATCH>{deep}</MODULAR_PATCH>").into_bytes()),
        ("binary", (0..=255u8).cycle().take(3000).collect()),
        ("too large", [b"oscairn-modular-1\n0 0 0 0 0 0 0 0 0.5 3\n".as_slice(), &vec![b' '; 9 << 20], patch.as_bytes()].concat()),
    ];
    let mut o = String::new();
    for (name, bytes) in cases {
        let mut i = Instance::new(48000.0);
        i.process(64, &vec![param(0, 0.25, 0), param(oscairn_modular::PRESET, 5.0, 0)], None);
        let ok = i.load(&bytes);
        let values: Vec<String> = (0..9).chain([oscairn_modular::PRESET]).map(|id| format!("{:?}", i.value(id))).collect();
        let mut h = Hash::default();
        h.add(&i.save());
        writeln!(o, "state {name:?} {ok} {} {:016x}", values.join(" "), h.0).unwrap();
    }
    o
}

const PRESETS: u32 = 22;
const PRESET_RUNS: u32 = 2 * PRESETS;
const RUNS: u32 = PRESET_RUNS + 100;

const TYPES: &[&str] = &[
    "osc", "noise", "filter", "formant", "ring", "vca", "adsr", "lfo", "random", "math", "drive", "delay", "crush", "pan", "fxdelay", "chorus", "reverb",
    "fxdrive", "bogus",
];
/// Each type's knobs and their ranges (a test's own copy: the patch module's table is under test).
fn knobs(type_: &str) -> &'static [(&'static str, f64, f64)] {
    match type_ {
        "osc" => &[
            ("wave", 0.0, 3.0),
            ("tune", -48.0, 48.0),
            ("fine", -100.0, 100.0),
            ("pw", 0.05, 0.95),
            ("level", 0.0, 1.0),
            ("input", 0.0, 2.0),
            ("pm", 0.0, 4.0),
            ("unison", 1.0, 7.0),
            ("spread", 0.0, 100.0),
        ],
        "noise" => &[("color", 0.0, 1.0), ("level", 0.0, 1.0)],
        "filter" => &[("mode", 0.0, 4.0), ("cutoff", 20.0, 20000.0), ("reso", 0.0, 1.0), ("track", 0.0, 1.0)],
        "formant" => &[("vowel", 0.0, 4.0), ("shift", -12.0, 12.0), ("reso", 0.0, 1.0), ("mix", 0.0, 1.0)],
        "ring" => &[("track", 0.0, 1.0), ("tune", -24.0, 48.0), ("freq", 20.0, 5000.0), ("mix", 0.0, 1.0)],
        "vca" => &[("gain", 0.0, 1.0)],
        "adsr" => &[("attack", 0.001, 2.0), ("decay", 0.001, 3.0), ("sustain", 0.0, 1.0), ("release", 0.001, 2.0), ("velocity", 0.0, 1.0)],
        "lfo" => &[("shape", 0.0, 4.0), ("rate", 0.02, 40.0), ("retrig", 0.0, 1.0), ("polarity", 0.0, 1.0), ("amount", 0.0, 1.0), ("sync", 0.0, 13.0)],
        "random" => &[("polarity", 0.0, 1.0)],
        "math" => &[("gain", -4.0, 4.0), ("offset", -1.0, 1.0), ("shape", 0.0, 2.0)],
        "drive" => &[("drive", 0.0, 1.0), ("fold", 0.0, 1.0), ("bias", -1.0, 1.0), ("level", 0.0, 1.0)],
        "delay" => &[("time", 0.1, 1000.0), ("track", 0.0, 1.0), ("tune", -24.0, 24.0), ("feedback", -0.99, 0.99), ("damp", 0.0, 1.0), ("mix", 0.0, 1.0)],
        "crush" => &[("bits", 1.0, 16.0), ("rate", 1.0, 32.0), ("mix", 0.0, 1.0)],
        "pan" => &[("pan", -1.0, 1.0)],
        "fxdelay" => &[("time", 10.0, 2000.0), ("feedback", 0.0, 0.95), ("pingpong", 0.0, 1.0), ("damp", 0.0, 1.0), ("mix", 0.0, 1.0), ("sync", 0.0, 13.0)],
        "chorus" => &[("rate", 0.05, 5.0), ("depth", 0.0, 1.0), ("mix", 0.0, 1.0)],
        "reverb" => &[("size", 0.0, 1.0), ("damp", 0.0, 1.0), ("width", 0.0, 1.0), ("mix", 0.0, 1.0)],
        "fxdrive" => &[("drive", 0.0, 1.0), ("tone", 200.0, 20000.0), ("level", 0.0, 1.0)],
        _ => &[("level", 0.0, 1.0)],
    }
}
const SOURCES: &[&str] =
    &["velocity", "note", "gate", "modwheel", "bend", "pressure", "macro1", "macro2", "macro3", "macro8", "macro9", "bogus", "module:x", ""];

/// A number as a patch may hold it: often in range, now and then out of it or not a number at all.
fn number(r: &mut Random, lo: f64, hi: f64) -> String {
    match r.below(30) {
        0 => r.of(&["abc", " 3", "1e2", "-0", "", "0x10", "+1", "nan", "1e40"]).to_owned(),
        1 => format!("{}", lo - (hi - lo) * r.unit()),
        2 => format!("{}", hi + (hi - lo) * r.unit()),
        3 => format!("{}", (lo + (hi - lo) * r.unit()).round()),
        _ => format!("{:.*}", r.below(18) as usize, lo + (hi - lo) * r.unit()),
    }
}

/// A generated state: a patch, with the parameter values and preset before it.
fn generated_state(r: &mut Random) -> String {
    let mut x = String::new();
    if !r.one_in(5) {
        x.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n\r\n");
    }
    if r.one_in(8) {
        x.push_str("<!-- a comment -->\n");
    }
    write!(
        x,
        "<MODULAR_PATCH name=\"Test &amp; &#233;\" voices=\"{}\" playMode=\"{}\" glide=\"{}\" arp=\"{}\" arpRate=\"{}\" arpOctaves=\"{}\" arpGate=\"{}\" macroName1='A'>",
        r.below(20),
        r.below(4) as i32 - (r.one_in(10) as i32),
        number(r, 0.0, 0.3),
        if r.one_in(3) { r.below(7) } else { 0 },
        r.below(8),
        r.below(6),
        number(r, 0.05, 1.0)
    )
    .unwrap();
    let modules = 1 + r.below(10);
    let mut ids = Vec::new();
    for k in 0..modules {
        let effect = r.one_in(5);
        let type_ = if effect { r.of(&["fxdelay", "chorus", "reverb", "fxdrive", "osc"]) } else { r.of(TYPES) };
        let id = if r.one_in(15) { r.below(12) } else { k + 1 };
        ids.push(id);
        let tag = if effect {
            "FX"
        } else if r.one_in(30) {
            "OTHER"
        } else {
            "MODULE"
        };
        write!(x, "\n  <{tag} id=\"{id}\" type=\"{type_}\"").unwrap();
        if effect {
            write!(x, " slot=\"{}\"", r.below(4)).unwrap();
        } else {
            write!(x, " col=\"{}\" row=\"{}\"", r.below(3), r.below(6)).unwrap();
        }
        for &(name, lo, hi) in knobs(type_) {
            if !r.one_in(3) {
                write!(x, " {name}=\"{}\"", number(r, lo, hi)).unwrap();
            }
        }
        x.push('>');
        for _ in 0..r.below(4) {
            let (name, _, _) = r.of(knobs(type_));
            let source = if r.one_in(2) { format!("module:{}", 1 + r.below(modules + 1)) } else { r.of(SOURCES).to_owned() };
            let name = if r.one_in(12) { "bogus" } else { name };
            write!(x, "<MOD param=\"{name}\" source=\"{source}\" depth=\"{}\"/>", number(r, -1.2, 1.2)).unwrap();
        }
        for _ in 0..r.below(3) {
            write!(x, "<CABLE source=\"module:{}\" amount=\"{}\"/>", 1 + r.below(modules + 1), number(r, -1.2, 1.2)).unwrap();
        }
        write!(x, "text</{tag}>").unwrap();
    }
    x.push_str("\n</MODULAR_PATCH>\n");
    let mut values = String::new();
    for k in 0..9 {
        // Only the first may be damaged: the C++ applied the values before a bad one (the Rust plugin's own test).
        if k == 0 && r.one_in(5) {
            values.push_str(r.of(&["nan ", "1.5 ", "-0.1 ", "inf ", "", "x ", "0.5  "]));
        } else {
            write!(values, "{:.17} ", r.unit()).unwrap();
        }
    }
    let preset = if r.one_in(20) { r.of(&["-3", "40", "2.7", "x", ""]).to_owned() } else { r.below(22).to_string() };
    let header = if r.one_in(30) { "oscairn-modular-2" } else { "oscairn-modular-1" };
    format!("{header}\n{values}{preset}\n{x}")
}

/// Mostly 0 to 1; now and then out of range. Values that are not finite are the Rust plugin's own tests: it drops
/// them where the C++ let them through.
fn value(r: &mut Random) -> f64 {
    if r.one_in(15) {
        r.of(&[-1.0, 2.0, 1e300, -1e300, -0.0, 1e-300])
    } else {
        r.unit()
    }
}

fn random_event(r: &mut Random, frames: u32) -> In {
    let time = match r.below(20) {
        0 => frames + r.below(50),
        _ => r.below(frames.max(1)),
    };
    let key = |r: &mut Random| if r.one_in(30) { r.of(&[-1i16, 128, 200]) } else { 36 + r.below(50) as i16 };
    match r.below(30) {
        // NoteOn velocity stays in 0..=1: the Rust SDK clamps out-of-range velocities (#970) where the C++ let them through.
        0..=7 => note(CLAP_EVENT_NOTE_ON, key(r), value(r).clamp(0.0, 1.0), time),
        8..=14 => note(CLAP_EVENT_NOTE_OFF, key(r), r.unit(), time),
        15 => note(CLAP_EVENT_NOTE_CHOKE, if r.one_in(3) { -1 } else { key(r) }, 0.0, time),
        16..=18 => midi([r.of(&[0x90, 0x80, 0x91]), 36 + r.below(50) as u8, r.below(128) as u8], time),
        19 => midi([0xb0, r.of(&[1, 64, 64, 120, 123, 7]), r.below(128) as u8], time),
        20 => midi([0xe0, r.below(128) as u8, r.below(128) as u8], time),
        21 => midi([r.of(&[0xa0, 0xd0, 0xc0, 0xf0]), 36 + r.below(50) as u8, r.below(128) as u8], time),
        22 => In::Expression(clap_event_note_expression {
            header: header::<clap_event_note_expression>(CLAP_EVENT_NOTE_EXPRESSION, time),
            expression_id: r.of(&[CLAP_NOTE_EXPRESSION_PRESSURE, CLAP_NOTE_EXPRESSION_PRESSURE, CLAP_NOTE_EXPRESSION_TUNING]),
            note_id: -1,
            port_index: 0,
            channel: 0,
            key: if r.one_in(3) { -1 } else { key(r) },
            value: value(r),
        }),
        // Parameter values stay in range: the C++ kept any value it was sent, NaN included, and then refused its own state.
        23..=27 => param(r.below(9), r.unit(), time),
        28 => param(r.of(&[50, 9, 1000]), r.unit(), time),
        _ => param(oscairn_modular::PRESET, if r.one_in(10) { r.unit() * 40.0 - 10.0 } else { f64::from(r.below(22)) + r.unit() * 0.4 }, time),
    }
}

/// One seeded run, as the line the vectors keep.
fn run(n: u32) -> String {
    let mut r = Random::new(u64::from(n) + 1);
    let mut rate = r.of(&[48000.0, 48000.0, 44100.0, 96000.0, 22050.0]);
    let mut i = Instance::new(rate);
    let mut hash = Hash::default();
    let mut first: Vec<In> = Vec::new();
    let mut loaded = String::from("-");
    if n < PRESET_RUNS {
        first.push(param(oscairn_modular::PRESET, f64::from(n % PRESETS), 0));
    } else {
        let state = generated_state(&mut r);
        loaded = i.load(state.as_bytes()).to_string();
    }
    let mut tempo = Some(120.0);
    let mut held: Vec<i16> = Vec::new();
    let mut done = 0f64;
    let mut block = 0;
    while done < rate * 3.0 {
        let (any, few) = (1 + r.below(600), 1 + r.below(20));
        let frames = if r.one_in(40) { 0 } else { r.of(&[any, 16, 64, 128, 256, 512, few]) };
        let mut events = std::mem::take(&mut first);
        // A chord to start with and now and then, so every run plays.
        if block == 1 || r.one_in(60) {
            for _ in 0..1 + r.below(4) {
                let k = 36 + r.below(50) as i16;
                held.push(k);
                events.push(note(CLAP_EVENT_NOTE_ON, k, 0.3 + 0.7 * r.unit(), r.below(frames.max(1))));
            }
        }
        if r.one_in(25) {
            for k in held.drain(..) {
                events.push(note(CLAP_EVENT_NOTE_OFF, k, 0.0, r.below(frames.max(1))));
            }
        }
        for _ in 0..r.below(4) {
            if r.one_in(3) {
                events.push(random_event(&mut r, frames));
            }
        }
        if r.one_in(50) {
            tempo = r.of(&[None, Some(90.0), Some(120.0), Some(174.5), Some(-5.0), Some(0.0)]);
        }
        i.process(frames, &events, tempo);
        for b in i.l[..frames as usize].iter().chain(&i.r[..frames as usize]) {
            hash.add(&b.to_bits().to_le_bytes());
        }
        for id in (0..9).chain([oscairn_modular::PRESET]) {
            hash.add(&i.value(id).to_bits().to_le_bytes());
        }
        match r.below(400) {
            0..=1 => i.reset(),
            2..=3 => {
                let state = i.save();
                hash.add(&state);
                assert!(i.load(&state), "a state it saved loads again");
            }
            4 => {
                let events: Vec<In> = (0..3).map(|_| random_event(&mut r, 0)).collect();
                i.flush(&events);
            }
            5 => {
                rate = r.of(&[44100.0, 48000.0, 88200.0]);
                i.deactivate();
                i.activate(rate);
            }
            _ => {}
        }
        done += f64::from(frames);
        block += 1;
    }
    let state = i.save();
    let mut h = Hash::default();
    h.add(&state);
    format!("run {n} {:016x} loaded={loaded} state {} {:016x}", hash.0, state.len(), h.0)
}

fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn vectors_file() -> String {
    format!("{}/tests/vectors/{}.txt", env!("CARGO_MANIFEST_DIR"), platform())
}

/// Run alone, in a child process the recording starts for each C++ run.
#[test]
fn one_run() {
    if let Ok(n) = std::env::var("OSCAIRN_MODULAR_RUN") {
        let n: u32 = n.parse().unwrap();
        println!("\nRESULT {}", if n == RUNS { describe().replace('\n', "\u{1}") } else { run(n) });
    }
}

#[test]
fn answers_as_the_cpp_plugin_did() {
    if let Ok(cpp) = std::env::var("OSCAIRN_MODULAR_RECORD") {
        let mut lines = Vec::new();
        for n in (RUNS..=RUNS).chain(0..RUNS) {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["one_run", "--exact", "--nocapture", "--test-threads=1"])
                .env("OSCAIRN_MODULAR_RUN", n.to_string())
                .env("OSCAIRN_MODULAR_PLUGIN", &cpp)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            let line =
                stdout.lines().find_map(|l| l.strip_prefix("RESULT ")).unwrap_or_else(|| panic!("run {n}: {stdout} {}", String::from_utf8_lossy(&out.stderr)));
            lines.push(line.replace('\u{1}', "\n").trim_end().to_owned());
        }
        std::fs::create_dir_all(format!("{}/tests/vectors", env!("CARGO_MANIFEST_DIR"))).unwrap();
        std::fs::write(vectors_file(), lines.join("\n") + "\n").unwrap();
        return;
    }
    let Ok(expected) = std::fs::read_to_string(vectors_file()) else {
        // shortcut: only the systems CI tests on are recorded; another system's C library rounds some math apart.
        println!("no recording for {}: the runs are checked for repeating only", platform());
        assert_eq!(run(PRESET_RUNS + 3), run(PRESET_RUNS + 3));
        return;
    };
    let mut got = describe().trim_end().to_owned();
    let mut failures = Vec::new();
    let mut expected_runs = expected.lines().filter(|l| l.starts_with("run "));
    let described: String = expected.lines().take_while(|l| !l.starts_with("run ")).collect::<Vec<_>>().join("\n");
    if got != described {
        failures.push(format!("described differently:\n{got}\n--- the C++ said:\n{described}"));
    }
    for n in 0..RUNS {
        got = run(n);
        let want = expected_runs.next().unwrap_or("");
        if got != want {
            failures.push(format!("{got}\n   the C++: {want}"));
        }
    }
    assert!(failures.is_empty(), "{} of {} differ:\n{}", failures.len(), RUNS + 1, failures.join("\n"));
}

// The Rust plugin's own guards, where it does not do what the C++ did.

fn values(i: &Instance) -> Vec<u64> {
    (0..9).chain([oscairn_modular::PRESET]).map(|id| i.value(id).to_bits()).collect()
}

fn peak(i: &Instance, frames: u32) -> f32 {
    i.l[..frames as usize].iter().chain(&i.r[..frames as usize]).fold(0.0, |m, x| if x.is_finite() { m.max(x.abs()) } else { f32::INFINITY })
}

#[test]
fn values_that_are_not_finite_change_nothing() {
    let mut i = Instance::new(48000.0);
    // Arp Sparkle: its arpeggiator and delay follow the tempo.
    i.process(64, &vec![param(oscairn_modular::PRESET, 12.0, 0)], None);
    let before = values(&i);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut events: Vec<In> = (0..9).map(|id| param(id, bad, 0)).collect();
        events.push(param(oscairn_modular::PRESET, bad, 0));
        events.push(note(CLAP_EVENT_NOTE_ON, 60, bad, 1));
        events.push(In::Expression(clap_event_note_expression {
            header: header::<clap_event_note_expression>(CLAP_EVENT_NOTE_EXPRESSION, 2),
            expression_id: CLAP_NOTE_EXPRESSION_PRESSURE,
            note_id: -1,
            port_index: 0,
            channel: 0,
            key: -1,
            value: bad,
        }));
        i.process(256, &events, Some(bad));
        assert!(peak(&i, 256).is_finite());
        i.flush(&events);
        assert_eq!(values(&i), before, "{bad} changed a value");
    }
    // Every note still plays, and the state it saves loads.
    i.process(64, &vec![note(CLAP_EVENT_NOTE_ON, 60, 0.9, 0)], None);
    let mut loud = 0f32;
    for _ in 0..40 {
        i.process(256, &vec![], None);
        loud = loud.max(peak(&i, 256));
    }
    assert!(loud.is_finite() && loud > 0.01, "{loud}");
    let state = i.save();
    assert!(i.load(&state));
    // Arp Sparkle, Vowel Lead and Drone: an arpeggiator, a delay and LFOs that follow the tempo. A tempo that is
    // not a number is ignored; a huge one is held to 1000 bpm.
    let play = |preset: u32, tempo: f64| {
        let mut i = Instance::new(48000.0);
        i.process(64, &vec![param(oscairn_modular::PRESET, f64::from(preset), 0), note(CLAP_EVENT_NOTE_ON, 60, 0.9, 1)], Some(120.0));
        let mut out = Vec::new();
        for _ in 0..200 {
            i.process(256, &vec![], Some(tempo));
            out.extend(i.l[..256].iter().chain(&i.r[..256]).map(|x| x.to_bits()));
        }
        out
    };
    for preset in [12, 13, 21] {
        let (steady, fastest) = (play(preset, 120.0), play(preset, 1000.0));
        for (bad, same) in [(f64::INFINITY, &steady), (f64::NAN, &steady), (f64::NEG_INFINITY, &steady), (1e300, &fastest)] {
            assert!(play(preset, bad) == *same, "preset {preset}: tempo {bad:e} played differently");
        }
    }
}

#[test]
fn values_out_of_range_are_clamped_and_still_save() {
    // The C++ kept 2.0 as it came, then refused the state it saved.
    let mut i = Instance::new(48000.0);
    i.process(64, &vec![param(0, 2.0, 0), param(8, -1.0, 0), param(oscairn_modular::PRESET, 99.0, 0)], None);
    assert_eq!((i.value(0), i.value(8), i.value(oscairn_modular::PRESET)), (1.0, 0.0, 21.0));
    let state = i.save();
    assert!(i.load(&state));
}

#[test]
fn a_refused_state_changes_nothing() {
    let good = String::from_utf8(Instance::new(48000.0).save()).unwrap();
    let patch = &good[good.find('<').unwrap()..];
    let deep = |n: usize| format!("oscairn-modular-1\n0 0 0 0 0 0 0 0 0.5 3\n<MODULAR_PATCH>{}{}</MODULAR_PATCH>", "<MODULE>".repeat(n), "</MODULE>".repeat(n));
    let cases = [
        // The C++ took the first eight values before it refused the ninth.
        format!("oscairn-modular-1\n0.5 0.5 0.5 0.5 0.5 0.5 0.5 0.5 1.5 3\n{patch}"),
        deep(65),
        deep(400_000), // under the 8 MB limit; the C++ parser recursed for each level
        format!("oscairn-modular-1\n0.5 0.5 0.5 0.5 0.5 0.5 0.5 0.5 0.5 3\n{}", &patch[..patch.len() - 20]),
    ];
    for (k, case) in cases.iter().enumerate() {
        let mut i = Instance::new(48000.0);
        i.process(64, &vec![param(0, 0.25, 0), param(oscairn_modular::PRESET, 5.0, 0)], None);
        let (before, state) = (values(&i), i.save());
        assert!(!i.load(case.as_bytes()), "case {k} loaded");
        assert_eq!((values(&i), i.save()), (before, state), "case {k} changed something");
    }
    // Sixty-four levels is still a patch (an empty one).
    assert!(Instance::new(48000.0).load(deep(63).as_bytes()));
}

#[test]
fn sleeps_when_silent_and_not_while_a_tail_rings() {
    for preset in 0..PRESETS {
        let mut i = Instance::new(48000.0);
        i.process(64, &vec![param(oscairn_modular::PRESET, f64::from(preset), 0)], None);
        // The new patch fades in over 20 ms, its effects' delay lines empty out; then, with no notes, it sleeps.
        assert_eq!((0..48000 * 3 / 256).map(|_| i.process(256, &vec![], None)).last(), Some(CLAP_PROCESS_SLEEP), "preset {preset} idle");
        i.process(64, &vec![note(CLAP_EVENT_NOTE_ON, 60, 0.9, 0)], None);
        for _ in 0..20 {
            assert_eq!(i.process(256, &vec![], None), CLAP_PROCESS_CONTINUE, "preset {preset} playing");
        }
        i.process(64, &vec![note(CLAP_EVENT_NOTE_OFF, 60, 0.0, 0)], None);
        // Asleep in the end, and until then only while it makes no sound.
        let mut blocks = 0;
        while i.process(256, &vec![], None) != CLAP_PROCESS_SLEEP {
            blocks += 1;
            assert!(blocks < 48000 * 60 / 256, "preset {preset} never sleeps");
        }
        assert!(peak(&i, 256) <= 1e-6, "preset {preset} slept at {}", peak(&i, 256));
    }
}

#[test]
fn stays_awake_for_an_echo_after_a_silence() {
    // Acid Bass: a short note, then a dotted eighth (375 ms) echo after a silence.
    let mut i = Instance::new(48000.0);
    i.process(64, &vec![param(oscairn_modular::PRESET, 11.0, 0)], None);
    (0..8).for_each(|_| _ = i.process(256, &vec![], None));
    i.process(64, &vec![note(CLAP_EVENT_NOTE_ON, 48, 0.9, 0), note(CLAP_EVENT_NOTE_OFF, 48, 0.0, 32)], None);
    let (mut gap, mut last_sound, mut slept) = (false, 0, None);
    for block in 0..48000 * 10 / 256 {
        let status = i.process(256, &vec![], None);
        let loud = peak(&i, 256) > 1e-6;
        if loud {
            gap |= last_sound + 1 < block && block > 4; // sound again after quiet blocks
            last_sound = block;
            assert!(slept.is_none(), "sound in block {block}, after sleeping in block {slept:?}");
        }
        if status == CLAP_PROCESS_SLEEP && slept.is_none() {
            slept = Some(block);
        }
    }
    assert!(gap, "no silence before an echo: the test proves nothing");
    assert!(slept.is_some(), "never slept");
}

#[test]
fn a_state_loaded_after_a_preset_change_wins() {
    let mut other = Instance::new(48000.0);
    other.process(64, &vec![param(oscairn_modular::PRESET, 5.0, 0)], None);
    let state = other.save();
    let mut i = Instance::new(48000.0);
    // The preset is built on the main thread, after the host has loaded a state.
    (0..8).for_each(|_| _ = i.process(256, &vec![], None));
    let waiting = i.process_only(64, &vec![param(oscairn_modular::PRESET, 12.0, 0)], None);
    assert_eq!(waiting, CLAP_PROCESS_CONTINUE, "asleep with a preset still to build");
    assert!(i.load(&state));
    i.main_thread();
    assert!(i.save() == state, "the preset replaced the loaded state");
}

#[test]
fn a_state_with_too_many_modules_is_refused_fast() {
    for item in [r#"<MODULE type="delay"/>"#, r#"<FX type="fxdelay"/>"#] {
        let state = format!("oscairn-modular-1\n0 0 0 0 0 0 0 0 0.5 3\n<MODULAR_PATCH>{}</MODULAR_PATCH>", item.repeat(20_000));
        let mut i = Instance::new(48000.0);
        let start = std::time::Instant::now();
        assert!(!i.load(state.as_bytes()), "{item} loaded");
        assert!(start.elapsed().as_secs_f64() < 2.0, "{item}: {:?}", start.elapsed());
    }
}

#[test]
fn voices_stay_within_the_limit() {
    use oscairn_modular::tree::Var;
    use oscairn_modular::{engine::Engine, patch};
    let mut many = patch::create_preset(1);
    many.set("voices", Var::Int(99));
    for (preset, tree) in (0..PRESETS as i32).map(|k| (k, patch::create_preset(k))).chain([(99, many)]) {
        let limit = patch::Desc::from_tree(&tree).voices as usize;
        assert!(limit <= patch::MAX_VOICES as usize);
        let mut e = Engine::new(&tree);
        e.prepare(48000.0);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        for key in 0..128 {
            e.note_on(key, 1.0);
            e.process(&mut l, &mut r);
            assert!(e.active_voices() <= limit, "preset {preset}: {} of {limit}", e.active_voices());
            assert!(l.iter().chain(&r).all(|x| x.is_finite()));
        }
    }
}

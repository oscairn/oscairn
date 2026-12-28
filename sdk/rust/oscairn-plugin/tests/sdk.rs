// SPDX-License-Identifier: MIT
//! The crate through its exported entry, as a host loads it: blocks split at every event, parameters, state and its
//! versions, two plugins in one factory, a panic contained, and no allocation while processing.
use oscairn_plugin::clap_sys::ext::latency::{clap_plugin_latency, CLAP_EXT_LATENCY};
use oscairn_plugin::clap_sys::ext::params::{
    clap_plugin_params, CLAP_EXT_PARAMS, CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_HIDDEN, CLAP_PARAM_IS_STEPPED, CLAP_PARAM_RESCAN_INFO,
    CLAP_PARAM_RESCAN_VALUES,
};
use oscairn_plugin::clap_sys::ext::render::{clap_plugin_render, CLAP_EXT_RENDER, CLAP_RENDER_OFFLINE, CLAP_RENDER_REALTIME};
use oscairn_plugin::clap_sys::ext::tail::{clap_plugin_tail, CLAP_EXT_TAIL};
use oscairn_plugin::clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use oscairn_plugin::clap_sys::host::clap_host;
use oscairn_plugin::clap_sys::process::{CLAP_PROCESS_ERROR, CLAP_PROCESS_SLEEP};
use oscairn_plugin::sys::{oscairn_plugin_effect_contexts, OSCAIRN_EXT_EFFECT_CONTEXTS};
use oscairn_plugin::testing::{Harness, Send};
use oscairn_plugin::{AudioPort, Block, Descriptor, EffectResources, Event, Host, Note, NotePort, Param, Params, Plugin, RenderMode, Status, CLAP_VERSION};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

/// Counts the allocations this thread makes while `COUNTING` is set.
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

const LEVEL: u32 = 10;
const MODE: u32 = 20;
const PANIC: u32 = 30;

/// Writes, into channel 0, which run of samples each sample was in and, into channel 1, the Level parameter during
/// it; saves a body, refuses one that says so. Its Mode is a model: it sets Level's default (6 dB down a step).
struct Recorder {
    runs: f32,
    body: Vec<u8>,
    host: Host,
    mode: f64,
}

impl Plugin for Recorder {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.recorder", name: c"Recorder", features: &[c"instrument"], ..Descriptor::DEFAULT };
    const PARAMS: &'static [Param] = &[
        Param::new(LEVEL, "Level", -60.0, 6.0, 0.0).unit("dB"),
        Param::new(MODE, "Mode", 0.0, 2.0, 1.0).labels(&["Off", "Soft", "Hard"]),
        Param::new(PANIC, "Panic", 0.0, 1.0, 0.0).stepped().hidden(),
    ];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];
    const STATE_VERSION: u32 = 2;

    fn new(host: Host) -> Self {
        Recorder { runs: 0.0, body: b"fresh".to_vec(), host, mode: 1.0 }
    }
    fn event(&mut self, e: &Event, _: &mut Block) {
        if let Event::Param { id: MODE, value, .. } = *e {
            self.mode = value;
            self.host.request_callback();
        }
    }
    fn on_main_thread(&mut self) {
        self.host.rescan_params(oscairn_plugin::clap_sys::ext::params::CLAP_PARAM_RESCAN_INFO);
    }
    fn param_default(&self, id: u32) -> Option<f64> {
        (id == LEVEL).then_some(-6.0 * (self.mode - 1.0))
    }
    fn render(&mut self, block: &mut Block) {
        assert!(block.param(PANIC) < 0.5, "asked to panic");
        self.runs += 1.0;
        let (runs, level) = (self.runs, block.param(LEVEL) as f32);
        let Some([a, b]) = block.outputs::<2>(0) else { return };
        a.fill(runs);
        b.fill(level);
    }
    fn status(&self, _: bool) -> Status {
        Status::Sleep
    }
    fn save(&self, body: &mut Vec<u8>) {
        body.extend_from_slice(&self.body);
    }
    fn load(&mut self, version: u32, body: &[u8], _: &Params) -> Result<(), String> {
        if body == b"refuse" || version == 0 {
            return Err("refused".into());
        }
        self.body = body.to_vec();
        Ok(())
    }
    fn load_foreign(&mut self, bytes: &[u8], params: &Params) -> Result<(), String> {
        // An "old build's" state: one byte, the level.
        let [level] = bytes else { return Err("not an old state".into()) };
        params.set(LEVEL, -f64::from(*level));
        self.body = b"fresh".to_vec();
        Ok(())
    }
}

/// A second plugin in the same binary.
struct Other;
impl Plugin for Other {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.other", name: c"Other", features: &[c"audio-effect"], ..Descriptor::DEFAULT };
    const AUDIO_INPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    fn new(_: Host) -> Self {
        Other
    }
    fn render(&mut self, _: &mut Block) {}
}

/// Keeps every event it is given, with the run's offset.
struct Seen;
static SEEN: std::sync::Mutex<Vec<(u32, Event)>> = std::sync::Mutex::new(Vec::new());
impl Plugin for Seen {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.seen", name: c"Seen", ..Descriptor::DEFAULT };
    const PARAMS: &'static [Param] = &[Param::new(LEVEL, "Level", -60.0, 6.0, 0.0)];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::MONO];
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];
    fn new(_: Host) -> Self {
        Seen
    }
    fn event(&mut self, e: &Event, block: &mut Block) {
        SEEN.lock().unwrap().push((block.offset(), *e));
    }
    fn render(&mut self, _: &mut Block) {}
}

const ODD: u32 = 40;
static HOOKED_RENDERS: AtomicU32 = AtomicU32::new(0);

/// A plugin using the port hooks: activation rate, buffers, block-start events, whole-state save, custom
/// parameter text, and exact state values.
struct Hooked;
impl Plugin for Hooked {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.hooked", name: c"Hooked", ..Descriptor::DEFAULT };
    const PARAMS: &'static [Param] = &[
        Param::new(LEVEL, "Level", 0.0, 10.0, 1.0).stepped(),
        Param::new(ODD, "Odd", 0.0, 2.5, 0.0).stepped(),
    ];
    const AUDIO_INPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const EVENTS_BEFORE_RENDER: bool = true;
    fn new(_: Host) -> Self {
        Hooked
    }
    fn accepts_rate(rate: f64) -> bool {
        rate == 48000.0 || rate == 96000.0
    }
    fn buffers_ok(&self, block: &Block) -> bool {
        block.input_ports() >= 1
            && block.input_channels(0) >= 2
            && block.input_has_channel(0, 1)
            && block.output_ports() >= 1
            && block.output_has_channel(0, 0)
            && block.output_has_channel(0, 1)
    }
    fn event(&mut self, _: &Event, block: &mut Block) {
        // With EVENTS_BEFORE_RENDER every event comes before the single render, with an empty run.
        assert_eq!(block.frames(), 0);
        assert_eq!(block.offset(), 0);
    }
    fn render(&mut self, block: &mut Block) {
        HOOKED_RENDERS.fetch_add(1, Ordering::Relaxed);
        let value = block.param(LEVEL) as f32;
        let Some([l, r]) = block.outputs::<2>(0) else { return };
        l.fill(value);
        r.fill(-value);
    }
    fn save_state(&self, params: &Params, out: &mut Vec<u8>) -> bool {
        out.extend_from_slice(format!("hooked {}", params.get(LEVEL)).as_bytes());
        true
    }
    fn value_to_text(id: u32, value: f64) -> Result<String, ()> {
        if id == LEVEL && value.is_finite() { Ok(format!("v={value}")) } else { Err(()) }
    }
    fn text_to_value(id: u32, text: &str) -> Result<f64, ()> {
        if id != LEVEL {
            return Err(());
        }
        text.strip_prefix("v=").and_then(|t| t.parse().ok()).ok_or(())
    }
    fn load_foreign(&mut self, bytes: &[u8], params: &Params) -> Result<(), String> {
        if bytes == b"exact" {
            params.set_exact(LEVEL, 3.7);
            Ok(())
        } else {
            Err("not an old state".into())
        }
    }
}

const FX_MIX: u32 = 1;
const FX_HIDDEN_STATIC: u32 = 2;
const FX_HIDE_TOGGLE: u32 = 3;
const FX_OVERLONG_LABELS: u32 = 4;
const FX_BAD_PARSE: u32 = 5;

struct SharedEngine {
    id: u32,
    prepared: AtomicU32,
    dropped_mask: &'static AtomicU64,
}

impl Drop for SharedEngine {
    fn drop(&mut self) {
        self.dropped_mask.fetch_or(1u64 << (self.id % 64), Ordering::Relaxed);
    }
}

static ENGINE_NEXT_ID: AtomicU32 = AtomicU32::new(1);
static ENGINE_DROPPED_MASK: AtomicU64 = AtomicU64::new(0);
static LAST_RENDER_MODE: AtomicU32 = AtomicU32::new(99);
static REFUSE_OFFLINE: AtomicBool = AtomicBool::new(false);

struct Fx {
    host: Host,
    engine: Arc<SharedEngine>,
    latency: u32,
    tail: u32,
    hard_rt: bool,
    hide_mix: bool,
    reveal_static: bool,
    tail_active: bool,
}

impl Drop for Fx {
    fn drop(&mut self) {
        self.engine.prepared.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Plugin for Fx {
    const DESCRIPTOR: Descriptor = Descriptor { id: c"test.fx", name: c"Fx", features: &[c"audio-effect", c"stereo"], ..Descriptor::DEFAULT };
    const PARAMS: &'static [Param] = &[
        Param::new(FX_MIX, "Mix", 0.0, 1.0, 0.5),
        Param::new(FX_HIDDEN_STATIC, "Secret", 0.0, 1.0, 0.0).stepped().hidden(),
        Param::new(FX_HIDE_TOGGLE, "Toggle", 0.0, 2.0, 0.0).labels(&["Normal", "Swap", "Default"]),
        Param::new(FX_OVERLONG_LABELS, "Over", 0.0, 1.0, 0.0).labels(&["Zero", "One", "Two"]),
        Param::new(FX_BAD_PARSE, "Bad", 0.0, 1.0, 0.0),
    ];
    const AUDIO_INPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const RENDER_MODE: bool = true;
    const EFFECT_CONTEXTS: bool = true;

    fn new(host: Host) -> Self {
        let engine =
            Arc::new(SharedEngine { id: ENGINE_NEXT_ID.fetch_add(1, Ordering::Relaxed), prepared: AtomicU32::new(1), dropped_mask: &ENGINE_DROPPED_MASK });
        Fx { host, engine, latency: 0, tail: 4800, hard_rt: false, hide_mix: false, reveal_static: false, tail_active: true }
    }
    fn activate(&mut self, rate: f64, _max_frames: u32) {
        self.latency = (rate / 375.0) as u32; // 128 at 48 kHz
    }
    fn event(&mut self, e: &Event, _: &mut Block) {
        if let Event::Param { id: FX_HIDE_TOGGLE, value, .. } = *e {
            self.hide_mix = (0.5..1.5).contains(&value);
            self.reveal_static = (0.5..1.5).contains(&value);
            self.host.request_callback();
        }
    }
    fn on_main_thread(&mut self) {
        self.host.rescan_params(CLAP_PARAM_RESCAN_INFO);
    }
    fn render(&mut self, _: &mut Block) {}
    fn latency(&self) -> u32 {
        self.latency
    }
    fn tail(&self) -> u32 {
        self.tail
    }
    fn has_hard_realtime_requirement(&self) -> bool {
        self.hard_rt
    }
    fn set_render_mode(&mut self, mode: RenderMode) -> bool {
        if mode == RenderMode::Offline && REFUSE_OFFLINE.load(Ordering::Relaxed) {
            return false;
        }
        LAST_RENDER_MODE.store(
            match mode {
                RenderMode::Realtime => 0,
                RenderMode::Offline => 1,
            },
            Ordering::Relaxed,
        );
        self.tail = if mode == RenderMode::Offline { i32::MAX as u32 } else { 4800 };
        true
    }
    fn param_hidden(&self, id: u32) -> Option<bool> {
        match id {
            FX_MIX => Some(self.hide_mix),
            FX_HIDDEN_STATIC => self.reveal_static.then_some(false),
            _ => None,
        }
    }
    fn text_to_value(id: u32, text: &str) -> Result<f64, ()> {
        if id == FX_BAD_PARSE {
            return match text {
                "nan" => Ok(f64::NAN),
                "inf" => Ok(f64::INFINITY),
                "panic" => panic!("bad parse"),
                _ => Err(()),
            };
        }
        Self::PARAMS.iter().find(|p| p.id == id).and_then(|p| p.parse(text)).ok_or(())
    }
    fn create_effect_context(&self, host: Host) -> Option<Self> {
        let prev = self.engine.prepared.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 2).then_some(n + 1)).ok()?;
        let _ = prev;
        Some(Fx {
            host,
            engine: Arc::clone(&self.engine),
            latency: self.latency,
            tail: self.tail,
            hard_rt: self.hard_rt,
            hide_mix: false,
            reveal_static: false,
            tail_active: false,
        })
    }
    fn effect_resources(&self) -> Option<EffectResources> {
        Some(EffectResources {
            shared_bytes: u64::from(self.engine.id) * 1024,
            context_bytes: 256,
            capacity: 2,
            prepared: self.engine.prepared.load(Ordering::Relaxed),
            tail_active: self.tail_active,
        })
    }
}

oscairn_plugin::entry!(Recorder, Other, Seen, Hooked, Fx);

const ID: &CStr = c"test.recorder";

fn stereo(frames: usize) -> Vec<Vec<f32>> {
    vec![vec![0.0; frames]; 2]
}

#[test]
fn a_block_is_split_at_every_event() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 256).unwrap();
    let mut out = stereo(64);
    let events = [
        Send::Param { time: 0, id: LEVEL, value: -6.0 },
        Send::NoteOn { time: 10, id: 7, key: 60, velocity: 0.5 },
        Send::NoteOff { time: 10, id: 7, key: 60 },
        Send::Param { time: 40, id: LEVEL, value: -12.0 },
        Send::Param { time: 50, id: LEVEL, value: 99.0 }, // clamped to the range
    ];
    let (status, _) = h.process(&mut [], &mut out, &events);
    assert_eq!(status, CLAP_PROCESS_SLEEP);
    let run = |range: std::ops::Range<usize>| out[0][range.clone()].iter().all(|&x| x == out[0][range.start]);
    assert!(run(0..10) && run(10..40) && run(40..50) && run(50..64));
    assert_eq!([out[0][0], out[0][10], out[0][40], out[0][50]], [1.0, 2.0, 3.0, 4.0]);
    assert_eq!([out[1][0], out[1][10], out[1][40], out[1][50]], [-6.0, -6.0, -12.0, 6.0]);
}

#[test]
fn events_reach_the_plugin_decoded() {
    let mut h = Harness::new(&clap_entry, c"test.seen", 48000.0, 64).unwrap();
    let mut out = vec![vec![0.0; 32]];
    h.process(
        &mut [],
        &mut out,
        &[
            Send::Midi { time: 1, data: [0x93, 64, 127] },
            Send::Midi { time: 2, data: [0x93, 64, 0] },
            Send::Midi { time: 3, data: [0xb0, 1, 5] },
            Send::Choke { time: 4, id: 9, key: 61 },
            Send::Volume { time: 5, id: 9, key: 61, value: 0.25 },
            Send::Param { time: 8, id: LEVEL, value: -1.0 },
            Send::Param { time: 6, id: LEVEL, value: -2.0 }, // out of order: keeps its own time
            Send::Param { time: 99, id: LEVEL, value: -3.0 }, // past the block: still delivered, at its end
        ],
    );
    let midi = Note { id: -1, port: 0, channel: 3, key: 64 };
    let clap = Note { id: 9, port: 0, channel: 0, key: 61 };
    assert_eq!(
        *SEEN.lock().unwrap(),
        [
            (1, Event::NoteOn { note: midi, velocity: 1.0 }),
            (2, Event::NoteOff { note: midi, velocity: 0.0, midi: true }),
            (3, Event::Midi { port: 0, data: [0xb0, 1, 5] }),
            (4, Event::Choke(clap)),
            (5, Event::Expression { note: clap, kind: 0, value: 0.25 }),
            (8, Event::Param { id: LEVEL, value: -1.0, note: Note::ANY }),
            (6, Event::Param { id: LEVEL, value: -2.0, note: Note::ANY }),
            (32, Event::Param { id: LEVEL, value: -3.0, note: Note::ANY }),
        ]
    );
}

#[test]
fn foreign_space_events_do_not_split_the_render() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 64).unwrap();
    let mut out = stereo(32);
    h.process(&mut [], &mut out, &[Send::OtherSpaceParam { time: 10, id: LEVEL, value: -3.0 }]);
    assert!(out[0].iter().all(|&x| x == 1.0), "one run: a foreign-space event is ignored, not a boundary");
    assert!(out[1].iter().all(|&x| x == 0.0), "a foreign-space parameter value is not stored");
}

#[test]
fn several_plugins_in_one_factory() {
    // SAFETY: the entry's calls as a host makes them.
    unsafe {
        assert!(clap_entry.init.unwrap()(c"".as_ptr()));
        let f = clap_entry.get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>();
        let f = &*f;
        assert_eq!(f.get_plugin_count.unwrap()(f), 5);
        let ids: Vec<_> = (0..5).map(|i| CStr::from_ptr((*f.get_plugin_descriptor.unwrap()(f, i)).id)).collect();
        assert_eq!(ids, [c"test.recorder", c"test.other", c"test.seen", c"test.hooked", c"test.fx"]);
        assert!(f.get_plugin_descriptor.unwrap()(f, 5).is_null());
        let d = &*f.get_plugin_descriptor.unwrap()(f, 1);
        assert_eq!(CStr::from_ptr(*d.features), c"audio-effect");
        assert!((*d.features.add(1)).is_null());
        clap_entry.deinit.unwrap()();
    }
    let h = Harness::new(&clap_entry, c"test.other", 48000.0, 64).unwrap();
    // SAFETY: CLAP_EXT_PARAMS's table type.
    assert!(unsafe { h.extension::<clap_plugin_params>(CLAP_EXT_PARAMS.to_bytes_with_nul()) }.is_none(), "no params, no params extension");
    assert!(Harness::new(&clap_entry, c"test.none", 48000.0, 64).is_err());
}

#[test]
fn parameter_texts() {
    let h = Harness::new(&clap_entry, ID, 48000.0, 64).unwrap();
    // SAFETY: CLAP_EXT_PARAMS's table type.
    let params = unsafe { h.extension::<clap_plugin_params>(CLAP_EXT_PARAMS.to_bytes_with_nul()) }.unwrap();
    let p = h.plugin();
    let text = |id, value| {
        let mut out = [0 as std::ffi::c_char; 64];
        // SAFETY: the plugin's call with our buffer.
        assert!(unsafe { params.value_to_text.unwrap()(p, id, value, out.as_mut_ptr(), 64) });
        // SAFETY: NUL-terminated by the plugin.
        unsafe { CStr::from_ptr(out.as_ptr()) }.to_str().unwrap().to_owned()
    };
    let value = |id, text: &CStr| {
        let mut v = f64::NAN;
        // SAFETY: as above.
        unsafe { params.text_to_value.unwrap()(p, id, text.as_ptr(), &mut v) }.then_some(v)
    };
    assert_eq!(text(LEVEL, -6.0), "-6.00 dB");
    assert_eq!(text(MODE, 2.0), "Hard");
    assert_eq!(value(LEVEL, c"-6.00 dB"), Some(-6.0));
    assert_eq!(value(LEVEL, c"-100"), Some(-60.0));
    assert_eq!(value(MODE, c"soft"), Some(1.0));
    assert_eq!(value(MODE, c"loud"), None);
    let mut v = 0.0;
    // SAFETY: as above.
    assert!(unsafe { params.get_value.unwrap()(p, MODE, &mut v) } && v == 1.0, "defaults before any event");
    // SAFETY: as above.
    assert!(!unsafe { params.get_value.unwrap()(p, 999, &mut v) });
}

#[test]
fn state_keeps_values_and_versions() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 64).unwrap();
    let mut out = stereo(8);
    h.process(&mut [], &mut out, &[Send::Param { time: 0, id: LEVEL, value: -20.0 }, Send::Param { time: 0, id: MODE, value: 2.0 }]);
    let saved = h.save().unwrap();
    let parsed = oscairn_plugin::read_state(&saved).unwrap().unwrap();
    assert_eq!(parsed.version, 2);
    assert_eq!(parsed.values, [(LEVEL, -20.0), (MODE, 2.0), (PANIC, 0.0)]);
    assert_eq!(parsed.body, b"fresh");

    let mut fresh = Harness::new(&clap_entry, ID, 48000.0, 64).unwrap();
    fresh.main_thread();
    assert!(fresh.load(&saved));
    // A host keeping its own copy of the values (clap-wrapper's VST3 and AU) is told to read them again.
    assert_eq!(fresh.main_thread() & CLAP_PARAM_RESCAN_VALUES, CLAP_PARAM_RESCAN_VALUES, "a load asks for a value rescan");
    assert_eq!(fresh.save().unwrap(), saved, "save straight after load gives the same state");

    // An older version's state: a parameter it did not have loads at its default, an unknown id is ignored.
    let old = oscairn_plugin::write_state(1, [(LEVEL, -3.0), (77, 1.0)], b"old");
    assert!(fresh.load(&old));
    let now = oscairn_plugin::read_state(&fresh.save().unwrap()).unwrap().unwrap().values;
    assert_eq!(now, [(LEVEL, -3.0), (MODE, 1.0), (PANIC, 0.0)]);

    // A newer version's state, or one the plugin refuses, leaves the values as they were.
    assert!(!fresh.load(&oscairn_plugin::write_state(3, [(LEVEL, -9.0)], b"")));
    assert!(!fresh.load(&oscairn_plugin::write_state(2, [(LEVEL, -9.0)], b"refuse")));
    assert!(!fresh.load(b"OSCS\x01"));
    assert_eq!(fresh.main_thread() & CLAP_PARAM_RESCAN_VALUES, CLAP_PARAM_RESCAN_VALUES, "from the older state's load");
    let now = oscairn_plugin::read_state(&fresh.save().unwrap()).unwrap().unwrap().values;
    assert_eq!(now[0], (LEVEL, -3.0));
    assert!(!fresh.load(b"OSCS\x01"));
    assert_eq!(fresh.main_thread(), 0, "a refused state changes no value, so asks for no rescan");

    // A state an earlier, non-SDK build saved goes to load_foreign, from the defaults.
    assert!(fresh.load(&[12]));
    let now = oscairn_plugin::read_state(&fresh.save().unwrap()).unwrap().unwrap().values;
    assert_eq!(now, [(LEVEL, -12.0), (MODE, 1.0), (PANIC, 0.0)]);
    assert!(!fresh.load(b"not ours"));
}

#[test]
fn a_model_sets_a_default_and_asks_for_a_rescan() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 64).unwrap();
    assert_eq!(h.param_default(LEVEL), Some(0.0));
    assert_eq!(h.param_default(MODE), Some(1.0), "a parameter without a model default reports the table's");
    assert_eq!(h.main_thread(), 0);
    let mut out = stereo(64);
    h.process(&mut stereo(64), &mut out, &[Send::Param { time: 0, id: MODE, value: 2.0 }]);
    assert_eq!(h.main_thread(), oscairn_plugin::clap_sys::ext::params::CLAP_PARAM_RESCAN_INFO);
    assert_eq!(h.param_default(LEVEL), Some(-6.0));
    // Clamped to the range: Mode 0 would make it +6, the top.
    h.process(&mut stereo(64), &mut out, &[Send::Param { time: 0, id: MODE, value: 0.0 }]);
    assert_eq!(h.param_default(LEVEL), Some(6.0));
    assert_eq!(h.param_default(999), None);
}

#[test]
fn a_panic_is_contained() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 64).unwrap();
    let mut out = stereo(16);
    let (status, _) = h.process(&mut [], &mut out, &[Send::Param { time: 0, id: PANIC, value: 1.0 }]);
    assert_eq!(status, CLAP_PROCESS_ERROR);
    assert!(out.iter().flatten().all(|&x| x == 0.0));
    let mut out = vec![vec![1.0; 16]; 2];
    assert_eq!(h.process(&mut [], &mut out, &[]).0, CLAP_PROCESS_ERROR, "failed from then on");
    assert!(out.iter().flatten().all(|&x| x == 0.0), "and silent");
    assert!(h.save().is_some(), "its state can still be saved");
}

#[test]
fn processing_allocates_nothing() {
    let mut h = Harness::new(&clap_entry, ID, 48000.0, 256).unwrap();
    let mut out = stereo(256);
    let events: Vec<Send> = (0..64).map(|i| Send::Param { time: i * 4, id: LEVEL, value: -(i as f64) }).collect();
    h.process(&mut [], &mut out, &events); // a first block, as a host warms up
    COUNTING.with(|c| c.set(true));
    let (status, _) = h.process(&mut [], &mut out, &events);
    COUNTING.with(|c| c.set(false));
    assert_eq!(status, CLAP_PROCESS_SLEEP);
    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
}

#[test]
fn port_hooks_control_activation_buffers_events_and_state() {
    // accepts_rate refuses an activation rate before activate.
    assert!(Harness::new(&clap_entry, c"test.hooked", 44100.0, 64).is_err());
    let mut h = Harness::new(&clap_entry, c"test.hooked", 48000.0, 64).unwrap();
    assert!(Harness::new(&clap_entry, c"test.hooked", 96000.0, 64).is_ok());

    // EVENTS_BEFORE_RENDER delivers every event first with an empty run, then renders once for the
    // whole block with the last event's value; sample-accurate processing would render twice.
    HOOKED_RENDERS.store(0, Ordering::Relaxed);
    let mut inputs = stereo(16);
    let mut out = stereo(16);
    let (status, _) = h.process(&mut inputs, &mut out, &[
        Send::Param { time: 8, id: LEVEL, value: 5.0 },
        Send::Param { time: 12, id: LEVEL, value: 7.0 },
    ]);
    assert_eq!(status, oscairn_plugin::clap_sys::process::CLAP_PROCESS_CONTINUE);
    assert_eq!(HOOKED_RENDERS.load(Ordering::Relaxed), 1);
    assert!(out[0].iter().all(|&x| x == 7.0) && out[1].iter().all(|&x| x == -7.0));

    // Stepped values round before clamping: 3 rounds to 3, then clamps to the 2.5 maximum (clamping
    // first would round 2.5 to 3, past the range).
    let mut out = stereo(8);
    h.process(&mut stereo(8), &mut out, &[Send::Param { time: 0, id: ODD, value: 3.0 }]);
    {
        // SAFETY: clap.params is a clap_plugin_params.
        let params = unsafe { h.extension::<clap_plugin_params>(CLAP_EXT_PARAMS.to_bytes_with_nul()) }.unwrap();
        let mut value = 0.0;
        // SAFETY: the plugin's call with our out value.
        assert!(unsafe { params.get_value.unwrap()(h.plugin(), ODD, &mut value) });
        assert_eq!(value, 2.5);
    }

    // buffers_ok refuses a block whose channels are missing and leaves the outputs untouched.
    let mut out = vec![vec![-7.0f32; 16]];
    let (status, _) = h.process(&mut stereo(16), &mut out, &[]);
    assert_eq!(status, CLAP_PROCESS_ERROR);
    assert!(out[0].iter().all(|&x| x == -7.0));
    let mut out = stereo(16);
    let (status, _) = h.process(&mut [vec![0.0f32; 16]], &mut out, &[]);
    assert_eq!(status, CLAP_PROCESS_ERROR);
    assert!(out.iter().flatten().all(|&x| x == 0.0));
    let mut out = stereo(16);
    let (status, _) = h.process(&mut [], &mut out, &[]);
    assert_eq!(status, CLAP_PROCESS_ERROR);

    // save_state writes the whole state in the plugin's own format, bytes unchanged.
    assert_eq!(h.save(), Some(b"hooked 7".to_vec()));

    // value_to_text and text_to_value replace the table's text and parse; Err refuses.
    {
        // SAFETY: clap.params is a clap_plugin_params.
        let params = unsafe { h.extension::<clap_plugin_params>(CLAP_EXT_PARAMS.to_bytes_with_nul()) }.unwrap();
        let text = |id, value| {
            let mut out = [0 as std::ffi::c_char; 64];
            // SAFETY: the plugin's call with our buffer.
            unsafe { params.value_to_text.unwrap()(h.plugin(), id, value, out.as_mut_ptr(), 64) }.then(|| {
                // SAFETY: NUL-terminated by the plugin.
                unsafe { CStr::from_ptr(out.as_ptr()) }.to_str().unwrap().to_owned()
            })
        };
        let parse = |id, text: &CStr| {
            let mut v = f64::NAN;
            // SAFETY: the plugin's call with our NUL-terminated text.
            unsafe { params.text_to_value.unwrap()(h.plugin(), id, text.as_ptr(), &mut v) }.then_some(v)
        };
        assert_eq!(text(LEVEL, 2.0).as_deref(), Some("v=2"));
        assert_eq!(text(LEVEL, f64::NAN), None);
        assert_eq!(text(ODD, 1.0), None);
        assert_eq!(parse(LEVEL, c"v=4"), Some(4.0));
        assert_eq!(parse(LEVEL, c"4"), None);
        assert_eq!(parse(ODD, c"v=1"), None);
    }

    // set_exact stores a loaded state's value without rounding or clamping.
    assert!(h.load(b"exact"));
    let mut value = 0.0;
    {
        // SAFETY: clap.params is a clap_plugin_params.
        let params = unsafe { h.extension::<clap_plugin_params>(CLAP_EXT_PARAMS.to_bytes_with_nul()) }.unwrap();
        // SAFETY: the plugin's call with our out value.
        assert!(unsafe { params.get_value.unwrap()(h.plugin(), LEVEL, &mut value) });
    }
    assert_eq!(value, 3.7);
    assert_eq!(h.save(), Some(b"hooked 3.7".to_vec()));
}

#[test]
fn latency_tail_and_render_extensions() {
    let other = Harness::new(&clap_entry, c"test.other", 48000.0, 64).unwrap();
    // SAFETY: CLAP extension table types and null-pointer safety checks.
    unsafe {
        let p = other.plugin();
        assert!(p.get_extension.unwrap()(p, null()).is_null());
        assert!(p.get_extension.unwrap()(p, c"oscairn.does-not-exist".as_ptr()).is_null());
        assert_eq!(other.extension::<clap_plugin_latency>(CLAP_EXT_LATENCY.to_bytes_with_nul()).unwrap().get.unwrap()(p), 0);
        assert_eq!(other.extension::<clap_plugin_tail>(CLAP_EXT_TAIL.to_bytes_with_nul()).unwrap().get.unwrap()(p), 0);
        assert!(other.extension::<clap_plugin_render>(CLAP_EXT_RENDER.to_bytes_with_nul()).is_none());
        assert!(other.extension::<oscairn_plugin_effect_contexts>(OSCAIRN_EXT_EFFECT_CONTEXTS).is_none());
    }

    REFUSE_OFFLINE.store(false, Ordering::Relaxed);
    let fx = Harness::new(&clap_entry, c"test.fx", 48000.0, 64).unwrap();
    // SAFETY: CLAP extension table types and null-pointer safety checks.
    unsafe {
        let p = fx.plugin();
        let latency = fx.extension::<clap_plugin_latency>(CLAP_EXT_LATENCY.to_bytes_with_nul()).unwrap();
        let tail = fx.extension::<clap_plugin_tail>(CLAP_EXT_TAIL.to_bytes_with_nul()).unwrap();
        let render = fx.extension::<clap_plugin_render>(CLAP_EXT_RENDER.to_bytes_with_nul()).unwrap();

        assert_eq!(latency.get.unwrap()(p), 128);
        assert_eq!(latency.get.unwrap()(null()), 0);

        COUNTING.with(|c| c.set(true));
        let t = tail.get.unwrap()(p);
        COUNTING.with(|c| c.set(false));
        assert_eq!(t, 4800);
        assert_eq!(ALLOCATIONS.with(Cell::get), 0, "tail.get must not allocate");
        assert_eq!(tail.get.unwrap()(null()), 0);

        assert!(!render.has_hard_realtime_requirement.unwrap()(p));
        assert!(!render.has_hard_realtime_requirement.unwrap()(null()));
        assert!(render.set.unwrap()(p, CLAP_RENDER_OFFLINE));
        assert_eq!(LAST_RENDER_MODE.load(Ordering::Relaxed), 1);
        assert_eq!(tail.get.unwrap()(p), i32::MAX as u32);
        assert!(render.set.unwrap()(p, CLAP_RENDER_REALTIME));
        assert_eq!(LAST_RENDER_MODE.load(Ordering::Relaxed), 0);
        assert_eq!(tail.get.unwrap()(p), 4800);

        // Hostile / unknown modes and null plugin pointers are refused.
        assert!(!render.set.unwrap()(p, 99));
        assert!(!render.set.unwrap()(p, -1));
        assert!(!render.set.unwrap()(null(), CLAP_RENDER_REALTIME));

        REFUSE_OFFLINE.store(true, Ordering::Relaxed);
        assert!(!render.set.unwrap()(p, CLAP_RENDER_OFFLINE));
        REFUSE_OFFLINE.store(false, Ordering::Relaxed);
    }
}

#[test]
fn runtime_hidden_params_toggle_and_preserve_flags() {
    let mut h = Harness::new(&clap_entry, c"test.fx", 48000.0, 64).unwrap();
    assert_eq!(h.param_flags(FX_MIX).unwrap() & (CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_HIDDEN), CLAP_PARAM_IS_AUTOMATABLE);
    assert_eq!(h.param_flags(FX_HIDDEN_STATIC).unwrap() & (CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_HIDDEN), CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_HIDDEN);
    assert_eq!(h.param_flags(FX_HIDE_TOGGLE).unwrap() & CLAP_PARAM_IS_HIDDEN, 0);

    let mut out = stereo(16);
    h.process(&mut stereo(16), &mut out, &[Send::Param { time: 0, id: FX_HIDE_TOGGLE, value: 1.0 }]);
    assert_eq!(h.main_thread(), CLAP_PARAM_RESCAN_INFO);
    assert_eq!(h.param_flags(FX_MIX).unwrap() & (CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_HIDDEN), CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_HIDDEN);
    assert_eq!(h.param_flags(FX_HIDDEN_STATIC).unwrap() & (CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_HIDDEN), CLAP_PARAM_IS_STEPPED);

    h.process(&mut stereo(16), &mut out, &[Send::Param { time: 0, id: FX_HIDE_TOGGLE, value: 2.0 }]);
    assert_eq!(h.main_thread(), CLAP_PARAM_RESCAN_INFO);
    assert_eq!(h.param_flags(FX_MIX).unwrap() & CLAP_PARAM_IS_HIDDEN, 0);
    assert_eq!(h.param_flags(FX_HIDDEN_STATIC).unwrap() & CLAP_PARAM_IS_HIDDEN, CLAP_PARAM_IS_HIDDEN);
}

#[test]
fn text_to_value_hostile_inputs_and_stepped_edge_cases() {
    let h = Harness::new(&clap_entry, c"test.fx", 48000.0, 64).unwrap();
    // SAFETY: CLAP_EXT_PARAMS table type and explicit null/invalid-UTF-8 calls.
    let params = unsafe { h.extension::<clap_plugin_params>(CLAP_EXT_PARAMS.to_bytes_with_nul()) }.unwrap();
    let from_text = params.text_to_value.unwrap();
    let p = h.plugin();

    // SAFETY: testing hostile pointers/bytes/values against FFI guards.
    unsafe {
        let mut v = 42.0;
        assert!(!from_text(p, FX_MIX, null(), &mut v));
        assert_eq!(v, 42.0);
        assert!(!from_text(p, FX_MIX, c"0.5".as_ptr(), null_mut()));
        assert!(!from_text(p, FX_MIX, c"\xff\xfe".as_ptr(), &mut v)); // not UTF-8
        assert_eq!(v, 42.0);
        assert!(!from_text(p, 9999, c"0.5".as_ptr(), &mut v));
        assert!(!from_text(p, FX_MIX, c"".as_ptr(), &mut v));
        assert!(!from_text(p, FX_MIX, c"   ".as_ptr(), &mut v));
        assert!(!from_text(p, FX_MIX, c"NaN".as_ptr(), &mut v));
        assert!(!from_text(p, FX_MIX, c"inf".as_ptr(), &mut v));
        assert!(!from_text(p, FX_MIX, c"-inf".as_ptr(), &mut v));

        // Named/stepped trimming, case-insensitivity, numeric rounding, and overlong label clamping.
        assert!(from_text(p, FX_HIDE_TOGGLE, c"  sWaP ".as_ptr(), &mut v));
        assert_eq!(v, 1.0);
        assert!(from_text(p, FX_HIDE_TOGGLE, c"1.6".as_ptr(), &mut v));
        assert_eq!(v, 2.0);
        assert!(from_text(p, FX_OVERLONG_LABELS, c"Two".as_ptr(), &mut v));
        assert_eq!(v, 1.0, "label index past max is clamped");

        // Custom text_to_value returning non-finite or panicking is rejected cleanly.
        v = 7.0;
        assert!(!from_text(p, FX_BAD_PARSE, c"nan".as_ptr(), &mut v));
        assert!(!from_text(p, FX_BAD_PARSE, c"inf".as_ptr(), &mut v));
        assert!(!from_text(p, FX_BAD_PARSE, c"panic".as_ptr(), &mut v));
        assert_eq!(v, 7.0);

        // Null plugin pointer for get_info is rejected.
        let mut info = std::mem::zeroed();
        assert!(!params.get_info.unwrap()(null(), 0, &mut info));
    }
}

unsafe extern "C" fn dummy_get_ext(_: *const clap_host, _: *const c_char) -> *const c_void {
    null()
}
unsafe extern "C" fn dummy_req(_: *const clap_host) {}

#[test]
fn effect_contexts_share_engine_and_outlive_parent() {
    assert_eq!(std::mem::size_of::<EffectResources>(), 32);
    assert_eq!(std::mem::align_of::<EffectResources>(), 8);
    assert_eq!(std::mem::offset_of!(EffectResources, shared_bytes), 0);
    assert_eq!(std::mem::offset_of!(EffectResources, context_bytes), 8);
    assert_eq!(std::mem::offset_of!(EffectResources, capacity), 16);
    assert_eq!(std::mem::offset_of!(EffectResources, prepared), 20);
    assert_eq!(std::mem::offset_of!(EffectResources, tail_active), 24);

    let child_host = clap_host {
        clap_version: CLAP_VERSION,
        host_data: null_mut(),
        name: c"child-host".as_ptr(),
        vendor: c"".as_ptr(),
        url: c"".as_ptr(),
        version: c"0".as_ptr(),
        get_extension: Some(dummy_get_ext),
        request_restart: Some(dummy_req),
        request_process: Some(dummy_req),
        request_callback: Some(dummy_req),
    };

    let parent = Harness::new(&clap_entry, c"test.fx", 48000.0, 64).unwrap();
    // SAFETY: OSCAIRN_EXT_EFFECT_CONTEXTS table type and manual CLAP lifecycle for the child context.
    unsafe {
        let ext = parent.extension::<oscairn_plugin_effect_contexts>(OSCAIRN_EXT_EFFECT_CONTEXTS).unwrap();
        let create = ext.create.unwrap();
        let resources = ext.resources.unwrap();
        let pp = parent.plugin();

        let mut res: EffectResources = std::mem::zeroed();
        assert!(!resources(null(), &mut res));
        assert!(!resources(pp, null_mut()));
        assert!(create(null(), &child_host).is_null());
        assert!(create(pp, null()).is_null());

        assert!(resources(pp, &mut res));
        let engine_bytes = res.shared_bytes;
        assert_eq!((res.context_bytes, res.capacity, res.prepared, res.tail_active), (256, 2, 1, true));

        let child = create(pp, &child_host);
        assert!(!child.is_null());
        // Capacity is 2: a third context is refused without disturbing existing ones.
        assert!(create(pp, &child_host).is_null());

        // Normal uninitialized lifecycle: init must preserve the sibling created above, not overwrite with P::new.
        assert!((*child).init.unwrap()(child));
        assert!((*child).activate.unwrap()(child, 48000.0, 1, 64));
        assert!((*child).start_processing.unwrap()(child));

        let child_ext = (*child).get_extension.unwrap()(child, OSCAIRN_EXT_EFFECT_CONTEXTS.as_ptr().cast()).cast::<oscairn_plugin_effect_contexts>();
        let mut child_res: EffectResources = std::mem::zeroed();
        assert!((*child_ext).resources.unwrap()(child, &mut child_res));
        assert_eq!(child_res.shared_bytes, engine_bytes, "child must share parent's engine after init");
        assert_eq!((child_res.prepared, child_res.tail_active), (2, false));

        // Dropping parent keeps the shared engine alive for the child.
        let engine_bit = 1u64 << ((engine_bytes / 1024) % 64);
        drop(parent);
        assert_eq!(ENGINE_DROPPED_MASK.load(Ordering::Relaxed) & engine_bit, 0);
        assert!((*child_ext).resources.unwrap()(child, &mut child_res));
        assert_eq!((child_res.shared_bytes, child_res.prepared), (engine_bytes, 1));

        (*child).stop_processing.unwrap()(child);
        (*child).deactivate.unwrap()(child);
        (*child).destroy.unwrap()(child);
        assert_ne!(ENGINE_DROPPED_MASK.load(Ordering::Relaxed) & engine_bit, 0);
    }
}

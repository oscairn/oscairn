// SPDX-License-Identifier: MIT
//! The crate through its exported entry, as a host loads it: blocks split at every event, parameters, state and its
//! versions, two plugins in one factory, a panic contained, and no allocation while processing.
use oscairn_plugin::clap_sys::ext::params::{clap_plugin_params, CLAP_EXT_PARAMS};
use oscairn_plugin::clap_sys::factory::plugin_factory::{clap_plugin_factory, CLAP_PLUGIN_FACTORY_ID};
use oscairn_plugin::clap_sys::process::{CLAP_PROCESS_ERROR, CLAP_PROCESS_SLEEP};
use oscairn_plugin::testing::{Harness, Send};
use oscairn_plugin::{AudioPort, Block, Descriptor, Event, Host, Note, NotePort, Param, Params, Plugin, Status};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::CStr;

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

oscairn_plugin::entry!(Recorder, Other, Seen);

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
            Send::Param { time: 99, id: LEVEL, value: -3.0 }, // past the block: still delivered, at its end
        ],
    );
    let midi = Note { id: -1, port: 0, channel: 3, key: 64 };
    let clap = Note { id: 9, port: 0, channel: 0, key: 61 };
    assert_eq!(
        *SEEN.lock().unwrap(),
        [
            (1, Event::NoteOn { note: midi, velocity: 1.0 }),
            (2, Event::NoteOff { note: midi, velocity: 0.0 }),
            (3, Event::Midi { port: 0, data: [0xb0, 1, 5] }),
            (4, Event::Choke(clap)),
            (5, Event::Expression { note: clap, kind: 0, value: 0.25 }),
            (32, Event::Param { id: LEVEL, value: -3.0, note: Note::ANY }),
        ]
    );
}

#[test]
fn several_plugins_in_one_factory() {
    // SAFETY: the entry's calls as a host makes them.
    unsafe {
        assert!(clap_entry.init.unwrap()(c"".as_ptr()));
        let f = clap_entry.get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>();
        let f = &*f;
        assert_eq!(f.get_plugin_count.unwrap()(f), 3);
        let ids: Vec<_> = (0..3).map(|i| CStr::from_ptr((*f.get_plugin_descriptor.unwrap()(f, i)).id)).collect();
        assert_eq!(ids, [c"test.recorder", c"test.other", c"test.seen"]);
        assert!(f.get_plugin_descriptor.unwrap()(f, 3).is_null());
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
    assert!(fresh.load(&saved));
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
    let now = oscairn_plugin::read_state(&fresh.save().unwrap()).unwrap().unwrap().values;
    assert_eq!(now[0], (LEVEL, -3.0));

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

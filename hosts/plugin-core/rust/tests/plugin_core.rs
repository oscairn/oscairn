// SPDX-License-Identifier: AGPL-3.0-or-later
//! A test host for the DAW plugin's Rust core, tests/plugin_core.cpp's checks and more: it creates an instance, lists the
//! library, picks a Performance and plays it at the block sizes DAWs use, switches while playing, saves the state, destroys
//! the instance and restores it in a new one, and restores states naming a plugin that is not installed, a Performance that
//! does not open and bytes made to do harm, and follows a DAW's transport through a tempo change, a loop jump, a stop and
//! values no transport has. A reset cuts voices and tails, picks one on another are told once, and a scratch folder that is
//! another user's is no hindrance. Every block and reset is played under the allocation guard.
//!
//!   plugin_core basic-synth.clap delay.clap asset-synth.clap step-sequencer.clap transpose.clap [oscairn-plugin-worker]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)] // a test: a panic is its failure

use oscairn_control::files::library::LibraryQuery;
use oscairn_control::session::{ChainPlace, NoteZone, PartInput};
use oscairn_control::Session;
use oscairn_engine_core::graph::Port;
use oscairn_plugin_core::{Config, HostTransport, Instance, Load, MidiEvent, OUTPUTS};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// The allocation guard (core/clap-host/tests/AllocationGuard.h): this thread may not allocate, or free, while it is set.
struct Guard;
thread_local!(static FORBIDDEN: Cell<bool> = const { Cell::new(false) });
fn checked() {
    if FORBIDDEN.with(|f| f.replace(false)) {
        eprintln!("Heap allocation or free during rendering");
        std::process::abort();
    }
}
// SAFETY: the system's allocator, checked before each call.
unsafe impl GlobalAlloc for Guard {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        checked();
        // SAFETY: the caller's.
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        checked();
        // SAFETY: the caller's.
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static GUARD: Guard = Guard;

const RATE: f64 = 48000.0;
const MAX: usize = 512;
const NOT_INSTALLED: &str = "org.example.not-installed";

/// One block under the guard: its peak, or -1 when it did not play.
fn block(i: &Instance, frames: usize, events: &[MidiEvent]) -> f32 {
    let (mut left, mut right) = ([9f32; MAX + 1], [9f32; MAX + 1]);
    let main = [left.as_mut_ptr(), right.as_mut_ptr()];
    FORBIDDEN.set(true);
    // SAFETY: this thread alone plays; two channels longer than any block here.
    let ok = unsafe { i.process(&[main], frames as u32, events) };
    FORBIDDEN.set(false);
    let written = left[..frames].iter().chain(&right[..frames]);
    if ok { written.fold(0.0, |peak, x| peak.max(x.abs())) } else { -1.0 }
}
/// 100 ms after these events, played to the first `count` of the DAW's buses: the loudest of each.
fn buses(i: &Instance, count: usize, events: &[MidiEvent]) -> Vec<f32> {
    let mut sound = vec![[[0f32; 480]; 2]; count];
    let mut peaks = vec![0f32; count];
    for n in 0..10 {
        sound.iter_mut().flatten().for_each(|c| c.fill(9.0));
        let to: Vec<_> = sound.iter_mut().map(|bus| bus.each_mut().map(|c| c.as_mut_ptr())).collect();
        FORBIDDEN.set(true);
        // SAFETY: this thread alone plays; channels of 480 frames each.
        let ok = unsafe { i.process(&to, 480, if n == 0 { events } else { &[] }) };
        FORBIDDEN.set(false);
        assert!(ok, "a block with {count} buses plays");
        for (peak, bus) in peaks.iter_mut().zip(&sound) {
            *peak = bus.iter().flatten().fold(*peak, |peak, x| peak.max(x.abs()));
        }
    }
    peaks
}
/// A reset under the guard.
fn reset(i: &Instance) {
    FORBIDDEN.set(true);
    // SAFETY: this thread alone plays.
    unsafe { i.reset() };
    FORBIDDEN.set(false);
}
fn note(on: bool, key: u8, frame: usize) -> MidiEvent {
    MidiEvent { frame: frame as u32, size: 3, bytes: if on { [0x90, key, 100] } else { [0x80, key, 0] } }
}
/// A note over blocks of these sizes, struck at the last frame of the first and let go after: the loudest the blocks were.
fn play(i: &Instance, sizes: &[usize], key: u8) -> f32 {
    let mut peak = 0f32;
    for (n, &frames) in sizes.iter().enumerate() {
        let struck = [note(true, key, frames - 1)];
        let p = block(i, frames, if n == 0 { &struck } else { &[] });
        assert!(p >= 0.0, "every block of the sequence plays");
        peak = peak.max(p);
    }
    for n in 0..100 {
        block(i, 480, if n == 0 { &[MidiEvent { frame: 0, size: 3, bytes: [0x80, 0, 0] }, MidiEvent { frame: 0, size: 3, bytes: [0xb0, 123, 0] }] } else { &[] });
    }
    peak
}
/// Blocks played as a DAW goes on while the instance loads, and ten after: whether it became ready, and the loudest.
fn settle(i: &Instance) -> (bool, f32) {
    let (until, mut after, mut loudest) = (Instant::now() + Duration::from_secs(60), 0, 0f32);
    while after < 10 && Instant::now() < until {
        after += u32::from(i.status().load != Load::Loading);
        let p = block(i, 128, &[]);
        assert!(p >= 0.0, "audio goes on while a Performance loads");
        loudest = loudest.max(p);
        std::thread::sleep(Duration::from_millis(1));
    }
    (i.status().load == Load::Ready, loudest)
}
fn ready(i: &Instance, what: &str) {
    assert!(settle(i).0, "{what}: {}", i.status().error);
}
/// Blocks for as long as the control thread needs to play what was set, a few of its ticks.
fn ticks(i: &Instance) {
    for _ in 0..50 {
        block(i, 128, &[]);
        std::thread::sleep(Duration::from_millis(2));
    }
}
fn says_missing(i: &Instance) -> bool {
    i.status().missing.iter().any(|m| m.contains(NOT_INSTALLED))
}
/// The worker processes this test started.
fn workers() -> usize {
    let out = std::process::Command::new("pgrep").args(["-P", &std::process::id().to_string(), "oscairn-plugin"]).output().unwrap();
    out.stdout.iter().filter(|&&b| b == b'\n').count()
}

struct Library {
    synth: String,
    delay: String,
    missing: String,
    assets: String,
    sequencer: String,
    latch: String,
    two: String,
}
/// The Basic Synth alone, with the Delay after it, naming a plugin installed nowhere, as a project from another machine
/// would, the synth heard once its asset resolves, the Step Sequencer playing the synth on each bar's first step alone, and
/// the Transpose before it, which holds what it plays as a latched arpeggiator does.
fn library(home: &Path, [synth, delay, asset_synth, sequencer, transpose]: [&str; 5]) -> Library {
    let performance = |plugins: &[&str], name: &str| {
        let mut s = Session::new(RATE, MAX as u32).unwrap();
        let part = s.add_part("Synth", PartInput::default(), None).unwrap();
        for (at, path) in (0..).zip(plugins) {
            let node = s.add(&format!("plugin {at}"), path, "").unwrap();
            s.insert_into_part(part, at, node, ChainPlace::default()).unwrap();
            if *path == sequencer {
                // plugins/step-sequencer/rust/src/params.rs: track 1's steps 2 to 16 off, and track 2 muted.
                assert!((101..116).all(|step| s.set_parameter(node, step, 0.0).unwrap()));
                assert!(s.set_parameter(node, 21, 1.0).unwrap());
            }
        }
        s.commit().unwrap();
        s.save_performance_to_library(name, true).unwrap()
    };
    let all = Library {
        synth: performance(&[synth], "DAW Synth"),
        delay: performance(&[synth, delay], "DAW Synth and Delay"),
        missing: performance(&[synth], "DAW Missing"),
        assets: performance(&[asset_synth], "DAW Assets"),
        sequencer: performance(&[sequencer, synth], "DAW Sequencer"),
        latch: performance(&[transpose, synth], "DAW Latch"),
        two: two_parts(Session::new(RATE, MAX as u32).unwrap(), synth).save_performance_to_library("DAW Two Parts", true).unwrap(),
    };
    let mut s = Session::new(RATE, MAX as u32).unwrap();
    let found = s.library_query(&LibraryQuery { kind: "performance".into(), limit: u32::MAX, ..LibraryQuery::default() }).unwrap();
    let mut document = PathBuf::from(&found.items.iter().find(|i| i.item.id == all.missing).unwrap().item.path);
    if document.is_dir() {
        document.push("performance.json");
    }
    let mut text = std::fs::read_to_string(&document).unwrap();
    for (before, now) in [("\"plugin\":{\"format\":\"clap\",\"id\":\"", NOT_INSTALLED), ("\"pathHint\":\"", &home.join("gone.clap").to_string_lossy())] {
        let from = text.find(before).expect("the saved document names its plugin") + before.len();
        let to = from + text[from..].find('"').unwrap();
        text.replace_range(from..to, now);
    }
    std::fs::write(document, text).unwrap();
    all
}

/// The Basic Synth in two parts, one on each of the MIDI channels 1 and 2.
fn two_parts(mut s: Session, synth: &str) -> Session {
    for channel in 0..2 {
        let zones = vec![NoteZone { channels: 1 << channel, ..NoteZone::default() }];
        let part = s.add_part(&format!("Synth {channel}"), PartInput { zones, ..PartInput::default() }, None).unwrap();
        let node = s.add(&format!("synth {channel}"), synth, "").unwrap();
        s.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    }
    s.commit().unwrap();
    s
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [synth, delay, asset_synth, sequencer, transpose, worker @ ..] = args.as_slice() else { panic!("usage: plugin_core basic-synth.clap delay.clap asset-synth.clap step-sequencer.clap transpose.clap [oscairn-plugin-worker]") };
    let worker = worker.first().cloned().unwrap_or_default();
    let home = std::env::temp_dir().join(format!("oscairn-plugin-core-rust-test-{}", std::process::id()));
    std::fs::create_dir_all(home.join("assets")).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", &home); // the library the test builds, not the user's
    std::env::set_var("TMPDIR", &home); // and its instances' work folders, no other test's
    // The plugins bundled, copied: a Performance's plugin loads from there, the store or a build this process added (#646).
    let bundle = home.join("bundled");
    std::fs::create_dir_all(&bundle).unwrap();
    for plugin in [synth, delay, asset_synth, sequencer, transpose] {
        std::fs::copy(plugin, bundle.join(Path::new(plugin).file_name().unwrap())).unwrap();
    }
    // What the instances shared a folder under once, here someone else's: a file, which even root makes no folder in.
    std::fs::write(home.join("oscairn-plugin"), "").unwrap();
    let scratch = || std::fs::read_dir(&home).unwrap().map(|e| e.unwrap()).filter(|e| e.file_name().to_string_lossy().starts_with("oscairn-plugin-")).collect::<Vec<_>>();
    let lib = library(&home, [synth, delay, asset_synth, sequencer, transpose]);
    let new = || {
        let bundled_plugins = bundle.clone();
        let i = Instance::new(Config { sample_rate: RATE, max_frames: MAX as u32, bundled_plugins, worker: worker.clone() }).unwrap();
        i.activate(RATE).unwrap();
        i
    };

    let saved = picks(&new(), &lib, !worker.is_empty());
    states(&new(), &lib, &saved);
    hostile(&new(), &lib, &saved);
    transport(&new(), &lib);
    resets(&new(), &lib);
    queued(&new(), &lib);
    outputs(&new(), &new(), &lib);
    fewer_outputs(&home, synth);

    let i = new();
    let mine = scratch();
    assert!(mine.len() == 1 && mine[0].metadata().unwrap().permissions().mode() & 0o077 == 0, "one folder, this user's alone: {mine:?}");
    i.pick(&lib.missing);
    ready(&i, "a Performance naming a plugin that is not here opens");
    assert!(says_missing(&i), "and says the plugin is missing");
    let with_missing = i.state().unwrap();
    drop(i);
    let i = new();
    i.set_state(&with_missing).unwrap();
    ready(&i, "its state restores");
    assert!(i.status().performance.id == lib.missing && says_missing(&i), "reporting the missing plugin again");
    assert!(play(&i, &[480, 480], 60) >= 0.0, "playing on without it");
    let next = new();
    next.set_state(&i.state().unwrap()).unwrap();
    ready(&next, "saved again");
    assert!(says_missing(&next), "the stand-in keeps the missing plugin's place");
    drop((i, next));

    // The Asset Synth is heard only once its host resolved its file through the core's own asset store.
    let tones = home.join("tones");
    std::fs::create_dir_all(&tones).unwrap();
    std::fs::write(tones.join("tone.txt"), "tone").unwrap();
    std::fs::write(home.join("assets/libraries.tsv"), format!("asset-synth-test\t\t{}\tTones\n", tones.display())).unwrap();
    let i = new();
    i.pick(&lib.assets);
    ready(&i, "the Performance with an asset loads");
    assert!(i.status().missing.is_empty(), "{:?}", i.status().missing);
    let until = Instant::now() + Duration::from_secs(10);
    while block(&i, 128, &[]) < 0.01 {
        assert!(Instant::now() < until, "a plugin's sound asset resolves, so that it is heard");
        std::thread::sleep(Duration::from_millis(1));
    }

    // Let go while a load runs, and one never activated.
    i.pick(&lib.delay);
    drop(i);
    drop(Instance::new(Config::default()).unwrap());
    assert!(scratch().is_empty(), "no work folder is left: {:?}", scratch());
    std::fs::remove_dir_all(&home).unwrap();
    println!("plugin core (Rust): all checks passed");
}

/// Library, picks, blocks, parameters: the state at the end.
fn picks(i: &Instance, lib: &Library, in_workers: bool) -> Vec<u8> {
    let items = i.library().unwrap();
    for (id, name) in [(&lib.synth, "DAW Synth"), (&lib.delay, "DAW Synth and Delay"), (&lib.missing, "DAW Missing")] {
        assert!(items.iter().any(|x| x.id == *id && x.name == name), "the library lists {name} by ID and name");
    }
    assert!(i.status().load == Load::None && i.status().performance.id.is_empty(), "a new instance has picked nothing");
    assert_eq!(play(i, &[128, 128, 128], 60), 0.0, "with nothing picked it plays silence");
    assert!(block(i, 0, &[]) < 0.0 && block(i, MAX + 1, &[]) < 0.0, "a block of no frames, or past the maximum, is refused");
    // SAFETY: null channels, as a host without the bus gives.
    assert!(!unsafe { i.process(&[[std::ptr::null_mut(); 2]], 128, &[]) || i.process(&[], 128, &[]) }, "a block with no bus is refused");

    i.pick(&lib.synth);
    assert_eq!(i.status().load, Load::Loading, "a pick returns at once, loading");
    ready(i, "the picked Performance loads");
    let s = i.status();
    assert!(s.performance.id == lib.synth && s.performance.name == "DAW Synth" && s.missing.is_empty(), "its identity, nothing missing");
    let varying = [1, 7, 512, 33, 480, 64, 2, 300, 128, 511, 17, 256, 1, 90, 512];
    for sizes in [&[1; 4800][..], &[64; 75], &[128; 38], &[480; 10], &varying] {
        assert!(play(i, sizes, 60) > 0.01, "notes sound at blocks of {} and on", sizes[0]);
    }
    assert!(!in_workers || workers() > 0, "its plugin runs in a worker process");

    // Slider 1 plays part 1's level; a value out of range is clamped, one that is no number or of no parameter ignored.
    i.set_parameter(8, -5.0);
    i.set_parameter(8, f64::NAN);
    i.set_parameter(99, 1.0);
    ticks(i);
    assert_eq!((i.parameter(8), i.parameter(99)), (Some(0.0), None));
    assert!(play(i, &[128; 3], 60) < 0.001, "slider 1 down silences part 1");
    i.set_parameter(8, 1.0);
    ticks(i);
    assert!(play(i, &[128; 3], 60) > 0.01, "and up brings it back");

    // More events than a block plays, and ones no MIDI has: taken, nothing past the block, and it plays on.
    let junk: Vec<MidiEvent> = (0..2000u32).map(|n| MidiEvent { frame: n * 7919, size: n as u8, bytes: [n as u8, (n / 3) as u8, (n / 7) as u8] }).collect();
    assert!(block(i, 128, &junk) >= 0.0);
    assert!(play(i, &[480, 480], 60) > 0.01, "it plays on after them");

    // Not active: silence, in place of what the buffer held.
    i.deactivate();
    let (mut left, mut right) = ([9f32; 64], [9f32; 64]);
    // SAFETY: two channels of 64 frames.
    assert!(!unsafe { i.process(&[[left.as_mut_ptr(), right.as_mut_ptr()]], 64, &[note(true, 60, 0)]) });
    assert!(left.iter().chain(&right).all(|&x| x == 0.0), "a block while not active is silence");
    i.activate(44100.0).unwrap();
    assert!(play(i, &[480, 480], 60) > 0.01, "active again at another rate it plays");
    i.activate(RATE).unwrap();

    // A switch while a note is held: the Performance before it plays on until the new one is ready.
    block(i, 128, &[note(true, 64, 0)]);
    i.pick(&lib.delay);
    let (opened, during) = settle(i);
    assert!(opened, "the second Performance loads: {}", i.status().error);
    assert!(during > 0.01, "the held note of the first sounds on through the switch");
    assert_eq!(i.status().performance.id, lib.delay, "the second plays");
    assert!(play(i, &[480; 4], 67) > 0.01, "the second sounds");

    i.pick("no-such-performance");
    assert!(!settle(i).0 && i.status().load == Load::Failed && !i.status().error.is_empty(), "a pick of nothing in the library fails, saying why");
    assert!(i.status().performance.id == lib.delay && play(i, &[480, 480], 60) > 0.01, "and the Performance before it plays on");
    i.set_parameter(2, 0.25);
    let saved = i.state().unwrap();
    i.deactivate();
    saved
}

fn states(i: &Instance, lib: &Library, saved: &[u8]) {
    i.set_state(saved).unwrap();
    assert_eq!((i.parameter(2), i.parameter(8)), (Some(0.25), Some(1.0)), "the parameters' values come back at once");
    ready(i, "the saved state opens in a new instance");
    let s = i.status();
    assert!(s.performance.id == lib.delay && s.performance.name == "DAW Synth and Delay" && s.missing.is_empty(), "the same Performance, by identity");
    assert!(play(i, &[64, 480, 1, 128, 512, 300], 60) > 0.01, "and it plays");

    assert!(i.set_state(&[1, 2, 3]).is_err());
    assert!(i.status().load == Load::Ready && i.status().performance.id == lib.delay, "bytes that are no state change nothing");
    let mut newer = saved.to_vec();
    newer[4] = 3;
    assert!(i.set_state(&newer).unwrap_err().contains("version 3"), "a state of a later version is refused, saying so");

    // A Performance that does not open leaves the one before it playing, and the state is given back as it came.
    let (from, to) = (b"\"version\":14", b"\"version\":99");
    let at = saved.windows(from.len()).position(|w| w == from).expect("the state holds the Performance's document");
    let mut broken = saved.to_vec();
    broken[at..at + to.len()].copy_from_slice(to);
    i.set_state(&broken).unwrap();
    assert!(!settle(i).0 && i.status().error.contains("unsupported format version"), "it fails, saying why: {}", i.status().error);
    assert!(i.status().performance.id == lib.delay && play(i, &[480, 480], 60) > 0.01, "the Performance before it plays on");
    assert!(i.state().unwrap() == broken, "and the project's state is kept as it came");
    i.set_state(saved).unwrap();
    ready(i, "a state that opens replaces it");
    assert!(i.state().unwrap() != broken);
}

/// A DAW's transport, given to the instance at each block, and the samples the blocks played.
struct Daw<'a> {
    i: &'a Instance,
    now: HostTransport,
    heard: Vec<f32>,
}
impl Daw<'_> {
    /// `beats` at the tempo, in blocks of 128 frames, where the notes in them began (from here on, in frames).
    fn run(&mut self, beats: f64) -> Vec<usize> {
        let per_beat = RATE * 60.0 / self.now.tempo.unwrap();
        let from = self.heard.len();
        let (mut left, mut right) = ([0f32; 128], [0f32; 128]);
        for _ in 0..(beats * per_beat / 128.0).round() as usize {
            FORBIDDEN.set(true);
            // SAFETY: this thread alone plays; two channels of 128 frames.
            let ok = unsafe {
                self.i.set_transport(Some(self.now));
                self.i.process(&[[left.as_mut_ptr(), right.as_mut_ptr()]], 128, &[])
            };
            FORBIDDEN.set(false);
            assert!(ok);
            self.heard.extend(left);
            if self.now.playing {
                self.now.beats = self.now.beats.map(|b| b + 128.0 / per_beat);
            }
        }
        // A note begins where it gets loud after 10 ms with no more than the last one's tail.
        let quiet = |at: usize| self.heard[at.saturating_sub(480)..at].iter().all(|x| x.abs() < 0.05);
        (from..self.heard.len()).filter(|&at| self.heard[at].abs() >= 0.05 && quiet(at)).map(|at| at - from).collect()
    }
}
/// One note, `frames` in.
fn one(notes: &[usize], frames: f64, what: &str) {
    assert!(matches!(notes, [n] if (*n as f64 - frames).abs() <= 48.0), "{what}: a note at {frames} alone, not at {notes:?}");
}

/// The sequencer plays one note at each fourth beat of the DAW's, wherever the tempo, a loop and a stop put it.
fn transport(i: &Instance, lib: &Library) {
    i.pick(&lib.sequencer);
    ready(i, "the sequencer's Performance loads");
    assert!(i.status().missing.is_empty(), "{:?}", i.status().missing);
    let stopped = HostTransport { tempo: Some(120.0), beats: Some(0.0), ..HostTransport::default() };
    let mut daw = Daw { i, now: stopped, heard: vec![0.0; 480] };
    assert!(daw.run(5.0).is_empty(), "nothing while the DAW is stopped");
    daw.now.playing = true;
    one(&daw.run(2.0), 0.0, "it starts with the DAW");
    one(&daw.run(3.0), 2.0 * 24000.0, "and plays at its tempo");
    daw.now.tempo = Some(240.0);
    one(&daw.run(5.0), 3.0 * 12000.0, "the DAW's tempo doubled, from beat 5 to 8");
    daw.now.beats = Some(3.0);
    one(&daw.run(4.0), 12000.0, "a loop jump from beat 10 to 3");
    daw.now.playing = false;
    assert!(daw.run(10.0).is_empty(), "it stops with the DAW");
    daw.now.playing = true;
    one(&daw.run(2.0), 12000.0, "and goes on from beat 7 when it plays again");

    // What no transport has: nothing breaks, and the DAW's next good word is followed.
    let bad = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -1.0, 1e300, -1e300, f64::MIN_POSITIVE];
    for (n, &x) in bad.iter().enumerate() {
        for &y in &bad {
            let time_signature = Some([(0, 0), (0, 4), (4, 0), (u16::MAX, u16::MAX), (7, 3), (1, 128)][n % 6]);
            for (beats, seconds) in [(Some(y), Some(x)), (Some(y), None), (None, Some(y)), (None, None)] {
                let bar_number = if y > 0.0 { i32::MAX } else { i32::MIN };
                // SAFETY: this thread alone plays.
                unsafe { i.set_transport(Some(HostTransport { playing: n % 3 != 0, tempo: Some(x), beats, seconds, time_signature, bar_start: -y, bar_number })) };
                assert!(block(i, 128, &[]) >= 0.0 && block(i, 1, &[]) >= 0.0);
            }
        }
    }
    let mut daw = Daw { i, now: stopped, heard: vec![0.0; 480] };
    daw.run(4.0);
    daw.now.playing = true;
    one(&daw.run(2.0), 0.0, "after them it starts with the DAW");
    // No transport at all: the DAW's position is let go, and nothing plays.
    // SAFETY: this thread alone plays.
    unsafe { i.set_transport(None) };
    (0..100).for_each(|_| _ = block(i, 480, &[]));
    assert!((0..400).all(|_| block(i, 480, &[]) < 1e-4), "nothing without a transport");

    // A key held through a note effect is let go by the DAW's stop, as by the panel's. The Transpose cuts its notes itself
    // when it sees the playing flag fall, so the DAW plays and stops between two blocks: the Session's word alone ends the key.
    i.pick(&lib.latch);
    ready(i, "the Transpose's Performance loads");
    let mut daw = Daw { i, now: stopped, heard: Vec::new() };
    daw.run(1.0);
    block(i, 128, &[note(true, 60, 0)]);
    daw.run(4.0);
    assert!(daw.heard[daw.heard.len() - 4800..].iter().any(|x| x.abs() > 0.01), "the held key sounds");
    // SAFETY: this thread alone plays.
    unsafe {
        i.set_transport(Some(HostTransport { playing: true, ..stopped }));
        i.set_transport(Some(stopped));
    }
    daw.run(1.0);
    ticks(i);
    daw.run(4.0);
    assert!(daw.heard[daw.heard.len() - 4800..].iter().all(|x| x.abs() < 1e-4), "and is let go when it stops");
}

/// Voices and tails end at a reset, and what comes right after it plays, a note and the DAW's start alike.
fn resets(i: &Instance, lib: &Library) {
    i.pick(&lib.delay);
    ready(i, "the synth and the Delay load");
    let loudest = |blocks| (0..blocks).fold(0f32, |peak, _| peak.max(block(i, 480, &[])));
    block(i, 480, &[note(true, 60, 0)]);
    assert!(loudest(100) > 0.01, "a held note sounds, and fills the Delay");
    reset(i);
    assert!(loudest(200) < 1e-4, "a reset ends it, and its echoes");
    block(i, 480, &[note(false, 60, 0)]);
    reset(i);
    assert!(block(i, 480, &[note(true, 60, 0)]).max(loudest(10)) > 0.01, "a note at the first frame after a reset sounds");
    reset(i);

    i.pick(&lib.sequencer);
    ready(i, "the sequencer's Performance loads");
    let at = |beat, playing| HostTransport { playing, tempo: Some(120.0), beats: Some(beat), ..HostTransport::default() };
    let mut daw = Daw { i, now: at(0.0, false), heard: vec![0.0; 480] };
    daw.run(1.0);
    daw.now = at(1.0, true);
    daw.run(3.5); // past beat 4, whose note sounds
    reset(i);
    daw.now = at(8.0, true);
    daw.heard = vec![0.0; 480];
    one(&daw.run(2.0), 0.0, "a jump to a beat with a reset before it plays the beat");
    // SAFETY: this thread alone plays.
    unsafe { i.set_transport(None) };
}

/// Each part by its MIDI channel, at the out it is routed to and no other, which a project keeps.
fn outputs(i: &Instance, next: &Instance, lib: &Library) {
    let on = |channel: u8| MidiEvent { frame: 0, size: 3, bytes: [0x90 | channel, 60, 100] };
    // The outs one note on this channel is heard at.
    let heard = |i: &Instance, channel: u8, count: usize| {
        let peaks = buses(i, count, &[on(channel)]);
        reset(i);
        (0..count).filter(|&n| peaks[n] > 0.01).inspect(|&n| assert!(peaks.iter().enumerate().all(|(m, &p)| m == n || p == 0.0), "{peaks:?}")).collect::<Vec<_>>()
    };
    i.pick(&lib.two);
    ready(i, "the Performance of two parts loads");
    let parts = i.parts().unwrap();
    assert!(matches!(&parts[..], [a, b] if a.name == "Synth 0" && b.name == "Synth 1" && a.output == 0 && b.output == 0), "{parts:?}");
    assert_eq!((heard(i, 0, OUTPUTS), heard(i, 1, OUTPUTS), heard(i, 2, OUTPUTS)), (vec![0], vec![0], vec![]), "both at the main out, no part on channel 3");
    for out in [5, OUTPUTS - 1, 1] {
        i.set_part_output(parts[1].id, out as u32).unwrap();
        assert_eq!((heard(i, 0, OUTPUTS), heard(i, 1, OUTPUTS)), (vec![0], vec![out]), "the second part at out {out} alone, by its channel");
    }
    assert!(i.set_part_output(parts[1].id, OUTPUTS as u32).is_err() && i.set_part_output(999, 1).is_err(), "no such out, no such part");
    // A DAW that takes the main out alone, or some of the buses: what plays to another is not heard, and nothing breaks.
    assert_eq!((heard(i, 0, 1), heard(i, 1, 1), heard(i, 1, 2)), (vec![0], vec![], vec![1]));
    let (mut left, mut right) = ([9f32; 480], [9f32; 480]);
    let to = [[left.as_mut_ptr(), right.as_mut_ptr()], [std::ptr::null_mut(); 2]];
    // SAFETY: two channels of 480 frames, and a bus that is not there.
    assert!(unsafe { i.process(&to, 480, &[on(1)]) } && left.iter().chain(&right).all(|&x| x == 0.0), "a null bus");
    reset(i);

    next.set_state(&i.state().unwrap()).unwrap();
    ready(next, "the state restores");
    assert!(next.status().missing.is_empty() && next.parts().unwrap()[1].output == 1, "{:?} {:?}", next.status().missing, next.parts());
    assert_eq!((heard(next, 0, OUTPUTS), heard(next, 1, OUTPUTS)), (vec![0], vec![1]), "the project keeps the routing");
    i.pick(&lib.two);
    ready(i, "picked again");
    assert_eq!(heard(i, 1, OUTPUTS), [0], "the library's own is as it was");
}

/// A Performance saved with the DAW's outs opens where there is one: what went to another plays to the first, and is said.
fn fewer_outputs(home: &Path, synth: &str) {
    let ports = (0..OUTPUTS as u32).map(|id| Port { id, channels: 2 }).collect();
    let mut s = two_parts(Session::with_layout(RATE, MAX as u32, Vec::new(), ports).unwrap(), synth);
    let part = s.parts()[1].id;
    s.set_part_output(part, 0, Some(5)).unwrap();
    s.commit().unwrap();
    let folder = home.join("many outs");
    s.save_performance(&folder.to_string_lossy()).unwrap();
    let mut s = Session::new(RATE, MAX as u32).unwrap();
    s.load_performance(&folder.to_string_lossy(), false).unwrap();
    assert!(s.parts().iter().all(|p| p.output == 0));
    let notices = s.session_status().notices;
    assert!(notices.iter().any(|n| n.contains("Synth 1") && n.contains("no output 5")), "{notices:?}");
    let mut audio = s.take_audio().unwrap();
    let (mut left, mut right) = ([0f32; 480], [0f32; 480]);
    let struck = [oscairn_engine_core::Event::midi_at(0x91, 60, 100, 0, 0)];
    let loud = (0..20).any(|n| audio.process_with(&[], &[left.as_mut_ptr(), right.as_mut_ptr()], 480, if n == 0 { &struck } else { &[] }, &[], &[]) && left.iter().any(|x| x.abs() > 0.01));
    assert!(loud, "the part routed to out 5 is heard at the only one");
}

/// Picks one on another: loading until the last is there, which is the one told of.
fn queued(i: &Instance, lib: &Library) {
    let end = |picks: [&str; 2]| {
        picks.iter().for_each(|id| i.pick(id));
        let until = Instant::now() + Duration::from_secs(60);
        while i.status().load == Load::Loading && Instant::now() < until {
            block(i, 128, &[]);
            std::thread::sleep(Duration::from_micros(200));
        }
        let s = i.status();
        (s.load, s.performance.id, s.error.is_empty())
    };
    assert_eq!(end([&lib.synth, &lib.delay]), (Load::Ready, lib.delay.clone(), true), "ready once the last pick is");
    assert_eq!(end(["no-such-performance", &lib.synth]), (Load::Ready, lib.synth.clone(), true), "a pick that failed before it is not told");
    assert_eq!(end([&lib.delay, "no-such-performance"]), (Load::Failed, lib.delay.clone(), false), "the last one failed, and the one before it plays");
}

/// A project file can hold anything: every state cut short, and lengths, counts and paths made to do harm.
fn hostile(i: &Instance, lib: &Library, saved: &[u8]) {
    for n in (0..saved.len()).step_by(saved.len() / 300 + 1).chain(saved.len() - 9..saved.len()) {
        assert!(i.set_state(&saved[..n]).is_err(), "cut to {n} bytes");
    }
    assert!(i.set_state(&[saved, b"x"].concat()).is_err(), "and one a byte too long");
    let text = |s: &[u8]| [&(s.len() as u32).to_le_bytes()[..], s].concat();
    let state = |files: &[(&[u8], &[u8])], values: &[(u32, f32)]| {
        let mut out = [&b"OSPS\x02\0\0\0"[..], &text(b"id"), &text(b"name"), &(files.len() as u32).to_le_bytes()].concat();
        files.iter().for_each(|(path, bytes)| out.extend([text(path), text(bytes)].concat()));
        out.extend((values.len() as u32).to_le_bytes());
        values.iter().for_each(|(id, v)| out.extend([id.to_le_bytes(), v.to_bits().to_le_bytes()].concat()));
        out
    };
    for path in [&b"../escaped"[..], b"/tmp/oscairn-escaped", b"a/../../escaped", b"a//b", b".", b"", b"a/"] {
        assert!(i.set_state(&state(&[(path, b"x")], &[])).is_err(), "a file outside its folder: {}", String::from_utf8_lossy(path));
    }
    for (at, n) in [(8, u32::MAX), (8, i32::MAX as u32)] {
        let mut long = saved.to_vec();
        long[at..at + 4].copy_from_slice(&n.to_le_bytes());
        assert!(i.set_state(&long).is_err());
    }
    assert_eq!(i.status().load, Load::None, "none of them began a load");

    // Values past their range, or no numbers, and IDs of no parameter; its document is no Performance.
    i.set_state(&state(&[(b"performance.json", b"[[[["), (b"deep/er/file", b"")], &[(0, f32::NAN), (1, 7.0), (2, f32::NEG_INFINITY), (u32::MAX, 1.0)])).unwrap();
    assert_eq!((i.parameter(0), i.parameter(1), i.parameter(2)), (Some(0.5), Some(1.0), Some(0.5)));
    assert!(!settle(i).0 && i.status().load == Load::Failed, "it fails to open");
    // A name in the state's folder that is both a file and a folder cannot be written: a failure, given back as it came.
    let clash = state(&[(b"a", b"x"), (b"a/b", b"y")], &[]);
    i.set_state(&clash).unwrap();
    assert!(!settle(i).0 && i.state().unwrap() == clash);
    i.pick(&lib.synth);
    // Automation that comes while a load runs plays once it is there.
    i.set_parameter(8, 0.0);
    ready(i, "and the instance still loads");
    ticks(i);
    assert!(play(i, &[480, 480], 60) < 0.001, "slider 1 moved down during the load silences part 1");
    i.set_parameter(8, 1.0);
    ticks(i);
    assert!(play(i, &[480, 480], 60) > 0.01);
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! A test host for the DAW plugin's Rust core, tests/plugin_core.cpp's checks and more: it creates an instance, lists the
//! library, picks a Performance and plays it at the block sizes DAWs use, switches while playing, saves the state, destroys
//! the instance and restores it in a new one, and restores states naming a plugin that is not installed, a Performance that
//! does not open and bytes made to do harm, and follows a DAW's transport through a tempo change, a loop jump, a stop and
//! values no transport has. A reset cuts voices and tails, picks one on another are told once, and a scratch folder that is
//! another user's is no hindrance. Every block and reset is played under the allocation guard.
//!
//!   plugin_core basic-synth.clap delay.clap asset-synth.clap step-sequencer.clap transpose.clap edited-synth.clap voice-fixture.clap sampling-synth.clap [oscairn-plugin-worker]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)] // a test: a panic is its failure

use oscairn_control::files::library::LibraryQuery;
use oscairn_control::local_socket::LocalClient;
use oscairn_control::session::{ChainPlace, NoteZone, PartInput};
use oscairn_control::Session;
use oscairn_engine_core::graph::Port;
use oscairn_plugin_core::{Config, HostTransport, Instance, Load, Learned, MidiEvent, OUTPUTS};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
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
    let (until, mut after, mut loudest, mut missed) = (Instant::now() + Duration::from_secs(60), 0, 0f32, 0);
    while after < 10 && Instant::now() < until {
        after += u32::from(i.status().load != Load::Loading);
        let p = block(i, 128, &[]);
        // An idle plugin of an earlier Performance misses a block now and then as the load takes it back; the rest plays on.
        missed += u32::from(p < 0.0);
        assert!(missed < 10, "audio goes on while a Performance loads");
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
    #[cfg(unix)]
    {
        let out = std::process::Command::new("pgrep").args(["-P", &std::process::id().to_string(), "oscairn-plugin"]).output().unwrap();
        out.stdout.iter().filter(|&&b| b == b'\n').count()
    }
    #[cfg(windows)]
    {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq oscairn-plugin-worker.exe", "/FO", "CSV", "/NH"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains("oscairn-plugin-worker.exe")).count()
    }
}

struct Library {
    synth: String,
    delay: String,
    missing: String,
    assets: String,
    sequencer: String,
    latch: String,
    two: String,
    edited: String,
    edited_too: String,
    voices: String,
}
/// The Basic Synth alone, with the Delay after it, naming a plugin installed nowhere, as a project from another machine
/// would, the synth heard once its asset resolves, the Step Sequencer playing the synth on each bar's first step alone, and
/// the Transpose before it, which holds what it plays as a latched arpeggiator does.
fn library(home: &Path, [synth, delay, asset_synth, sequencer, transpose, edited, voices]: [&str; 7]) -> Library {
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
        edited: performance(&[edited], "DAW Edited"),
        edited_too: performance(&[edited], "DAW Edited Too"),
        voices: performance(&[voices], "DAW Voices"),
        two: two_parts(Session::new(RATE, MAX as u32).unwrap(), synth).save_performance_to_library("DAW Two Parts", true).unwrap(),
    };
    let mut s = Session::new(RATE, MAX as u32).unwrap();
    let found = s.library_query(&LibraryQuery { kind: "performance".into(), limit: u32::MAX, ..LibraryQuery::default() }).unwrap();
    let mut document = PathBuf::from(&found.items.iter().find(|i| i.item.id == all.missing).unwrap().item.path);
    if document.is_dir() {
        document.push("performance.json");
    }
    let mut text = std::fs::read_to_string(&document).unwrap();
    let gone = home.join("gone.clap").to_string_lossy().replace('\\', "/");
    for (before, now) in [("\"plugin\":{\"format\":\"clap\",\"id\":\"", NOT_INSTALLED), ("\"pathHint\":\"", gone.as_str())] {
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
    let [synth, delay, asset_synth, sequencer, transpose, edited, voices, sampling, worker @ ..] = args.as_slice() else { panic!("usage: plugin_core basic-synth.clap delay.clap asset-synth.clap step-sequencer.clap transpose.clap edited-synth.clap voice-fixture.clap sampling-synth.clap [oscairn-plugin-worker]") };
    let worker = worker.first().cloned().unwrap_or_default();
    let home = std::env::temp_dir().join(format!("opc-{}", std::process::id())); // short: a socket's whole path has 103 bytes on macOS
    std::fs::create_dir_all(home.join("assets")).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", &home); // the library the test builds, not the user's
    std::env::set_var("TMPDIR", &home); // and its instances' work folders, no other test's
    std::env::set_var("TEMP", &home);
    std::env::set_var("TMP", &home);
    // The plugins bundled, copied: a Performance's plugin loads from there, the store or a build this process added (#646).
    // Beside the data folder, as installed: nothing in there but the store is ever code.
    let bundle = home.with_extension("bundled");
    std::fs::create_dir_all(&bundle).unwrap();
    for plugin in [synth, delay, asset_synth, sequencer, transpose, edited, voices, sampling] {
        std::fs::copy(plugin, bundle.join(Path::new(plugin).file_name().unwrap())).unwrap();
    }
    // What the instances shared a folder under once, here someone else's: a file, which even root makes no folder in.
    std::fs::write(home.join("oscairn-plugin"), "").unwrap();
    let scratch = || std::fs::read_dir(&home).unwrap().map(|e| e.unwrap()).filter(|e| e.file_name().to_string_lossy().starts_with("oscairn-plugin-")).collect::<Vec<_>>();
    let lib = library(&home, [synth, delay, asset_synth, sequencer, transpose, edited, voices]);
    let samples = sampled(&home, sampling);
    let told = Arc::new(AtomicU32::new(0)); // by any instance, that its learned slots changed
    let new = || {
        let (bundled_plugins, told) = (bundle.clone(), told.clone());
        let changed: Box<dyn Fn() + Send> = Box::new(move || _ = told.fetch_add(1, Relaxed));
        let i = Instance::new(Config { sample_rate: RATE, max_frames: MAX as u32, bundled_plugins, worker: worker.clone(), changed: Some(changed), edited: None }).unwrap();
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
    let project = learned(&new(), &new(), &lib, &told);
    switches(&new(), &new(), &lib, &project, &told);
    fewer_outputs(&home, synth);
    offline(&new(), &new(), &lib);
    collected(&home, &new, &samples, &worker);
    shared(&home, &new, &samples, &worker);

    let edits = Arc::new(AtomicUsize::new(0));
    let (bundled_plugins, count) = (bundle.clone(), edits.clone());
    let edited: Box<dyn Fn() + Send> = Box::new(move || _ = count.fetch_add(1, Relaxed));
    let i = Instance::new(Config { sample_rate: RATE, max_frames: MAX as u32, bundled_plugins, worker: worker.clone(), changed: None, edited: Some(edited) }).unwrap();
    i.activate(RATE).unwrap();
    editor(&i, &lib, &saved, &project, &edits);
    drop(i);

    let i = new();
    let mine = scratch();
    assert_eq!(mine.len(), 1, "one folder: {mine:?}");
    #[cfg(unix)]
    assert!(mine[0].metadata().unwrap().permissions().mode() & 0o077 == 0, "this user's alone: {mine:?}");
    i.pick(&lib.missing);
    ready(&i, "a Performance naming a plugin that is not here opens");
    assert!(says_missing(&i), "and says the plugin is missing");
    let absent = i.status().absent;
    assert!(matches!(&absent[..], [m] if m.kind == "plugin" && m.id == NOT_INSTALLED && !m.version.is_empty() && m.reason.contains("not installed")), "by ID and version: {absent:?}");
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
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&bundle);
    println!("plugin core (Rust): all checks passed");
}

/// What an editor does through the instance's socket is the instance's: the Performance it opens, what it changes, both in
/// the state. The blocks play on, under the guard.
fn editor(i: &Instance, lib: &Library, saved: &[u8], project: &[u8], edits: &AtomicUsize) {
    let broken = saved_as_broken(saved);
    i.set_state(&broken).unwrap();
    assert!(!settle(i).0);
    let mut client = LocalClient::new();
    client.connect(i.editor_socket()).unwrap();
    let mut call = |method: &str, params: &str| {
        std::thread::scope(|s| {
            let answer = s.spawn(|| client.call(method, params, Duration::from_secs(60)));
            // A block that comes as the plugin's state is saved or loaded is missed (`controlSilences`): a few, and then it plays on.
            let (mut plays, mut missed) = (false, 0);
            while !(plays && answer.is_finished()) {
                plays = block(i, 128, &[]) >= 0.0;
                missed += u32::from(!plays);
                assert!(missed < 10, "audio goes on while {method} runs");
                std::thread::sleep(Duration::from_millis(1));
            }
            let answer = answer.join().unwrap().unwrap();
            assert!(!answer.contains("\"error\""), "{method}: {answer}");
            answer
        })
    };
    call("session.hello", "{}");
    call("graph.get", "{}");
    (0..Instance::parameters().len() as u32).for_each(|id| i.set_parameter(id, 0.6));
    ticks(i);
    i.set_parameter(8, 1.0);
    ticks(i);
    assert_eq!(edits.load(Relaxed), 0, "an editor that only looks changes nothing, nor does the DAW's automation");
    assert!(i.state().unwrap() == broken, "a state that did not open is still kept");

    call("library.load", &format!("{{\"id\":\"{}\"}}", lib.synth));
    ticks(i);
    let s = i.status();
    assert!(s.load == Load::Ready && s.performance.id == lib.synth && s.performance.name == "DAW Synth" && s.missing.is_empty(), "the Performance opened there: {s:?}");
    assert!(edits.load(Relaxed) > 0, "the DAW is told");
    assert!(play(i, &[480, 480], 60) > 0.01, "and it plays");
    let (before, state) = (edits.load(Relaxed), i.state().unwrap());
    assert!(state != broken, "the state is what was opened there, not what did not open before");

    let graph = call("graph.get", "{}");
    let part: String = graph.split("\"parts\":[{\"id\":").nth(1).expect("a part").chars().take_while(char::is_ascii_digit).collect();
    call("parts.name", &format!("{{\"part\":{part},\"name\":\"Named there\"}}"));
    call("graph.commit", "{}");
    ticks(i);
    assert!(edits.load(Relaxed) > before, "an edit is told too");
    let named = i.state().unwrap();
    assert!(named.windows(11).any(|w| w == b"Named there"), "and saved");
    let before = edits.load(Relaxed);
    call("edit.undo", "{}");
    ticks(i);
    assert!(edits.load(Relaxed) > before, "as an undo is");

    call("library.load", &format!("{{\"id\":\"{}\"}}", lib.missing));
    ticks(i);
    assert!(i.status().performance.id == lib.missing && says_missing(i), "what it lacks is reported");
    // A load of the DAW's own while the editor is there.
    i.set_state(&named).unwrap();
    ready(i, "a state restores under the editor");
    assert_eq!(i.status().performance.id, lib.synth);
    let before = edits.load(Relaxed);
    (0..Instance::parameters().len() as u32).for_each(|id| i.set_parameter(id, 0.4));
    ticks(i);
    assert_eq!(edits.load(Relaxed), before, "neither that nor automation is an edit of the editor's");

    // The learned slots go and come back with what the editor opens, tries and saves, as with the DAW's picks.
    i.set_state(project).unwrap();
    ready(i, "a project with learned slots opens under the editor");
    let slots = i.learned();
    assert!(slots.contains_key(&19), "{slots:?}");
    let level = |what: &str| {
        for (value, heard) in [(0.0, false), (1.0, true)] {
            i.set_parameter(19, value);
            ticks(i);
            assert_eq!(play(i, &[480; 4], 60) > 0.005, heard, "{what}: slot 20 at {value}");
        }
    };
    call("library.load", &format!("{{\"id\":\"{}\"}}", lib.synth));
    ticks(i);
    assert!(i.status().performance.id == lib.synth && i.learned().is_empty(), "another opened there has none");
    call("library.load", &format!("{{\"id\":\"{}\"}}", lib.edited));
    ticks(i);
    assert_eq!(i.learned(), slots, "opened again there, it has its own");
    level("opened there");
    call("audition.start", &format!("{{\"id\":\"{}\"}}", lib.synth));
    ticks(i);
    assert!(i.status().performance.id == lib.synth && i.learned().is_empty(), "one tried there has none");
    call("audition.stop", "{}");
    ticks(i);
    assert!(i.status().performance.id == lib.edited && i.learned() == slots, "and what it was tried over has its own back: {:?}", i.status());
    level("after one was tried");
    call("library.save", "{\"name\":\"Elsewhere\",\"new\":true}");
    ticks(i);
    let s = i.status();
    assert!(s.load == Load::Ready && s.performance.id != lib.edited && s.performance.name == "Elsewhere", "saved as a new one, that is what plays: {s:?}");
    assert_eq!(i.learned(), slots, "with the slots");
    level("saved as a new one");
    i.pick(&lib.edited);
    ready(i, "the one it was saved from loads");
    assert_eq!(i.learned(), slots, "which keeps its own");
}

/// A state whose Performance does not open: of a later format.
fn saved_as_broken(saved: &[u8]) -> Vec<u8> {
    let (from, to) = (b"\"version\":14", b"\"version\":99");
    let at = saved.windows(from.len()).position(|w| w == from).expect("the state holds the Performance's document");
    let mut broken = saved.to_vec();
    broken[at..at + to.len()].copy_from_slice(to);
    broken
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
    i.set_parameter(256, 1.0);
    ticks(i);
    assert_eq!((i.parameter(8), i.parameter(256)), (Some(0.0), None));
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
    newer[4] = 4;
    assert!(i.set_state(&newer).unwrap_err().contains("version 4"), "a state of a later version is refused, saying so");

    // A Performance that does not open leaves the one before it playing, and the state is given back as it came.
    let broken = saved_as_broken(saved);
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

/// A Performance saved with the DAW's outs opens where there is one (#1032): what went to an unavailable output stays
/// preserved and silent (never auto-folded to Main) with a notice, until explicitly re-routed.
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
    assert_eq!(s.parts()[0].output, 0);
    assert_eq!(s.parts()[1].output, 5, "unavailable output is preserved, never auto-folded to Main");
    let notices = s.session_status().notices;
    assert!(notices.iter().any(|n| n.contains("Synth 1") && n.contains("output 5 is unavailable")), "{notices:?}");
    let mut audio = s.take_audio().unwrap();
    let (mut left, mut right) = ([0f32; 480], [0f32; 480]);
    let struck = [oscairn_engine_core::Event::midi_at(0x91, 60, 100, 0, 0)];
    let silent_while_unavailable = (0..20).all(|n| audio.process_with(&[], &[left.as_mut_ptr(), right.as_mut_ptr()], 480, if n == 0 { &struck } else { &[] }, &[], &[]) && left.iter().all(|x| x.abs() <= 1e-6));
    assert!(silent_while_unavailable, "the part routed to unavailable out 5 stays silent on Main");
    // Explicitly re-routing to Main (output 0) brings it back.
    let part_loaded = s.parts()[1].id;
    s.set_part_output(part_loaded, 0, Some(0)).unwrap();
    s.commit().unwrap();
    let loud = (0..20).any(|n| audio.process_with(&[], &[left.as_mut_ptr(), right.as_mut_ptr()], 480, if n == 0 { &struck } else { &[] }, &[], &[]) && left.iter().any(|x| x.abs() > 0.01));
    assert!(loud, "re-routing the part to Main makes it heard on output 0");
}

/// The Edited Synth's own editor: this parameter taken hold of, moved to `share` of its range and let go.
fn hand(i: &Instance, param: u8, share: u8) {
    block(i, 128, &[MidiEvent { frame: 0, size: 3, bytes: [0x90, param, share] }]);
    ticks(i);
    reset(i);
}
fn slot(node: &str, param: u32, name: &str, automated: bool) -> Learned {
    Learned { node: node.into(), param, name: name.into(), automated }
}

/// The DAW's fixed list, a plugin's controls learned into its next slots, and played by them; a project keeps them. Its state.
fn learned(i: &Instance, next: &Instance, lib: &Library, told: &AtomicU32) -> Vec<u8> {
    let list = Instance::parameters();
    assert!(list.len() == 256 && list.iter().zip(0..).all(|(p, id)| p.id == id), "the pool, each ID its place");
    assert!(list[0].name == "Knob 1" && list[18].name == "Scene" && list[19].name == "Slot 20 (unassigned)" && (list[19].min, list[19].max) == (0.0, 1.0));
    i.pick(&lib.edited);
    ready(i, "the Edited Synth loads");
    hand(i, 1, 127);
    assert!(i.learned().is_empty() && told.load(Relaxed) == 0, "nothing is learned until asked");
    i.learn(true);
    ticks(i);
    assert!(i.learned().is_empty(), "nor before a control moves");
    hand(i, 2, 127); // Level
    assert_eq!(i.learned(), [(19, slot("plugin 0", 2, "Level", false))].into(), "the first slot after the universal controls");
    assert!(told.load(Relaxed) > 0, "the DAW is told");
    assert_eq!((i.parameter_name(19).unwrap(), i.parameter(19)), ("Slot 20: plugin 0 Level".into(), Some(1.0)));
    hand(i, 2, 127);
    hand(i, 6, 127); // Pitch LFO rate, to 40 Hz
    hand(i, 1, 64); // Brightness
    let near = |id, to: f64| (i.parameter(id).unwrap() - to).abs() < 1e-6;
    assert_eq!(i.learned().into_iter().map(|(id, l)| (id, l.param)).collect::<Vec<_>>(), [(19, 2), (20, 6), (21, 1)], "each the next slot, one once");
    assert!(near(20, 1.0) && near(21, 64.0 / 127.0), "a slot is where its control is: {:?} {:?}", i.parameter(20), i.parameter(21));
    i.learn(false);
    hand(i, 3, 100);
    assert_eq!(i.learned().len(), 3, "learning is over");
    let before = told.load(Relaxed);
    hand(i, 6, 1);
    assert!(near(20, 1.0 / 127.0) && told.load(Relaxed) > before, "a slot follows its control still, and the DAW is told");

    assert!(play(i, &[480; 4], 60) > 0.01);
    i.set_parameter(19, 0.0);
    ticks(i);
    assert!(play(i, &[480; 4], 60) < 1e-4, "the DAW's value plays the parameter");
    i.set_parameter(19, 0.5);
    ticks(i);
    assert!(play(i, &[480; 4], 60) > 0.005, "and again");
    assert_eq!(i.learned()[&19], slot("plugin 0", 2, "Level", true), "which is automated now");
    assert!(!i.learned()[&21].automated, "the others are not");
    // A slot that plays nothing takes the DAW's value and drives nothing, later either.
    i.set_parameter(200, 0.7);
    ticks(i);
    assert_eq!(i.parameter(200), Some(0.7));

    // Saved and opened again: the same slots at the same IDs, which play the same parameters.
    let project = i.state().unwrap();
    let before = told.load(Relaxed);
    next.set_state(&project).unwrap();
    assert_eq!(next.parameter(19), Some(0.5), "the values at once");
    ready(next, "the project opens");
    assert!(next.learned() == i.learned() && next.parameter(19) == Some(0.5) && told.load(Relaxed) > before, "{:?}", next.learned());
    assert!(play(next, &[480; 4], 60) > 0.005);
    next.set_parameter(19, 0.0);
    ticks(next);
    assert!(play(next, &[480; 4], 60) < 1e-4, "automation on a slot plays on after a save and a load");

    // A project file can hold anything: learned slots cut short, of no such ID, and twice.
    let name = next.status().performance.id;
    let learned = project.len() - project.windows(name.len()).rev().position(|w| w == name.as_bytes()).unwrap();
    for n in learned - 8..project.len() {
        assert!(next.set_state(&project[..n]).is_err(), "cut to {n} bytes");
    }
    for id in [0u32, 18, 20, 256, u32::MAX] {
        let mut wrong = project.clone();
        wrong[learned + 4..learned + 8].copy_from_slice(&id.to_le_bytes()); // the first slot's, 19
        assert!(next.set_state(&wrong).is_err(), "a slot of ID {id}");
    }
    assert_eq!(next.status().load, Load::Ready, "none of them began a load");
    project
}

/// Learned slots go with their Performance and come back with it; the universal ones stay; automated ones are warned of.
fn switches(i: &Instance, next: &Instance, lib: &Library, project: &[u8], told: &AtomicU32) {
    i.set_state(project).unwrap();
    ready(i, "the project opens");
    let slots = i.learned();
    let left = ["Slot 20: plugin 0 Level".to_owned()];
    assert_eq!(i.unassigned_by(&lib.synth), left, "a switch would leave the automated slot unassigned, not those only learned");
    assert!(i.unassigned_by(&lib.edited).is_empty(), "the Performance playing keeps it");
    let universal = |what: &str| {
        for (value, heard) in [(0.0, false), (1.0, true)] {
            i.set_parameter(8, value);
            i.set_parameter(19, 1.0);
            ticks(i);
            assert_eq!(play(i, &[480; 4], 60) > 0.01, heard, "{what}: slider 1 at {value}");
        }
    };
    universal("before the switch");

    let before = told.load(Relaxed);
    i.pick(&lib.synth);
    ready(i, "another Performance loads");
    assert!(i.learned().is_empty() && told.load(Relaxed) > before, "the learned slots are unassigned");
    assert_eq!(i.parameter_name(19).unwrap(), "Slot 20 (unassigned)");
    universal("in the other Performance");
    i.set_parameter(19, 0.0);
    ticks(i);
    assert!(play(i, &[480; 4], 60) > 0.01, "the lane of an unassigned slot drives nothing");
    assert!(i.unassigned_by(&lib.edited).is_empty(), "nothing learned here to lose");

    // Back: the same slots, which play again; the lane that ran on meanwhile is not the parameter's value.
    i.pick(&lib.edited);
    ready(i, "and the first again");
    assert_eq!(i.learned(), slots, "with its slots");
    assert!(play(i, &[480; 4], 60) > 0.01, "at the level the Performance has");
    assert!(i.parameter(19).is_some_and(|v| v > 0.0), "and the DAW reads that level, not its lane's 0: {:?}", i.parameter(19));
    universal("back in the first");
    i.set_parameter(19, 0.0);
    ticks(i);
    assert!(play(i, &[480; 4], 60) < 1e-4, "slot 20 plays its parameter again");

    // Learned in the other Performance: a slot the first does not have, and each keeps its own through a project.
    i.pick(&lib.two);
    ready(i, "a third loads");
    let project = i.state().unwrap();
    next.set_state(&project).unwrap();
    ready(next, "saved while the third plays");
    assert!(next.learned().is_empty());
    next.pick(&lib.edited);
    ready(next, "the first, in the project opened again");
    assert_eq!(next.learned(), slots, "the slots of a Performance not playing are saved too");
    // A pick that fails leaves the slots as they are.
    next.pick("no-such-performance");
    assert!(!settle(next).0 && next.learned() == slots);
    // One more edited Performance, whose slots do not take the first's lanes.
    next.pick(&lib.edited_too);
    ready(next, "the second Edited Synth loads");
    next.learn(true);
    hand(next, 2, 127);
    assert_eq!(next.learned(), [(22, slot("plugin 0", 2, "Level", false))].into(), "the next slot free in both");
}

/// `count` blocks after these events, their left channel. Not under the guard: offline a block waits and may allocate.
/// `paced`: at the rate a sound card asks for them.
fn rendered(i: &Instance, count: usize, events: &[MidiEvent], paced: bool) -> Vec<f32> {
    const FRAMES: usize = 128;
    let (mut left, mut right) = (vec![9f32; count * FRAMES], [9f32; FRAMES]);
    let mut next = Instant::now();
    for (n, block) in left.chunks_exact_mut(FRAMES).enumerate() {
        // SAFETY: this thread alone plays; two channels of a block's frames.
        assert!(unsafe { i.process(&[[block.as_mut_ptr(), right.as_mut_ptr()]], FRAMES as u32, if n == 0 { events } else { &[] }) }, "block {n} plays");
        if paced {
            next += Duration::from_secs_f64(FRAMES as f64 / RATE);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
    }
    left
}
/// A bounce (#301): no voice is shed, what the DAW did before a block is in it, and the plugins know.
fn offline(i: &Instance, reference: &Instance, lib: &Library) {
    let peak = |s: &[f32]| s.iter().fold(0f32, |p, x| p.max(x.abs()));
    // Sixteen voices, twice what a block has time for; in the reference they cost nothing.
    reference.pick(&lib.voices);
    ready(reference, "the voices load");
    std::env::set_var("OSCAIRN_FIXTURE_VOICE_US", "300");
    let allowance = std::env::var_os("OSCAIRN_WORKER_BUDGET_US");
    std::env::remove_var("OSCAIRN_WORKER_BUDGET_US"); // the test's, under which a worker's block is never late
    i.pick(&lib.voices);
    ready(i, "and those that cost time");
    std::env::remove_var("OSCAIRN_FIXTURE_VOICE_US");
    let chord: Vec<_> = (0..16).map(|n| note(true, 40 + 3 * n, 0)).collect();
    let take = |i: &Instance, paced| {
        reset(i);
        rendered(i, 300, &chord, paced)
    };
    let whole = take(reference, false);
    assert!(peak(&whole) > 0.1);
    assert!(take(i, true) != whole, "in real time voices are shed");
    i.set_offline(true).unwrap();
    assert!(take(i, false) == whole, "offline every voice plays, sample for sample as on a machine not loaded");
    i.set_offline(false).unwrap();
    assert!(take(i, true) != whole, "and in real time again they are shed");
    if let Some(us) = allowance {
        std::env::set_var("OSCAIRN_WORKER_BUDGET_US", us); // or the workers of every test after this one miss blocks on a busy machine
    }

    // Nothing waits for the control thread's next tick, or for a load, but the block.
    let i = reference;
    reset(i); // a chord held would ring on through the switch
    i.set_offline(true).unwrap();
    i.pick(&lib.synth);
    assert!(peak(&rendered(i, 40, &[note(true, 60, 0)], false)) > 0.01, "the Performance just picked plays from the first block");
    assert_eq!(i.status().load, Load::Ready);
    i.set_parameter(8, 0.0);
    assert!(peak(&rendered(i, 40, &[], false)[20 * 128..]) < 1e-4, "the level just set to 0 is, some blocks of ramp later");
    i.set_parameter(8, 1.0);

    // The Edited Synth plays at half the level where it is told that it renders offline: when loaded, and while it plays.
    let level = || {
        reset(i);
        peak(&rendered(i, 40, &[note(true, 60, 0)], false))
    };
    i.pick(&lib.edited);
    let loaded_offline = level();
    i.set_offline(false).unwrap();
    let real_time = level();
    i.set_offline(true).unwrap();
    let told = level();
    assert!(real_time > 0.01 && [loaded_offline, told].iter().all(|l| (l / real_time - 0.5).abs() < 0.01), "{loaded_offline} {real_time} {told}");
    i.set_offline(false).unwrap();
    // A mode asked for while a load runs comes with it.
    i.pick(&lib.edited_too);
    i.set_offline(true).unwrap();
    assert!((level() / real_time - 0.5).abs() < 0.01, "offline from the first block");
}

/// A Performance of the Sampling Synth, with its sample's library installed, as a package is.
fn sampled(home: &Path, sampling: &str) -> String {
    let samples = home.join("AssetLibraries/sampling-test/1.2");
    std::fs::create_dir_all(&samples).unwrap();
    std::fs::write(samples.join("kick.txt"), "kick").unwrap();
    std::fs::write(home.join("assets/libraries.tsv"), format!("sampling-test\t\t{}\tKicks\n", samples.display())).unwrap();
    std::env::set_var("OSCAIRN_SAMPLING_REPORT", home.join("loaded"));
    let mut s = Session::new(RATE, MAX as u32).unwrap();
    let part = s.add_part("Kick", PartInput::default(), None).unwrap();
    // From a file soon gone: the instances play the bundled build.
    let build = home.join("sampling-synth.clap");
    std::fs::copy(sampling, &build).unwrap();
    let node = s.add("Kick", &build.to_string_lossy(), "").unwrap();
    s.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    let id = s.save_performance_to_library("DAW Samples", true).unwrap();
    drop(s);
    std::fs::remove_file(build).unwrap();
    id
}
/// Each of them is heard, its plugin perhaps started again meanwhile.
fn heard(all: &[&Instance], what: &str) {
    let (on, off) = ([note(true, 60, 0)], [note(false, 60, 0)]);
    for i in all {
        let until = Instant::now() + Duration::from_secs(60);
        // No matter what a block returns: false when its plugin's worker is late, or gone.
        while (0..4).map(|n| block(i, 480, if n == 0 { &on } else { &[] })).fold(0.0, f32::max) < 0.01 {
            assert!(Instant::now() < until, "{what}: heard, {:?}", i.status());
            std::thread::sleep(Duration::from_millis(2));
        }
        block(i, 480, &off);
    }
}
/// A project opened on a machine without its plugin and sample library: both reported by ID and version, and the project
/// saved again whole. With what the first machine collected installed there, it opens and plays (#300).
fn collected(home: &Path, new: &dyn Fn() -> Instance, samples: &str, worker: &str) {
    let i = new();
    i.pick(samples);
    ready(&i, "the sampled Performance loads");
    heard(&[&i], "with its sample");
    assert!(i.status().absent.is_empty(), "{:?}", i.status());
    let project = i.state().unwrap();
    let file = home.join("collected.olib").to_string_lossy().into_owned();
    assert_eq!(i.collect(&file), Ok(Vec::new()), "nothing is left out");
    assert!(i.collect(&file).is_err(), "and a file that is there is not written over");
    drop(i);

    // Another machine: a data folder of its own, and no bundled plugins.
    let elsewhere = |name: &str| {
        std::fs::create_dir_all(home.join(name).join("assets")).unwrap();
        std::env::set_var("OSCAIRN_DATA_HOME", home.join(name));
        let i = Instance::new(Config { sample_rate: RATE, max_frames: MAX as u32, worker: worker.to_owned(), ..Config::default() }).unwrap();
        i.activate(RATE).unwrap();
        i
    };
    let lacks = |i: &Instance, project: &[u8], library: &str| {
        i.set_state(project).unwrap();
        assert!(!settle(i).0 && i.status().load == Load::Failed, "it needs its sample");
        let absent = i.status().absent;
        let said: Vec<_> = absent.iter().map(|m| (&m.kind[..], &m.id[..], &m.version[..], &m.name[..])).collect();
        assert!(matches!(said[..], [("library", "sampling-test", "1.2", name), ("plugin", "org.oscairn.test.sampling-synth", version, "Kick")] if name == library && !version.is_empty()), "{absent:?}");
        assert!(i.state().unwrap() == project, "the project is given back as it came");
        assert!(i.collect(&home.join("nothing.olib").to_string_lossy()).is_err() && !home.join("nothing.olib").exists());
    };
    let i = elsewhere("second");
    lacks(&i, &project, "Kicks");
    Session::new(RATE, MAX as u32).unwrap().install_archive(&file, false, &[], true, None).unwrap(); // as the Library app does
    i.set_state(&project).unwrap();
    ready(&i, "with what was collected the project opens");
    assert!(i.status().absent.is_empty() && i.status().missing.is_empty(), "{:?}", i.status());
    heard(&[&i], "with its sample");
    // Its sample is here in the collected library now; saved here, the project still knows the version of the one it names.
    let again = i.state().unwrap();
    drop(i);
    lacks(&elsewhere("third"), &again, "");
    std::env::set_var("OSCAIRN_DATA_HOME", home);
}
/// Two instances with the same samples hold them once (#303); a worker killed takes neither them nor the host down, and each
/// says which plugin it was.
fn shared(home: &Path, new: &dyn Fn() -> Instance, samples: &str, worker: &str) {
    std::env::set_var("OSCAIRN_PLUGIN_WRITES", home); // the fixture adds each load to the file, from its worker's sandbox
    std::fs::write(home.join("loaded"), "").unwrap(); // the loads from here on
    let (a, b) = (new(), new());
    for i in [&a, &b] {
        i.pick(samples);
        ready(i, "the sampled Performance loads");
    }
    heard(&[&a, &b], "with its sample");
    let loaded = || std::fs::read_to_string(home.join("loaded")).unwrap();
    assert_eq!(loaded().lines().count(), 1, "one load for both: {}", loaded());
    if worker.is_empty() {
        return;
    }
    let pid = loaded().trim().to_owned();
    assert!(pid != std::process::id().to_string() && workers() == 1, "in one worker for both");
    assert!(a.status().crashed.is_empty() && b.status().crashed.is_empty());
    #[cfg(unix)]
    assert!(std::process::Command::new("kill").args(["-9", &pid]).status().unwrap().success());
    #[cfg(windows)]
    assert!(std::process::Command::new("taskkill").args(["/F", "/PID", &pid]).status().unwrap().success());
    let until = Instant::now() + Duration::from_secs(30);
    while a.status().crashed.is_empty() || b.status().crashed.is_empty() {
        assert!(Instant::now() < until, "the DAW plays on, and is told");
        block(&a, 128, &[]);
        block(&b, 128, &[]);
        std::thread::sleep(Duration::from_millis(2));
    }
    for i in [&a, &b] {
        let s = i.status();
        let expected = if cfg!(windows) { "Kick: Plugin worker " } else { "Kick: Plugin worker crashed (signal 9)" };
        assert!(s.load == Load::Ready && s.crashed.len() == 1 && s.crashed[0].starts_with(expected), "{s:?}");
    }
    heard(&[&a, &b], "started again");
    // One that comes to the same worker later was not there when it failed.
    let c = new();
    c.pick(samples);
    ready(&c, "a third");
    ticks(&c);
    assert!(c.status().crashed.is_empty() && workers() == 1, "{:?}", c.status());
    // Its own plugin crashes their worker, and all are told; in a worker of its own from then on, its next crash is its alone.
    for told in [[2, 2, 1], [2, 2, 2]] {
        block(&c, 480, &[note(true, 127, 0)]);
        let until = Instant::now() + Duration::from_secs(30);
        while [&a, &b, &c].iter().map(|i| i.status().crashed.len()).ne(told) {
            assert!(Instant::now() < until, "each is told: {:?}", [&a, &b, &c].map(|i| i.status().crashed));
            for i in [&a, &b, &c] {
                block(i, 128, &[]);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        heard(&[&a, &b, &c], "after a crash");
        assert_eq!(workers(), 2);
    }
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
        let mut out = [&b"OSPS\x03\0\0\0"[..], &text(b"id"), &text(b"name"), &(files.len() as u32).to_le_bytes()].concat();
        files.iter().for_each(|(path, bytes)| out.extend([text(path), text(bytes)].concat()));
        out.extend((values.len() as u32).to_le_bytes());
        values.iter().for_each(|(id, v)| out.extend([id.to_le_bytes(), v.to_bits().to_le_bytes()].concat()));
        out.extend([0; 8]); // no learned slots, no libraries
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
    let mut endless = state(&[], &[]);
    let at = endless.len() - 4;
    endless[at..].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(i.set_state(&endless).is_err(), "more libraries than bytes");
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

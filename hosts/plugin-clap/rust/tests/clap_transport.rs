// SPDX-License-Identifier: AGPL-3.0-or-later
//! A DAW's transport given to the built Oscairn.clap as a DAW gives it (#305): the block's own and transport events inside
//! it, at blocks longer than the core's. The Performance is the Step Sequencer playing the Basic Synth on each fourth
//! beat, so where its note is heard says what beat the plugins were given at which frame. Then, on the Basic Synth into the
//! Delay, what a DAW counts on to end notes: blocks with more events than the core takes at once, and a reset (#813). Last, a part
//! routed to one of the 16 optional outs (#302), and a project whose slots were learned, as the host is told of them (#298).
//!
//!   clap_transport Oscairn.clap's-binary basic-synth.clap step-sequencer.clap delay.clap edited-synth.clap oscairn-plugin-worker
//!   clap_transport Oscairn.clap's-binary test-fixture.lv2    LV2 plugins in a Performance (#23), in a build with them
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)] // a test: a panic is its failure

use clap_sys::{entry::*, events::*, factory::plugin_factory::*, fixedpoint::*, host::clap_host, plugin::clap_plugin, process::*, version::CLAP_VERSION};
use clap_sys::audio_buffer::clap_audio_buffer;
use oscairn_control::session::{ChainPlace, PartInput};
use oscairn_control::Session;
use oscairn_engine_core::graph::Port;
use clap_sys::{ext::{params::*, render::*, state::*}, stream::clap_istream};
use oscairn_plugin_core::{Config, Instance, Load, MidiEvent};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::time::{Duration, Instant};

extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}

const FRAMES: usize = 4096;
/// The out the last Performance's part plays to.
const OUT: usize = 3;

/// A transport playing at this beat and tempo; `at`: its frame, as an event.
fn playing(at: u32, beats: f64, tempo: f64) -> clap_event_transport {
    // SAFETY: plain data, all zeros valid.
    let mut t: clap_event_transport = unsafe { std::mem::zeroed() };
    t.header = clap_event_header { size: size_of::<clap_event_transport>() as u32, time: at, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_TRANSPORT, flags: 0 };
    t.flags = CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_BEATS_TIMELINE | CLAP_TRANSPORT_IS_PLAYING;
    t.song_pos_beats = (beats * CLAP_BEATTIME_FACTOR as f64) as i64;
    t.tempo = tempo;
    t
}
fn stopped() -> clap_event_transport {
    let mut t = playing(0, 0.0, 120.0);
    t.flags &= !CLAP_TRANSPORT_IS_PLAYING;
    t
}

unsafe extern "C" fn count(list: *const clap_input_events) -> u32 {
    // SAFETY: `play`'s list.
    unsafe { &*(*list).ctx.cast::<Vec<*const clap_event_header>>() }.len() as u32
}
unsafe extern "C" fn event(list: *const clap_input_events, i: u32) -> *const clap_event_header {
    // SAFETY: as above.
    let events = unsafe { &*(*list).ctx.cast::<Vec<*const clap_event_header>>() };
    events[i as usize]
}
unsafe extern "C" fn refuse(_: *const clap_output_events, _: *const clap_event_header) -> bool {
    false
}
/// What the plugin said to its host: it asked for its main thread, and what of its parameters to read again.
static CALLED: AtomicBool = AtomicBool::new(false);
static RESCANNED: AtomicU32 = AtomicU32::new(0);
unsafe extern "C" fn callback(_: *const clap_host) {
    CALLED.store(true, SeqCst);
}
unsafe extern "C" fn rescan(_: *const clap_host, flags: u32) {
    RESCANNED.fetch_or(flags, SeqCst);
}
static HOST_PARAMS: clap_host_params = clap_host_params { rescan: Some(rescan), clear: None, request_flush: None };
unsafe extern "C" fn host_extension(_: *const clap_host, id: *const c_char) -> *const c_void {
    // SAFETY: the plugin's NUL-ended ID.
    if unsafe { CStr::from_ptr(id) } == CLAP_EXT_PARAMS { std::ptr::from_ref(&HOST_PARAMS).cast() } else { null() }
}
unsafe extern "C" fn no_request(_: *const clap_host) {}

/// A parameter's value, 0 of the first, at this frame.
fn parameter(at: u32) -> clap_event_param_value {
    clap_event_param_value {
        header: clap_event_header { size: size_of::<clap_event_param_value>() as u32, time: at, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_PARAM_VALUE, flags: 0 },
        param_id: 0,
        cookie: null_mut(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value: 0.0,
    }
}
/// A MIDI message at its frame.
fn midi(at: u32, data: [u8; 3]) -> clap_event_midi {
    let header = clap_event_header { size: size_of::<clap_event_midi>() as u32, time: at, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_MIDI, flags: 0 };
    clap_event_midi { header, port_index: 0, data }
}
fn headers<T>(events: &[T]) -> Vec<*const clap_event_header> {
    events.iter().map(|e| std::ptr::from_ref(e).cast()).collect()
}

struct Plugin(*const clap_plugin);
impl Plugin {
    /// The plugin's own calls in CLAP's order, on this one thread; `host` outlives it.
    fn new(factory: *const clap_plugin_factory, host: &clap_host) -> Plugin {
        // SAFETY: the module's factory, and the plugin it makes.
        unsafe {
            let p = (*factory).create_plugin.unwrap()(factory, host, c"org.oscairn.oscairn".as_ptr());
            assert!((*p).init.unwrap()(p) && (*p).activate.unwrap()(p, 48000.0, 1, FRAMES as u32) && (*p).start_processing.unwrap()(p));
            Plugin(p)
        }
    }
    fn destroy(self) {
        // SAFETY: as above; nothing names it after.
        unsafe {
            (*self.0).stop_processing.unwrap()(self.0);
            (*self.0).deactivate.unwrap()(self.0);
            (*self.0).destroy.unwrap()(self.0);
        }
    }
    fn reset(&self) {
        // SAFETY: between blocks, on the thread that plays them.
        unsafe { (*self.0).reset.unwrap()(self.0) };
    }
    /// A block of FRAMES: the left channel.
    fn block(&self, transport: Option<clap_event_transport>, events: Vec<clap_event_transport>) -> Vec<f32> {
        self.play(FRAMES, transport, &headers(&events))
    }
    /// A block of `frames` with these messages and no transport.
    fn midi(&self, frames: usize, events: &[clap_event_midi]) -> Vec<f32> {
        self.play(frames, None, &headers(events))
    }
    /// The loudest of a second.
    fn loudest(&self) -> f32 {
        (0..12).flat_map(|_| self.midi(FRAMES, &[])).fold(0.0, |peak, x| peak.max(x.abs()))
    }
    fn play(&self, frames: usize, transport: Option<clap_event_transport>, events: &Vec<*const clap_event_header>) -> Vec<f32> {
        let [left, _] = self.play_to(1, frames, transport, events).remove(0);
        left
    }
    /// The same, as a host that gives buffers for the first `ports` outputs: the two channels of each.
    fn play_to(&self, ports: usize, frames: usize, transport: Option<clap_event_transport>, events: &Vec<*const clap_event_header>) -> Vec<[Vec<f32>; 2]> {
        let mut sound = vec![[vec![9f32; frames], vec![9f32; frames]]; ports];
        let mut channels: Vec<_> = sound.iter_mut().map(|port| port.each_mut().map(|c| c.as_mut_ptr())).collect();
        let mut out: Vec<_> = channels.iter_mut().map(|c| clap_audio_buffer { data32: c.as_mut_ptr(), data64: null_mut(), channel_count: 2, latency: 0, constant_mask: 0 }).collect();
        let input = clap_input_events { ctx: std::ptr::from_ref(events).cast_mut().cast(), size: Some(count), get: Some(event) };
        let output = clap_output_events { ctx: null_mut(), try_push: Some(refuse) };
        let block = clap_process {
            steady_time: -1,
            frames_count: frames as u32,
            transport: transport.as_ref().map_or(null(), std::ptr::from_ref),
            audio_inputs: null(),
            audio_outputs: out.as_mut_ptr(),
            audio_inputs_count: 0,
            audio_outputs_count: ports as u32,
            in_events: &input,
            out_events: &output,
        };
        // SAFETY: an activated plugin, on the one thread that plays it; the block's all outlive the call.
        let status = unsafe { (*self.0).process.unwrap()(self.0, &block) };
        assert_eq!(status, CLAP_PROCESS_CONTINUE);
        assert!(sound.iter().flatten().flatten().all(|x| x.abs() < 8.0), "every sample is written, and sound");
        sound
    }
    /// Where the note in one block begins, played after a stop long enough for the last note to end.
    fn heard(&self, transport: clap_event_transport, events: Vec<clap_event_transport>) -> Option<usize> {
        (0..30).for_each(|_| _ = self.block(Some(stopped()), vec![]));
        let quiet = self.block(Some(stopped()), vec![]);
        assert!(quiet.iter().all(|x| x.abs() < 1e-3), "silence while stopped");
        self.block(Some(transport), events).iter().position(|x| x.abs() >= 0.05)
    }
    fn hears(&self, transport: clap_event_transport, events: Vec<clap_event_transport>, frame: usize, what: &str) {
        let at = self.heard(transport, events);
        assert!(at.is_some_and(|at| at.abs_diff(frame) <= 48), "{what}: a note at {frame}, not at {at:?}");
    }
}

fn host() -> clap_host {
    clap_host {
        clap_version: CLAP_VERSION,
        host_data: null_mut(),
        name: c"clap_transport".as_ptr(),
        vendor: c"Oscairn".as_ptr(),
        url: c"".as_ptr(),
        version: c"1".as_ptr(),
        get_extension: Some(host_extension),
        request_restart: Some(no_request),
        request_process: Some(no_request),
        request_callback: Some(callback),
    }
}

/// LV2 plugins in a Performance (#23): the test bundle's synth with LV2 state, a held note's level times its gain, into its
/// effect, which takes its input times its own. The synth's gain is its saved state's, the effect's the default, 0.5.
fn lv2(clap: &str, bundle: &str) {
    let home = std::env::temp_dir().join(format!("oscairn-clap-lv2-test-{}", std::process::id()));
    let copy = home.join("bundled/test.lv2");
    std::fs::create_dir_all(&copy).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", home.join("data")); // not around the bundle: no plugin loads from the data folder
    std::env::set_var("OSCAIRN_BUNDLED_PLUGINS", home.join("bundled"));
    for file in std::fs::read_dir(bundle).unwrap().map(Result::unwrap).filter(|f| f.file_type().unwrap().is_file()) {
        std::fs::copy(file.path(), copy.join(file.file_name())).unwrap();
    }
    let mut s = Session::new(48000.0, 512).unwrap();
    let part = s.add_part("LV2", PartInput::default(), None).unwrap();
    for (at, id) in [(0, "urn:oscairn:test:state"), (1, "urn:oscairn:test:effect")] {
        let node = s.add(id, copy.to_str().unwrap(), id).unwrap();
        s.insert_into_part(part, at, node, ChainPlace::default()).unwrap();
        if at == 0 {
            assert!(s.set_parameter(node, 0, 0.25).unwrap());
        }
    }
    s.commit().unwrap();
    std::env::set_var("OSCAIRN_CLAP_PERFORMANCE", s.save_performance_to_library("LV2", true).unwrap());
    drop(s);

    let host = host();
    let p = Plugin::new(opened(Path::new(clap)), &host);
    let until = Instant::now() + Duration::from_secs(60);
    while p.midi(FRAMES, &[midi(0, [0x90, 60, 100])]).iter().all(|&x| x == 0.0) {
        assert!(Instant::now() < until, "the Performance loads, and its LV2 plugins play");
        std::thread::sleep(Duration::from_millis(2));
    }
    p.midi(FRAMES, &[midi(0, [0x80, 60, 0])]);
    assert!(p.midi(FRAMES, &[]).iter().all(|&x| x == 0.0), "the note let go is silent");
    // Past the core's first block of 512, and over several of them.
    let heard = p.midi(FRAMES, &[midi(700, [0x90, 60, 100]), midi(3000, [0x80, 60, 0])]);
    for (at, &x) in heard.iter().enumerate() {
        assert_eq!(x, if (700..3000).contains(&at) { 0.125 } else { 0.0 }, "at frame {at}");
    }
    p.destroy();
    std::fs::remove_dir_all(&home).unwrap();
    println!("Oscairn.clap plays LV2 plugins");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [clap, bundle] = args.as_slice() {
        return lv2(clap, bundle);
    }
    let [clap, synth, sequencer, delay, edited, worker] = args.as_slice() else { panic!("usage: clap_transport Oscairn.clap's-binary basic-synth.clap step-sequencer.clap delay.clap edited-synth.clap oscairn-plugin-worker, or Oscairn.clap's-binary test-fixture.lv2") };
    let home = std::env::temp_dir().join(format!("oscairn-clap-transport-test-{}", std::process::id()));
    let bundle = home.join("bundled");
    std::fs::create_dir_all(&bundle).unwrap();
    std::env::set_var("OSCAIRN_DATA_HOME", home.join("data")); // the library the test builds, not the user's; not around the bundle, which a worker could not read
    std::env::set_var("OSCAIRN_BUNDLED_PLUGINS", &bundle);
    for (from, name) in [(synth, "synth.clap"), (sequencer, "sequencer.clap"), (delay, "delay.clap"), (edited, "edited.clap")] {
        std::fs::copy(from, bundle.join(name)).unwrap();
    }
    let mut s = Session::new(48000.0, 512).unwrap();
    let part = s.add_part("Sequence", PartInput::default(), None).unwrap();
    for (at, path) in [(0, sequencer), (1, synth)] {
        let node = s.add(&format!("plugin {at}"), path, "").unwrap();
        s.insert_into_part(part, at, node, ChainPlace::default()).unwrap();
        if at == 0 {
            // plugins/step-sequencer/rust/src/params.rs: track 1's steps 2 to 16 off, and track 2 muted.
            assert!((101..116).all(|step| s.set_parameter(node, step, 0.0).unwrap()));
            assert!(s.set_parameter(node, 21, 1.0).unwrap());
        }
    }
    s.commit().unwrap();
    std::env::set_var("OSCAIRN_CLAP_PERFORMANCE", s.save_performance_to_library("Transport", true).unwrap());
    drop(s);
    let mut s = Session::new(48000.0, 512).unwrap();
    let part = s.add_part("Synth", PartInput::default(), None).unwrap();
    for (at, path) in [(0, synth), (1, delay)] {
        let node = s.add(&format!("plugin {at}"), path, "").unwrap();
        s.insert_into_part(part, at, node, ChainPlace::default()).unwrap();
    }
    s.commit().unwrap();
    let notes_performance = s.save_performance_to_library("Notes", true).unwrap();
    drop(s);
    let ports = (0..17).map(|id| Port { id, channels: 2 }).collect();
    let mut s = Session::with_layout(48000.0, 512, Vec::new(), ports).unwrap();
    let part = s.add_part("Synth", PartInput::default(), Some(OUT as u32)).unwrap();
    let node = s.add("synth", synth, "").unwrap();
    s.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    let routed_performance = s.save_performance_to_library("Routed", true).unwrap();
    drop(s);

    let project = learned_project(edited, &bundle);

    let (host, factory) = (host(), opened(Path::new(clap)));
    let p = Plugin::new(factory, &host);
    let until = Instant::now() + Duration::from_secs(60);
    while p.block(Some(playing(0, 0.0, 120.0)), vec![]).iter().all(|x| x.abs() < 0.05) {
        assert!(Instant::now() < until, "the Performance loads, and plays with the DAW");
        p.block(Some(stopped()), vec![]);
        std::thread::sleep(Duration::from_millis(2));
    }

    // 24000 frames a beat at 120.
    p.hears(playing(0, 4.0, 120.0), vec![], 0, "the DAW plays from beat 4");
    p.hears(playing(0, 3.9, 120.0), vec![], 2400, "beat 4 comes inside a long block");
    p.hears(playing(0, 3.9, 240.0), vec![], 1200, "and sooner at twice the tempo");
    p.hears(stopped(), vec![playing(1000, 4.0, 120.0)], 1000, "a start inside the block");
    p.hears(playing(0, 5.0, 120.0), vec![playing(3000, 4.0, 120.0)], 3000, "a loop jump inside the block");
    p.hears(playing(0, 3.9, 120.0), vec![playing(1200, 3.95, 60.0)], 3600, "a tempo change inside the block");
    let mut stop = stopped();
    stop.header.time = 1000;
    assert_eq!(p.heard(playing(0, 3.9, 120.0), vec![stop]), None, "a stop before the beat");

    // Seconds alone; and values whose flags say they are not there are not read.
    let mut t = playing(0, 0.0, 120.0);
    t.flags = CLAP_TRANSPORT_HAS_TEMPO | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE | CLAP_TRANSPORT_IS_PLAYING;
    (t.song_pos_beats, t.song_pos_seconds) = (i64::MAX, (1.95 * CLAP_SECTIME_FACTOR as f64) as i64);
    p.hears(t, vec![], 2400, "1.95 seconds at 120 is beat 3.9");
    let mut t = playing(0, 3.9, 9.0);
    t.flags &= !CLAP_TRANSPORT_HAS_TEMPO;
    p.hears(t, vec![], 2400, "no tempo said: the last one, 120");

    // Nonsense: more events than are kept, out of order, past the block, too short, and values no transport has.
    let mut many: Vec<_> = (0..200u32).map(|n| playing((n * 7919) % 5000, f64::from(n), if n % 2 == 0 { f64::NAN } else { -1.0 })).collect();
    for (n, t) in many.iter_mut().enumerate() {
        match n % 5 {
            0 => (t.song_pos_beats, t.bar_start, t.bar_number) = (i64::MAX, i64::MIN, i32::MAX),
            1 => (t.song_pos_beats, t.bar_start, t.bar_number) = (i64::MIN, i64::MAX, i32::MIN),
            2 => (t.flags, t.tempo) = (u32::MAX, f64::INFINITY),
            3 => t.header.size = 16,
            _ => t.header.time = u32::MAX,
        }
    }
    p.block(Some(many[2]), many.clone());
    p.block(None, many);
    p.hears(playing(0, 3.9, 120.0), vec![], 2400, "after them the DAW is followed again");
    // The last of too many is the one kept.
    let mut many: Vec<_> = (0..100).map(|n| playing(n, 5.0, 120.0)).collect();
    many.push(playing(2000, 4.0, 120.0));
    p.hears(playing(0, 5.0, 120.0), many, 2000, "the last of a hundred moves");
    // No transport: nothing plays, wherever the DAW was.
    p.heard(playing(0, 5.0, 120.0), vec![]);
    assert!((0..40).all(|_| p.block(None, vec![]).iter().all(|x| x.abs() < 0.05)), "a DAW with no transport starts nothing");

    p.destroy();

    std::env::set_var("OSCAIRN_CLAP_PERFORMANCE", &notes_performance);
    let p = Plugin::new(factory, &host);
    notes(&p);
    p.destroy();

    std::env::set_var("OSCAIRN_CLAP_PERFORMANCE", routed_performance);
    let p = Plugin::new(factory, &host);
    outputs(&p);
    p.destroy();

    std::env::remove_var("OSCAIRN_CLAP_PERFORMANCE");
    let p = Plugin::new(factory, &host);
    slots(&p, project);
    p.destroy();

    // As it ships, with the worker beside its binary (#303): its plugins run there.
    let children = || std::process::Command::new("pgrep").args(["-P", &std::process::id().to_string(), "oscairn-plugin"]).output().unwrap().stdout;
    assert!(children().is_empty(), "with none beside it they run in the DAW");
    let shipped = home.join("shipped");
    std::fs::create_dir(&shipped).unwrap();
    std::fs::copy(clap, shipped.join("Oscairn.clap")).unwrap();
    std::fs::copy(worker, shipped.join("oscairn-plugin-worker")).unwrap();
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000"); // blocks as fast as they come, on a busy machine
    std::env::set_var("OSCAIRN_CLAP_PERFORMANCE", &notes_performance);
    let p = Plugin::new(opened(&shipped.join("Oscairn.clap")), &host);
    let until = Instant::now() + Duration::from_secs(60);
    while p.midi(FRAMES, &[midi(0, [0x90, 60, 100])]).iter().all(|x| x.abs() < 0.01) {
        assert!(Instant::now() < until, "the Performance loads, and plays");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!children().is_empty(), "in a worker process");
    p.destroy();
    std::fs::remove_dir_all(&home).unwrap();
    println!("Oscairn.clap follows the DAW's transport, ends its notes, resets, plays its outs and names its slots");
}

/// The plugin's factory, from the binary a host loads.
fn opened(clap: &Path) -> *const clap_plugin_factory {
    let path = CString::new(clap.to_str().unwrap()).unwrap();
    // SAFETY: the plugin's own entry and factory.
    unsafe {
        let library = dlopen(path.as_ptr(), 2); // RTLD_NOW
        assert!(!library.is_null(), "{} loads", clap.display());
        let entry = dlsym(library, c"clap_entry".as_ptr()).cast::<clap_plugin_entry>().as_ref().unwrap();
        assert!(entry.init.unwrap()(path.as_ptr()));
        entry.get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr()).cast::<clap_plugin_factory>()
    }
}

/// A project of the Edited Synth whose Level was learned, as the plugin's core saves it (no editor of the shell's turns
/// learning on before #304).
fn learned_project(edited: &str, bundle: &Path) -> Vec<u8> {
    let mut s = Session::new(48000.0, 512).unwrap();
    let part = s.add_part("Synth", PartInput::default(), None).unwrap();
    let node = s.add("Lead", edited, "").unwrap();
    s.insert_into_part(part, 0, node, ChainPlace::default()).unwrap();
    s.commit().unwrap();
    let performance = s.save_performance_to_library("Edited", true).unwrap();
    drop(s);
    let i = Instance::new(Config { bundled_plugins: bundle.into(), ..Config::default() }).unwrap();
    i.activate(48000.0).unwrap();
    i.pick(&performance);
    i.learn(true);
    let until = Instant::now() + Duration::from_secs(60);
    let (mut left, mut right) = ([0f32; 128], [0f32; 128]);
    while i.learned().is_empty() {
        assert!(Instant::now() < until && i.status().load != Load::Failed, "Level is learned");
        // SAFETY: this thread alone plays; two channels of 128 frames.
        unsafe { i.process(&[[left.as_mut_ptr(), right.as_mut_ptr()]], 128, &[MidiEvent { frame: 0, size: 3, bytes: [0x90, 2, 127] }]) };
        std::thread::sleep(Duration::from_millis(2));
    }
    i.state().unwrap()
}

/// A project with a learned slot: the host is asked to read the parameters again, finds the slot named, and plays it.
fn slots(p: &Plugin, project: Vec<u8>) {
    // SAFETY: the plugin's own extensions, on this thread.
    let (params, state) = unsafe {
        let extension = |id: &CStr| (*p.0).get_extension.unwrap()(p.0, id.as_ptr());
        (&*extension(CLAP_EXT_PARAMS).cast::<clap_plugin_params>(), &*extension(CLAP_EXT_STATE).cast::<clap_plugin_state>())
    };
    let info = |index| {
        // SAFETY: plain data, all zeros valid, which the plugin fills.
        unsafe {
            let mut info: clap_param_info = std::mem::zeroed();
            assert!(params.get_info.unwrap()(p.0, index, &mut info) && info.id == index);
            CStr::from_ptr(info.name.as_ptr()).to_str().unwrap().to_owned()
        }
    };
    assert_eq!(info(19), "Slot 20 (unassigned)");
    unsafe extern "C" fn read(s: *const clap_istream, to: *mut c_void, size: u64) -> i64 {
        // SAFETY: `slots`'s stream, and the plugin's buffer of `size` bytes.
        unsafe {
            let left = &mut *(*s).ctx.cast::<&[u8]>();
            let (now, rest) = left.split_at(left.len().min(size as usize));
            to.cast::<u8>().copy_from_nonoverlapping(now.as_ptr(), now.len());
            *left = rest;
            now.len() as i64
        }
    }
    let mut left = project.as_slice();
    let stream = clap_istream { ctx: std::ptr::from_mut(&mut left).cast(), read: Some(read) };
    CALLED.store(false, SeqCst);
    // SAFETY: as above.
    assert!(unsafe { state.load.unwrap()(p.0, &stream) });
    let until = Instant::now() + Duration::from_secs(60);
    while !CALLED.load(SeqCst) {
        assert!(Instant::now() < until, "the plugin asks for the main thread once the slots are there");
        p.midi(FRAMES, &[]);
    }
    RESCANNED.store(0, SeqCst);
    // SAFETY: as above; the main thread it asked for.
    unsafe { (*p.0).on_main_thread.unwrap()(p.0) };
    assert_eq!(RESCANNED.load(SeqCst), CLAP_PARAM_RESCAN_INFO | CLAP_PARAM_RESCAN_TEXT | CLAP_PARAM_RESCAN_VALUES);
    assert_eq!((info(18).as_str(), info(19).as_str(), info(20).as_str()), ("Scene", "Slot 20: Lead Level", "Slot 21 (unassigned)"));

    let level = |value| {
        let e = clap_event_param_value { param_id: 19, value, ..parameter(0) };
        p.play(FRAMES, None, &vec![std::ptr::from_ref(&e).cast()]);
        std::thread::sleep(Duration::from_millis(100)); // a tick of the core's control thread
        p.reset();
        p.midi(FRAMES, &[midi(0, [0x90, 60, 100])]).iter().fold(0f32, |peak, x| peak.max(x.abs()))
    };
    assert!(level(1.0) > 0.01 && level(0.0) < 1e-4 && level(1.0) > 0.01, "the host's automation of the slot plays the Level");

    // A bounce (#301): the Edited Synth, told that it renders offline, plays at half the level.
    // SAFETY: the plugin's own extension, on this thread.
    let render = unsafe { &*(*p.0).get_extension.unwrap()(p.0, CLAP_EXT_RENDER.as_ptr()).cast::<clap_plugin_render>() };
    let set = |mode| {
        // SAFETY: as above, between blocks.
        assert!(unsafe { !render.has_hard_realtime_requirement.unwrap()(p.0) && render.set.unwrap()(p.0, mode) });
        level(1.0)
    };
    let (real_time, bounced, after) = (level(1.0), set(CLAP_RENDER_OFFLINE), set(CLAP_RENDER_REALTIME));
    assert!((bounced / real_time - 0.5).abs() < 0.01 && (after / real_time - 1.0).abs() < 0.01, "{real_time} {bounced} {after}");
}

/// A part routed to an optional out is heard there alone, through a block of several slices, and by no host that has no such port.
fn outputs(p: &Plugin) {
    let struck = [midi(0, [0x90, 60, 100])];
    let until = Instant::now() + Duration::from_secs(60);
    let sound = loop {
        let sound = p.play_to(17, FRAMES, None, &headers(&struck));
        if sound.iter().flatten().flatten().any(|&x| x != 0.0) {
            break sound;
        }
        assert!(Instant::now() < until, "the Performance loads, and plays");
        std::thread::sleep(Duration::from_millis(2));
    };
    for (port, channels) in sound.iter().enumerate() {
        let quarters = channels.iter().all(|c| c.chunks(FRAMES / 4).all(|q| q.iter().any(|x| x.abs() > 0.01)));
        let silent = channels.iter().flatten().all(|&x| x == 0.0);
        assert!(if port == OUT { quarters } else { silent }, "out {port}: heard at out {OUT} alone, all through the block");
    }
    assert!(p.midi(FRAMES, &struck).iter().all(|&x| x == 0.0), "a host with the main output alone hears nothing of it");
}

/// Notes end whatever else their block brings, and at a reset.
fn notes(p: &Plugin) {
    const ON: [u8; 3] = [0x90, 60, 100];
    const OFF: [u8; 3] = [0x80, 60, 0];
    let until = Instant::now() + Duration::from_secs(60);
    while p.midi(FRAMES, &[midi(0, ON)]).iter().all(|x| x.abs() < 0.01) {
        assert!(Instant::now() < until, "the Performance loads, and plays");
        std::thread::sleep(Duration::from_millis(2));
    }
    let silent = |what: &str| {
        (0..60).for_each(|_| _ = p.midi(FRAMES, &[])); // the release and the echoes
        assert!(p.loudest() < 1e-4, "{what}: the note hangs");
    };
    p.midi(FRAMES, &[midi(0, OFF)]);
    silent("a note let go");

    // More than a core block takes (256), then the note let go: at one frame, at the block's last one, in a block of one
    // frame and in one of none. The mod wheel at rest, so that nothing else changes.
    for (frames, at) in [(FRAMES, 10), (FRAMES, FRAMES as u32 - 1), (64, 63), (1, 0), (0, 0)] {
        for many in [255, 256, 257, 511, 512, 513, 2000] {
            p.midi(FRAMES, &[midi(0, ON)]);
            assert!(p.loudest() > 0.01, "the note sounds");
            let mut events = vec![midi(at, [0xb0, 1, 0]); many];
            events.push(midi(at, OFF));
            p.midi(frames, &events);
            silent(&format!("let go after {many} events at frame {at} of {frames}"));
        }
    }

    // Spread through the block, every event keeps its frame: the note after them begins where it should.
    // From a reset on, so that the first sound is the note's.
    p.reset();
    let mut events: Vec<_> = (0..1000).map(|n| midi(n * 2, [0xb0, 1, 0])).collect();
    events.push(midi(3000, ON));
    let from = p.midi(FRAMES, &events).iter().position(|&x| x != 0.0);
    let alone = {
        p.reset();
        p.midi(FRAMES, &[midi(3000, ON)]).iter().position(|&x| x != 0.0)
    };
    assert!(from == alone && from.is_some_and(|at| at >= 3000), "after a thousand events the note begins at {alone:?}, not {from:?}");

    // What is no MIDI in the block is not lost behind it either.
    let value = clap_event_param_value { param_id: 2, value: 0.25, ..parameter(20) };
    let mut many = headers(&events);
    many.push(std::ptr::from_ref(&value).cast());
    p.play(FRAMES, None, &many);
    // SAFETY: the plugin's own extension, on this thread.
    unsafe {
        let params = (*p.0).get_extension.unwrap()(p.0, clap_sys::ext::params::CLAP_EXT_PARAMS.as_ptr()).cast::<clap_sys::ext::params::clap_plugin_params>();
        let mut now = 0.0;
        assert!((*params).get_value.unwrap()(p.0, 2, &mut now) && now == 0.25, "a parameter's value after a thousand events: {now}");
    }

    assert!(p.loudest() > 0.01, "a note is held, and its echoes sound");
    p.reset();
    assert!(p.loudest() < 1e-4, "a reset ends both");
    p.midi(FRAMES, &[midi(0, OFF)]);
    p.reset();
    let first = p.midi(FRAMES, &[midi(0, ON)]);
    assert!(first.iter().any(|x| x.abs() > 0.01), "a note at the first frame after a reset sounds");
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the tests ported from core/control/tests share: the fixtures CMake's control-rust names, a data folder of the
//! test's own, the three placements, rendering, and the worker processes. Not a test itself.
#![allow(dead_code, clippy::expect_used, clippy::indexing_slicing)] // each test binary uses its own part of it
use oscairn_control::json::{self, Value};
use oscairn_control::session::SessionAudio;
use oscairn_control::{JsonRpc, Session};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub const FRAMES: usize = 128;
pub type Res<T = ()> = Result<T, String>;

/// The fixtures' paths, or None (with a line saying which is missing) where CMake did not build them: the test is skipped.
pub fn fixtures<const N: usize>(names: [&str; N]) -> Option<[String; N]> {
    let found = names.map(|n| std::env::var(n).ok().filter(|p| !p.is_empty()));
    if let Some((n, _)) = names.iter().zip(&found).find(|(_, p)| p.is_none()) {
        eprintln!("{n} not set: skipped");
        return None;
    }
    Some(found.map(Option::unwrap_or_default))
}

/// Sets (None: removes) a variable a fixture reads, here and in the workers started after. The fixture reads the C runtime's
/// environment (getenv), which on Windows std::env does not reach.
pub fn fixture_env(name: &str, value: Option<&str>) {
    #[cfg(windows)]
    #[allow(unsafe_code)] // the C runtime's _putenv_s; the crate denies unsafe elsewhere
    {
        extern "C" {
            fn _putenv_s(name: *const std::ffi::c_char, value: *const std::ffi::c_char) -> i32;
        }
        let [name, value] = [name, value.unwrap_or("")].map(|s| std::ffi::CString::new(s).unwrap_or_default()); // "" removes it
        // SAFETY: both are NUL-terminated and outlive the call; no other thread reads the environment then.
        assert_eq!(unsafe { _putenv_s(name.as_ptr(), value.as_ptr()) }, 0);
    }
    match value {
        Some(v) => std::env::set_var(name, v),
        None => std::env::remove_var(name),
    }
}

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
/// The test's own data folder, OSCAIRN_DATA_HOME (never the user's), removed when it goes. One test of a binary has one at
/// a time: the environment and the placement policy are the process's.
pub struct Home(pub PathBuf, MutexGuard<'static, ()>);
impl Home {
    pub fn new(name: &str) -> Res<Home> {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let root = std::env::temp_dir().join(format!("oscairn-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).map_err(|e| e.to_string())?;
        std::env::set_var("OSCAIRN_DATA_HOME", root.join("home"));
        Ok(Home(root, turn))
    }
    pub fn path(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A path as a JSON document holds it: Windows' separators escaped.
pub fn in_json(path: &str) -> String {
    path.replace('\\', "\\\\")
}

/// Plugins in the engine (an empty worker), in workers of their own, or in `hosts` plugin hosts.
pub fn place(worker: &str, hosts: u32) {
    let mut policy = oscairn_engine_core::placement_policy();
    policy.worker = worker.into();
    policy.scan = if worker.is_empty() { String::new() } else { std::env::var("OSCAIRN_TEST_SCAN").unwrap_or_default() };
    policy.hosts = hosts;
    policy.chain = false;
    oscairn_engine_core::set_placement_policy(policy);
}
/// The three placements a test runs in, by name, or the engine alone where CMake named no worker.
pub fn placements() -> Vec<(&'static str, String, u32)> {
    let mut all = vec![("engine", String::new(), 0)];
    if let Some(worker) = std::env::var("OSCAIRN_VERSIONS_WORKER").ok().filter(|p| !p.is_empty()) {
        all.extend([("workers", worker.clone(), 0), ("hosts", worker, 3)]);
    }
    all
}

/// A Session with its audio half, rendered by the test itself.
pub struct Rig {
    pub audio: SessionAudio,
    pub s: Session,
}
impl std::ops::Deref for Rig {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.s
    }
}
impl std::ops::DerefMut for Rig {
    fn deref_mut(&mut self) -> &mut Session {
        &mut self.s
    }
}
/// Copies of `plugins` in the test's own folder, which stands for the plugins shipped beside the host in its Sessions: a
/// plugin looked for by its id loads what is there, and beside the fixtures are ones that crash.
pub fn bundle<const N: usize>(home: &Home, plugins: [String; N]) -> Res<[String; N]> {
    let folder = home.0.join("plugins");
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let folder = folder.canonicalize().map_err(|e| e.to_string())?; // as a saved path hint names it
    for p in &plugins {
        let p = Path::new(p);
        if folder.join(p.file_name().unwrap_or_default()).exists() {
            continue; // copied before: Linux may keep it loaded, and writing its file again takes the module's memory from under it
        }
        if p.is_file() {
            std::fs::copy(p, folder.join(p.file_name().unwrap_or_default())).map_err(|e| format!("{}: {e}", p.display()))?;
            continue;
        }
        let copied = std::process::Command::new("cp").arg("-R").arg(p).arg(&folder).status().map_err(|e| e.to_string())?; // a macOS bundle
        assert!(copied.success(), "{} is copied", p.display());
    }
    Ok(plugins.map(|p| folder.join(Path::new(&p).file_name().unwrap_or_default()).to_string_lossy().into_owned()))
}
/// A Session that may open Performances with the fixtures, whose folders (or `bundle`'s) stand for the plugins shipped
/// beside the host.
pub fn session(frames: usize) -> Res<Rig> {
    let mut s = Session::new(48000.0, frames as u32)?;
    let mut folders: Vec<PathBuf> = std::env::vars()
        .filter(|(name, value)| name.starts_with("OSCAIRN_TEST_") && value.ends_with(".clap"))
        .filter_map(|(_, value)| Path::new(&value).parent().map(Path::to_path_buf))
        .collect();
    folders.sort();
    folders.dedup();
    if let Some(own) = std::env::var_os("OSCAIRN_DATA_HOME").map(|h| Path::new(&h).with_file_name("plugins")).filter(|p| p.is_dir()) {
        folders = vec![own];
    }
    s.set_bundled_plugins(folders);
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}
pub fn node(s: &Session, name: &str) -> Res<u32> {
    s.node_id(name).ok_or_else(|| format!("no node {name}"))
}
/// A service tick and a block; its sound.
pub fn block(s: &mut Rig, frames: usize) -> Res<(Vec<f32>, Vec<f32>)> {
    s.service()?;
    let (mut l, mut r) = (vec![0f32; frames], vec![0f32; frames]);
    s.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], frames as u32);
    Ok((l, r))
}
pub fn blocks(s: &mut Rig, frames: usize, count: usize) -> Res {
    (0..count).try_for_each(|_| block(s, frames).map(|_| ()))
}
/// Blocks a little apart until `done`, for at most `limit`; whether it was.
pub fn until(s: &mut Rig, frames: usize, limit: Duration, mut done: impl FnMut(&mut Rig) -> bool) -> Res<bool> {
    let end = Instant::now() + limit;
    loop {
        block(s, frames)?;
        if done(s) {
            return Ok(true);
        }
        if Instant::now() > end {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}
pub fn peak(sound: &[f32]) -> f32 {
    sound.iter().fold(0.0, |most, v| most.max(v.abs()))
}
/// session.status's failures, one after another.
pub fn failures(s: &Session) -> String {
    s.session_status().failures.iter().map(|f| format!("{}: {}; ", f.name, f.reason)).collect()
}

/// The plugin worker processes this one started, by pid.
pub fn workers() -> Vec<String> {
    let out = std::process::Command::new("pgrep").args(["-P", &std::process::id().to_string(), "-f", "oscairn-plugin-worker"]).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().map(str::to_owned).collect()).unwrap_or_default()
}
pub fn kill_workers() -> Res {
    let pids = workers();
    assert!(!pids.is_empty(), "there are workers to kill");
    std::process::Command::new("kill").arg("-9").args(pids).status().map(|_| ()).map_err(|e| e.to_string())
}

/// A request's whole reply.
pub fn ask(rpc: &mut JsonRpc, s: &mut Session, method: &str, params: &str) -> String {
    rpc.dispatch(s, format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#).as_bytes()).unwrap_or_default()
}
/// A request's result; an error is the caller's.
pub fn result(method: &str, reply: &str) -> Res<Value> {
    json::parse(reply.as_bytes()).and_then(|r| r.member("result").cloned()).ok_or_else(|| format!("{method}: {reply}"))
}
/// instruments.share: a node on `source`'s instance.
pub fn share(s: &mut Session, name: &str, source: u32) -> Res<u32> {
    let mut rpc = JsonRpc::new();
    let reply = ask(&mut rpc, s, "instruments.share", &format!(r#"{{"name":{},"source":{source}}}"#, json::quote(name)));
    result("instruments.share", &reply).and_then(|r| number(&r, "node")).map(|n| n as u32)
}
pub fn number(v: &Value, name: &str) -> Res<f64> {
    match v.member(name) {
        Some(Value::Number(n)) => n.parse().map_err(|_| format!("{name}: {n}")),
        _ => Err(format!("no number {name} in {v:?}")),
    }
}

/// Whether timings are only roughly held (core/test-support/relaxed.h): a CI runner.
pub fn relaxed() -> bool {
    std::env::var("CI").is_ok_and(|v| !v.is_empty())
}

/// steady_clock's nanoseconds, the clock a callback's deadline is on (SessionAudio::set_callback_deadline).
#[cfg(unix)]
#[allow(unsafe_code)] // libc's clock_gettime; the crate denies unsafe elsewhere
pub fn steady_now() -> i64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    let clock = if cfg!(target_os = "macos") { libc::CLOCK_MONOTONIC_RAW } else { libc::CLOCK_MONOTONIC };
    // SAFETY: our timespec.
    unsafe { libc::clock_gettime(clock, &mut t) };
    t.tv_sec * 1_000_000_000 + t.tv_nsec
}
/// This thread real-time, as a device's callback is (worker_common.cpp's makeRealtime), so it wakes on time; where the
/// system refuses (a container, CI) it stays as it was.
#[cfg(unix)]
#[allow(unsafe_code, deprecated)] // libc; the crate denies unsafe elsewhere
pub fn realtime(period: Duration) {
    #[cfg(target_os = "macos")]
    // SAFETY: this thread's own policy, its four words.
    unsafe {
        let mut base = libc::mach_timebase_info { numer: 0, denom: 0 };
        libc::mach_timebase_info(&mut base);
        let ticks = |share: f64| (period.as_nanos() as f64 * share * f64::from(base.denom) / f64::from(base.numer.max(1))) as u32;
        let mut policy = libc::thread_time_constraint_policy { period: ticks(1.0), computation: ticks(0.5), constraint: ticks(0.9), preemptible: 1 };
        libc::thread_policy_set(libc::mach_thread_self(), libc::THREAD_TIME_CONSTRAINT_POLICY as u32, std::ptr::from_mut(&mut policy).cast(), libc::THREAD_TIME_CONSTRAINT_POLICY_COUNT);
    }
    #[cfg(target_os = "linux")]
    // SAFETY: this thread's own scheduling, our parameter.
    unsafe {
        let mut p: libc::sched_param = std::mem::zeroed();
        p.sched_priority = 80;
        let _ = (period, libc::pthread_setschedparam(libc::pthread_self(), libc::SCHED_FIFO, &p));
    }
}

/// The engine's Graph alone, without a Session, as core/engine/tests drive it: its two halves and a transport.
pub struct GraphRig {
    pub audio: oscairn_engine_core::graph::GraphAudio,
    pub graph: oscairn_engine_core::graph::Graph,
    pub transport: oscairn_engine_core::transport::Transport,
}
impl GraphRig {
    pub fn new(rate: f64, block: u32) -> Res<GraphRig> {
        let (graph, audio) = oscairn_engine_core::graph::Graph::new(rate, block).map_err(|r| r.0.to_owned())?;
        Ok(GraphRig { audio, graph, transport: oscairn_engine_core::transport::Transport::new(rate, 120.0) })
    }
    /// One block with `events`, at the transport's place, which goes on: whether it rendered, and the two channels.
    pub fn block(&mut self, frames: usize, events: &[oscairn_engine_core::Event]) -> (bool, Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (vec![0f32; frames], vec![0f32; frames]);
        let now = self.transport.current();
        self.audio.begin_block();
        let ok = self.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], frames as u32, Some(&now), events, None);
        self.transport.advance(frames as u32);
        (ok, l, r)
    }
    /// As `block`, with the sources the events came from (one each), as devices tag them.
    pub fn block_tagged(&mut self, frames: usize, events: &[oscairn_engine_core::Event], tags: &[u8]) -> bool {
        let (mut l, mut r) = (vec![0f32; frames], vec![0f32; frames]);
        let now = self.transport.current();
        self.audio.begin_block();
        let ok = self.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], frames as u32, Some(&now), events, if tags.is_empty() { None } else { Some(tags) });
        self.transport.advance(frames as u32);
        ok
    }
    /// A graph with an input port of `channels` (the hardware's) as well as the stereo main output.
    pub fn with_input(rate: f64, block: u32, channels: u32) -> Res<GraphRig> {
        use oscairn_engine_core::graph::Port;
        let (graph, audio) = oscairn_engine_core::graph::Graph::with_layout(rate, block, vec![Port { id: 0, channels }], vec![Port { id: 0, channels: 2 }]).map_err(|r| r.0.to_owned())?;
        Ok(GraphRig { audio, graph, transport: oscairn_engine_core::transport::Transport::new(rate, 120.0) })
    }
    /// One block with `inputs` (the layout's input channels) and no events: whether it rendered, and the two channels.
    pub fn block_in(&mut self, inputs: &[Vec<f32>]) -> (bool, Vec<f32>, Vec<f32>) {
        let frames = inputs[0].len();
        let (mut l, mut r) = (vec![0f32; frames], vec![0f32; frames]);
        let now = self.transport.current();
        let ins: Vec<*const f32> = inputs.iter().map(|c| c.as_ptr()).collect();
        self.audio.begin_block();
        let ok = self.audio.process_with_listener(&ins, &[l.as_mut_ptr(), r.as_mut_ptr()], frames as u32, Some(&now), &[], None, None);
        self.transport.advance(frames as u32);
        (ok, l, r)
    }
    /// As `block`, with `listener` told every node's incoming and emitted note events.
    pub fn block_listening(&mut self, frames: usize, events: &[oscairn_engine_core::Event], listener: &mut dyn oscairn_engine_core::graph::Listener) -> (bool, Vec<f32>, Vec<f32>) {
        let (mut l, mut r) = (vec![0f32; frames], vec![0f32; frames]);
        let now = self.transport.current();
        self.audio.begin_block();
        let ok = self.audio.process_with_listener(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], frames as u32, Some(&now), events, None, Some(listener));
        self.transport.advance(frames as u32);
        (ok, l, r)
    }
    /// One block with `events`, and the MIDI the graph's taps sent to hardware (first byte, ports) during it.
    pub fn block_midi(&mut self, frames: usize, events: &[oscairn_engine_core::Event]) -> Vec<(u8, u64)> {
        let (mut l, mut r) = (vec![0f32; frames], vec![0f32; frames]);
        let now = self.transport.current();
        self.audio.clear_midi_out();
        self.audio.begin_block();
        assert!(self.audio.process_with_listener(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], frames as u32, Some(&now), events, None, None));
        self.transport.advance(frames as u32);
        self.audio.midi_out().iter().map(|m| (m.bytes[0], m.ports)).collect()
    }
    /// `blocks` blocks of `frames` with `events` in the first: the left channel of all of them.
    pub fn play(&mut self, frames: usize, blocks: usize, events: &[oscairn_engine_core::Event]) -> Vec<f32> {
        let mut out = Vec::new();
        for b in 0..blocks {
            let (ok, l, _) = self.block(frames, if b == 0 { events } else { &[] });
            assert!(ok, "a block renders");
            out.extend(l);
        }
        out
    }
    /// The plugin `path` (`id`, or the first) as the one node between the input and the output: the input's notes in through
    /// `zones`, its stereo pair out, committed.
    pub fn plug(&mut self, path: &str, id: &str, zones: &[oscairn_engine_core::graph::Zone]) -> Res<u32> {
        use oscairn_engine_core::graph::{Connection, GRAPH_INPUT, GRAPH_OUTPUT};
        let n = self.graph.add(path, id)?;
        self.graph.connect_notes(GRAPH_INPUT, n, zones).map_err(|r| r.0.to_owned())?;
        self.graph.connect_audio(&Connection { from: (n, 0, 0), to: (GRAPH_OUTPUT, 0, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())?;
        self.graph.commit(true).map_err(|r| r.0.to_owned())?;
        Ok(n)
    }
    /// A node's host.
    pub fn host(&self, node: u32) -> std::sync::Arc<oscairn_engine_core::pool::Host> {
        self.graph.node(node).expect("the node is in the graph").host.clone()
    }
}

/// A plugin driven by itself, with no graph around it, as core/engine/tests' `loaded` plugins were: the events it is handed
/// at their times, the transport, and the events it sends out.
pub struct Direct(pub oscairn_engine_core::plugin::Plugin);
pub type ClapEvent = oscairn_clap_host::event::Event;
impl Direct {
    pub fn load(path: &str, id: &str, rate: f64, frames: u32) -> Res<Direct> {
        oscairn_engine_core::plugin::Plugin::load(path, id, rate, frames, false, 0, None).map(Direct).map_err(|f| f.message)
    }
    /// One block of `frames` with no audio, `events` in at their own times: the events it put out.
    pub fn process(&self, frames: u32, events: &[ClapEvent], transport: Option<&clap_sys::events::clap_event_transport>) -> Res<Vec<ClapEvent>> {
        self.process_audio(frames, &[], &mut [], events, transport)
    }
    /// As `process`, with `inputs` handed (each `frames` long) and the plugin's audio written to `outputs`.
    #[allow(unsafe_code)] // the plugin's process takes pointers
    pub fn process_audio(
        &self,
        frames: u32,
        inputs: &[Vec<f32>],
        outputs: &mut [Vec<f32>],
        events: &[ClapEvent],
        transport: Option<&clap_sys::events::clap_event_transport>,
    ) -> Res<Vec<ClapEvent>> {
        let ins: Vec<*const f32> = inputs.iter().map(|c| c.as_ptr()).collect();
        let outs: Vec<*mut f32> = outputs.iter_mut().map(|c| c.as_mut_ptr()).collect();
        // SAFETY: this thread is the plugin's one audio thread; every channel is at least `frames` long and the events and the
        // transport outlive the call.
        let ok = unsafe {
            self.0.process(ins.as_ptr(), ins.len() as u32, outs.as_ptr(), outs.len() as u32, frames, events.as_ptr(), events.len() as u32, transport.map_or(std::ptr::null(), std::ptr::from_ref))
        };
        if ok { Ok(self.0.output_events().to_vec()) } else { Err("process refused the block".into()) }
    }
}

/// A CLAP parameter event for `id` at `time` in its block, for any note.
pub fn param_event(id: u32, value: f64, time: u32) -> ClapEvent {
    use clap_sys::events::{clap_event_header, clap_event_param_value, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE};
    let header = clap_event_header { size: size_of::<clap_event_param_value>() as u32, time, space_id: CLAP_CORE_EVENT_SPACE_ID, type_: CLAP_EVENT_PARAM_VALUE, flags: 0 };
    ClapEvent::from(&clap_event_param_value { header, param_id: id, cookie: std::ptr::null_mut(), note_id: -1, port_index: -1, channel: -1, key: -1, value })
}
/// The event at `time` in its block instead.
pub fn at(mut e: ClapEvent, time: u32) -> ClapEvent {
    e.header_mut().time = time;
    e
}
/// Whether it is a core event of `kind`.
pub fn is(e: &ClapEvent, kind: u16) -> bool {
    e.header().space_id == clap_sys::events::CLAP_CORE_EVENT_SPACE_ID && e.header().type_ == kind
}
/// A transport event of zeros whose only flag is "playing" (or none), as a host that fills nothing else in sends one.
#[allow(unsafe_code)] // clap_event_transport is plain old data
pub fn bare_transport(playing: bool) -> clap_sys::events::clap_event_transport {
    // SAFETY: every field of a transport event is a number; all zeros is valid.
    let mut t: clap_sys::events::clap_event_transport = unsafe { std::mem::zeroed() };
    t.flags = if playing { clap_sys::events::CLAP_TRANSPORT_IS_PLAYING } else { 0 };
    t
}

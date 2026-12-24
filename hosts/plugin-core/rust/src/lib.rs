// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0047 step 1: the core every DAW plugin format wraps, one Performance per plugin instance, on the Rust Session
//! (hosts/plugin-core/plugin_core.cpp is the C++ one it replaces at RFC 0049's flip). No format's types here: each format
//! is a thin shell over `Instance`.
#![cfg(unix)] // as the C++ (hosts/CMakeLists.txt): RFC 0041

mod state;

use oscairn_control::files::library::LibraryQuery;
use oscairn_control::local_transport::make_private_directory;
use oscairn_control::session::{ControlGroup, ControlInput, ControlInputKind, SessionAudio};
use oscairn_control::Session;
pub use oscairn_control::transport::HostTransport;
use oscairn_engine_core::graph::Port;
use oscairn_engine_core::Event;
use state::State;
use std::cell::UnsafeCell;
use std::hash::{BuildHasher, Hasher};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// The most events a block plays (Session::maxInputEvents); the rest are dropped, so a shell with more cuts its block.
pub const MAX_EVENTS: usize = 256;

/// The stereo buses `process` writes, declared once and the same whatever plays (RFC 0047, #302): the main out, then 16 a
/// part can be routed to (`set_part_output`).
pub const OUTPUTS: usize = 17;
const CHANNELS: usize = 2 * OUTPUTS;

pub struct Config {
    pub sample_rate: f64,
    /// The most frames a block brings.
    pub max_frames: u32,
    /// The plugins bundled with Oscairn, where a Performance's plugin not at its saved path or in the store is looked for
    /// by format and ID (Session::set_bundled_plugins). Empty: none.
    pub bundled_plugins: PathBuf,
    /// The oscairn-plugin-worker executable: plugins run in worker processes, as on the device (RFC 0010). Empty: as
    /// OSCAIRN_PLUGIN_WORKER says, else in the DAW's process. Placement is process-wide: the first instance to give one
    /// sets it for every instance in the process (#303 takes this further).
    pub worker: String,
}
impl Default for Config {
    fn default() -> Self {
        Config { sample_rate: 48000.0, max_frames: 512, bundled_plugins: PathBuf::new(), worker: String::new() }
    }
}

/// A MIDI message at its frame in the block: notes, controllers, pitch bend, pressure. MIDI comes in by part channel, as
/// on the device.
#[derive(Clone, Copy, Debug, Default)]
pub struct MidiEvent {
    pub frame: u32,
    pub size: u8,
    pub bytes: [u8; 3],
}

/// A Performance in the installed library, for the editor's list. `library`: the installed library it is in, empty for
/// the user's own.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub library: String,
    pub tags: Vec<String>,
}

/// A part of the Performance playing and the bus it plays to: 0 the main out, N the Nth other out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    pub id: u32,
    pub name: String,
    pub output: u32,
}

/// The Performance an instance plays: its library ID (empty for none picked) and name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Performance {
    pub id: String,
    pub name: String,
}

/// A parameter the DAW sees and automates. The list is fixed and its IDs stable, whatever Performance plays: the universal
/// logical controls, which every Performance has (RFC 0047's first slots; learned slots follow in #298).
#[derive(Clone, Debug)]
pub struct Parameter {
    pub id: u32,
    pub name: String,
    pub group: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub stepped: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Load {
    #[default]
    None,
    Loading,
    Ready,
    Failed,
}

/// Where the last pick or restore is. Ready: `performance` plays; `missing` lists what it uses that is not here (a plugin
/// not installed plays as a silent stand-in keeping its saved state, an optional sample left out), in the engine's words.
/// Failed: `error` says why; the Performance before it plays on.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub load: Load,
    pub performance: Performance,
    pub error: String,
    pub missing: Vec<String>,
}

// The universal logical controls as the DAW's parameters, and the panel control each plays (its identity, as
// Session::controller_control takes it). The scene has no panel control: it selects the Performance's Nth scene.
// A value plays at once, with no pickup: the DAW's automation owns it (ControlGroup's jump).
const KNOBS: u32 = 8;
const SLIDERS: u32 = 8;
const SCENE_SLOTS: u32 = 16;
const SLOTS: usize = (KNOBS + SLIDERS + 3) as usize;

struct Slots {
    parameters: Vec<Parameter>,
    controls: Vec<String>,
}
static PARAMETERS: LazyLock<Slots> = LazyLock::new(|| {
    let mut s = Slots { parameters: Vec::new(), controls: Vec::new() };
    let mut add = |name: String, group, default, control: String| {
        let id = s.parameters.len() as u32;
        let (max, stepped) = if control.is_empty() { (f64::from(SCENE_SLOTS), true) } else { (1.0, false) };
        s.parameters.push(Parameter { id, name, group, min: 0.0, max, default, stepped });
        s.controls.push(control);
    };
    (1..=KNOBS).for_each(|i| add(format!("Knob {i}"), "Knobs", 0.5, format!("knob:{i}")));
    (1..=SLIDERS).for_each(|i| add(format!("Slider {i}"), "Sliders", 1.0, format!("fader:{i}")));
    add("Pitch Wheel".into(), "Wheels", 0.5, "wheel:1".into());
    add("Mod Wheel".into(), "Wheels", 0.0, "wheel:2".into());
    add("Scene".into(), "Scenes", 0.0, String::new());
    s
});

/// The panel the slots play: what a device profile's controls give the Session (Session::set_controllers).
fn panel() -> Vec<ControlGroup> {
    let group = |kind: &str, count| ControlGroup { jump: true, kind: kind.into(), count, ..ControlGroup::default() };
    let wheel = |function: &str| ControlGroup { functions: vec![function.into()], ..group("wheels", 1) };
    vec![group("knobs", KNOBS), ControlGroup { modes: vec!["part".into()], ..group("faders", SLIDERS) }, wheel("pitchBend"), wheel("modulation")]
}

/// midiToClap (core/engine/src/midi_input.cpp) for the messages the graph plays, notes left as MIDI, as the device's
/// inputs give them: the graph gives them note IDs.
fn event_of(m: &MidiEvent, frame: u32) -> Option<Event> {
    let [status, a, b] = m.bytes;
    if !(0x80..0xf0).contains(&status) || a > 127 {
        return None;
    }
    let (kind, channel) = (status & 0xf0, i16::from(status & 15));
    if kind == 0xd0 && (2..=3).contains(&m.size) {
        return Some(Event::pressure(frame, 0, channel, -1, a));
    }
    if m.size != 3 || b > 127 {
        return None;
    }
    match kind {
        // The performance controllers; the rest wait for controller mapping to route them.
        0xb0 if !matches!(a, 1 | 2 | 4 | 11 | 64..=67 | 120 | 123) => None,
        0x80 | 0x90 | 0xb0 | 0xe0 => Some(Event::midi_at(status, a, b, frame, 0)),
        0xa0 => Some(Event::pressure(frame, 0, channel, i16::from(a), b)),
        _ => None,
    }
}

/// What the threads of an instance share.
struct Shared {
    active: AtomicBool,
    stopping: AtomicBool,
    values: [AtomicU64; SLOTS], // the parameters' values (f64 bits), from any thread
    moved: [AtomicBool; SLOTS], // set by set_parameter, played by the control thread
    status: Mutex<(Status, usize)>, // and the loads asked for that are not over
}
impl Shared {
    fn status(&self) -> MutexGuard<'_, (Status, usize)> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn loading(&self) {
        let mut s = self.status();
        s.0 = Status { load: Load::Loading, performance: std::mem::take(&mut s.0.performance), ..Status::default() };
        s.1 += 1;
    }
    /// A load is over: `now`, unless another waits behind it, whose end is the one to tell.
    fn loaded(&self, now: Status) {
        let mut s = self.status();
        s.1 = s.1.saturating_sub(1);
        s.0 = if s.1 == 0 { now } else { Status { load: Load::Loading, performance: now.performance, ..Status::default() } };
    }
    fn failed(&self, error: String) {
        let performance = self.status().0.performance.clone();
        self.loaded(Status { load: Load::Failed, performance, error, ..Status::default() });
    }
}

/// The control thread's side: the Session is made, used and destroyed on it.
struct Control {
    session: Session,
    shared: Arc<Shared>,
    // Where the instance's restored states are: a folder of its own (`scratch`), gone with it.
    work: PathBuf,
    folders: u32,
    unopened: Arc<[u8]>, // a restored state that did not open, given back as it came; empty: none
}
type Task = Box<dyn FnOnce(&mut Control) + Send>;

/// A new name in the temporary folder itself, never under a shared folder of ours: on Linux that would be its first user's,
/// and no one else could write there. That folder also stays, so the asset store lets go of the roots of a save deleted
/// (add_root keeps those of a folder whose parent is gone, as a drive away).
fn scratch() -> PathBuf {
    std::env::temp_dir().join(format!("oscairn-plugin-{:016x}", std::hash::RandomState::new().build_hasher().finish()))
}

fn quietly<R>(f: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("a panic in the engine".into()))
}

impl Control {
    fn new(config: &Config, shared: Arc<Shared>) -> Result<(Control, SessionAudio), String> {
        let outputs = (0..OUTPUTS as u32).map(|id| Port { id, channels: 2 }).collect();
        let mut session = Session::with_layout(config.sample_rate, config.max_frames, Vec::new(), outputs)?;
        let mut policy = session.placement_policy();
        if !config.worker.is_empty() && policy.worker.is_empty() {
            policy.worker.clone_from(&config.worker);
            session.set_placement_policy(policy);
        }
        session.use_own_assets();
        session.set_controllers(panel(), Vec::new())?;
        if !config.bundled_plugins.as_os_str().is_empty() {
            session.set_bundled_plugins(vec![config.bundled_plugins.clone()]);
        }
        let audio = session.take_audio().ok_or("the session has no audio side")?;
        let work = scratch();
        make_private_directory(&work).map_err(|e| format!("cannot create {}: {e}", work.display()))?;
        Ok((Control { session, shared, work, folders: 0, unopened: Arc::default() }, audio))
    }

    /// Tasks in order, and the Session's service at each tick (5 ms, as the desktop's).
    fn run(mut self, tasks: &Receiver<Task>) {
        loop {
            let task = tasks.recv_timeout(Duration::from_millis(5));
            if self.shared.stopping.load(Acquire) {
                break; // picks and restores not started yet are not wanted now
            }
            let done = match task {
                Ok(task) => quietly(|| {
                    task(&mut self);
                    Ok(())
                }),
                Err(RecvTimeoutError::Timeout) => quietly(|| self.play().and_then(|()| self.session.service())),
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if let Err(e) = done {
                eprintln!("oscairn plugin: {e}");
            }
        }
        drop(self.session);
        let _ = std::fs::remove_dir_all(&self.work);
    }

    /// The parameters the DAW moved since the last tick, played as their panel controls.
    fn play(&mut self) -> Result<(), String> {
        for ((moved, value), control) in self.shared.moved.iter().zip(&self.shared.values).zip(&PARAMETERS.controls) {
            if !moved.swap(false, AcqRel) {
                continue;
            }
            let value = f64::from_bits(value.load(Relaxed));
            if !control.is_empty() {
                self.session.controller_control(control, ControlInput { kind: ControlInputKind::Absolute, value });
            } else if let Some(scene) = (value.round() as usize).checked_sub(1).and_then(|n| self.session.scenes().get(n)).map(|s| s.id) {
                self.session.select_scene(scene)?; // 0, or past the last: none
            }
        }
        Ok(())
    }

    /// A load, and what it found missing. Whether it opened.
    fn load(&mut self, performance: Performance, open: impl FnOnce(&mut Session) -> Result<(), String>) -> bool {
        let notices = self.session.session_status().notices.len();
        let session = &mut self.session;
        if let Err(e) = quietly(|| open(session)) {
            self.shared.failed(e);
            return false;
        }
        self.unopened = Arc::default();
        let now = self.session.session_status();
        let mut s = Status { load: Load::Ready, performance, ..Status::default() };
        // Right after the load a failure is a plugin that is not here, or did not load; later ones (a worker that
        // crashed) are the session's status, not this report.
        s.missing.extend(now.failures.iter().map(|f| format!("{}: {}", f.name, f.reason)));
        s.missing.extend(now.notices.into_iter().skip(notices));
        if s.performance.name.is_empty() {
            s.performance.name = self.session.performance_info().name;
        }
        self.shared.loaded(s);
        // The panel's controls find the new Performance's targets in a service: before `play`, or what the DAW moved during
        // the load would play nothing.
        if let Err(e) = quietly(|| self.session.service()) {
            eprintln!("oscairn plugin: {e}");
        }
        true
    }

    fn save(&mut self) -> Result<Vec<u8>, String> {
        if !self.unopened.is_empty() {
            return Ok(self.unopened.to_vec());
        }
        let mut state = State { performance: self.shared.status().0.performance.clone(), ..State::default() };
        state.values = (0..).zip(&self.shared.values).map(|(id, v)| (id, f64::from_bits(v.load(Relaxed)) as f32)).collect();
        let folder = scratch();
        let saved = quietly(|| self.session.save_performance(&folder.to_string_lossy())).and_then(|()| state.read_files(&folder));
        let _ = std::fs::remove_dir_all(&folder);
        saved.and_then(|()| state.pack())
    }

    fn restore(&mut self, state: State, bytes: Arc<[u8]>) {
        // Kept while the instance lives: a stand-in's saved state is read from it again at the next save, and the
        // Performance it replaces may ring out from its own.
        self.folders += 1;
        let folder = self.work.join(format!("state-{}", self.folders));
        let opened = match state.write_files(&folder) {
            Ok(()) => self.load(state.performance, |s| s.load_performance(&folder.to_string_lossy(), false)),
            Err(e) => {
                self.shared.failed(e);
                false
            }
        };
        if !opened {
            self.unopened = bytes;
        }
    }
}

struct Audio {
    session: SessionAudio,
    events: [Event; MAX_EVENTS],
    unheard: Vec<f32>, // a channel of `max_frames` for each of the buses, where the DAW gives none
}

/// A block of the Session's; a panic in it ends as silence.
fn play(session: &mut SessionAudio, outputs: &[*mut f32; CHANNELS], frames: u32, events: &[Event]) -> bool {
    catch_unwind(AssertUnwindSafe(|| session.process_with(&[], outputs, frames, events, &[], &[]))).unwrap_or_else(|_| {
        session.fail_block(outputs, frames);
        false
    })
}

/// Threads: the host's main thread calls everything but `process`, `reset` and `set_transport`; one audio thread calls those, only
/// between `activate` and `deactivate`. The engine's Session runs on a control thread of the instance's own, where picks and
/// restores load while `process` keeps playing the Performance before them (the engine's switch rules: its notes ring out,
/// the new one starts when ready).
pub struct Instance {
    shared: Arc<Shared>,
    max_frames: u32,
    tasks: Option<Sender<Task>>,
    thread: Option<JoinHandle<()>>,
    audio: UnsafeCell<Option<Audio>>, // `process`'s alone until the drop
}
// SAFETY: `audio` is reached in `process`, `reset` and `set_transport` alone, whose caller makes one call at a time, and in the drop; the sender is
// only used through &self on the main thread and is Sync itself; the rest is.
unsafe impl Sync for Instance {}

impl Instance {
    /// Fails when the engine cannot start.
    pub fn new(config: Config) -> Result<Instance, String> {
        let shared = Arc::new(Shared {
            active: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            values: std::array::from_fn(|i| AtomicU64::new(PARAMETERS.parameters.get(i).map_or(0.0, |p| p.default).to_bits())),
            moved: std::array::from_fn(|_| AtomicBool::new(false)),
            status: Mutex::default(),
        });
        let (tasks, queue) = channel::<Task>();
        let (started, starting) = sync_channel(1);
        let (max_frames, theirs) = (config.max_frames, shared.clone());
        let thread = std::thread::Builder::new()
            .name("oscairn control".into())
            .stack_size(8 << 20) // a main thread's, as the engine's control thread has: graphs and documents are read on it
            .spawn(move || match quietly(|| Control::new(&config, theirs)) {
                Ok((control, audio)) => {
                    let _ = started.send(Ok(audio));
                    control.run(&queue);
                }
                Err(e) => {
                    let _ = started.send(Err(e));
                }
            })
            .map_err(|e| format!("cannot start the control thread: {e}"))?;
        let session = starting.recv().unwrap_or_else(|_| Err("the engine did not start".into()));
        let audio = session.map(|session| Audio { session, events: [Event::default(); MAX_EVENTS], unheard: vec![0.0; CHANNELS * max_frames as usize] })?;
        Ok(Instance { shared, max_frames, tasks: Some(tasks), thread: Some(thread), audio: UnsafeCell::new(Some(audio)) })
    }

    fn post(&self, task: impl FnOnce(&mut Control) + Send + 'static) {
        if let Some(tasks) = &self.tasks {
            let _ = tasks.send(Box::new(task)); // the thread ends only at the drop
        }
    }

    /// Runs `f` on the control thread and waits for it.
    fn call<R: Send + 'static>(&self, f: impl FnOnce(&mut Control) -> Result<R, String> + Send + 'static) -> Result<R, String> {
        let (done, result) = sync_channel(1);
        self.post(move |c| {
            let _ = done.send(quietly(|| f(c)));
        });
        result.recv().unwrap_or_else(|_| Err("the engine has stopped".into()))
    }

    /// The plugins are activated again at a new rate, keeping their state. Returns when active, except while a pick or
    /// restore is loading: then at once (a host's main thread must not wait for the load), and `process` plays silence
    /// (false) until the load is done.
    pub fn activate(&self, sample_rate: f64) -> Result<(), String> {
        let apply = move |c: &mut Control| {
            c.session.set_sample_rate(sample_rate)?;
            c.shared.active.store(true, Release);
            Ok(())
        };
        if self.status().load == Load::Loading {
            self.post(move |c| {
                if let Err(e) = apply(c) {
                    eprintln!("oscairn plugin: {e}");
                }
            });
            return Ok(());
        }
        self.call(apply)
    }

    pub fn deactivate(&self) {
        self.shared.active.store(false, Release);
        self.post(|c| c.shared.active.store(false, Release)); // after an activation still waiting behind a load
    }

    /// Audio thread: no locks, no allocation. The DAW's transport at the next block's first frame: every plugin gets it, with
    /// its tempo, time signature and position in place of the Performance's own. It moves on by itself through the blocks
    /// that follow, until set again. None: the DAW has none, and the Performance's tempo plays, stopped.
    ///
    /// # Safety
    /// As `process`: one call to either at a time, and none during the drop.
    pub unsafe fn set_transport(&self, transport: Option<HostTransport>) {
        // SAFETY: the caller's one call at a time.
        if let Some(audio) = unsafe { &mut *self.audio.get() } {
            audio.session.follow_host(transport);
        }
    }

    /// Audio thread: no locks, no allocation. `events` sorted by frame, frames within the block; `buses` left and right of the
    /// main out, then of each other out (`OUTPUTS`), written whole. The main one must be there; another that is not, or is null,
    /// is one the DAW does not take: what plays to it is not heard. False for a block it could not play (no frames or more than
    /// `max_frames`, no main bus, or not active), which then is silence where there is a bus to write.
    ///
    /// # Safety
    /// One call at a time, `set_transport`'s too, and none during the drop; each channel is null or holds `frames` writable samples,
    /// no other channel's.
    pub unsafe fn process(&self, buses: &[[*mut f32; 2]], frames: u32, events: &[MidiEvent]) -> bool {
        let main = buses.first().is_some_and(|b| b.iter().all(|c| !c.is_null()));
        // SAFETY: the caller's one call at a time.
        let audio = unsafe { &mut *self.audio.get() };
        let playing = self.shared.active.load(Acquire) && main && (1..=self.max_frames).contains(&frames);
        let (Some(Audio { session, events: played, unheard }), true) = (audio, playing) else {
            for channel in buses.iter().flatten().filter(|c| !c.is_null()) {
                // SAFETY: the caller's channel of `frames` samples.
                unsafe { std::slice::from_raw_parts_mut(*channel, frames.min(self.max_frames) as usize) }.fill(0.0);
            }
            return false;
        };
        let mut n = 0;
        for event in events.iter().filter_map(|m| event_of(m, m.frame.min(frames - 1))) {
            let Some(slot) = played.get_mut(n) else { break };
            *slot = event;
            n += 1;
        }
        let mut outputs = [std::ptr::null_mut(); CHANNELS];
        let channels = buses.iter().flatten().copied().chain(std::iter::repeat(std::ptr::null_mut()));
        for ((to, channel), spare) in outputs.iter_mut().zip(channels).zip(unheard.chunks_exact_mut(self.max_frames as usize)) {
            *to = if channel.is_null() { spare.as_mut_ptr() } else { channel };
        }
        play(session, &outputs, frames, played.get(..n).unwrap_or_default())
    }

    /// Audio thread: no locks, no allocation. Every voice and tail is cut and nothing is held any more, for a DAW's stop or
    /// jump; what `process` brings next plays.
    ///
    /// # Safety
    /// As `process`: one call to either at a time, and none during the drop.
    pub unsafe fn reset(&self) {
        // SAFETY: the caller's one call at a time.
        if let Some(audio) = unsafe { &mut *self.audio.get() } {
            audio.session.reset();
            // The block that resets drops the notes that come in it: one frame of its own, heard by no one.
            let mut unheard = [0f32; CHANNELS];
            play(&mut audio.session, &unheard.each_mut().map(std::ptr::from_mut), 1, &[]);
        }
    }

    /// The parts of the Performance playing, in its order. Waits for a load in progress.
    pub fn parts(&self) -> Result<Vec<Part>, String> {
        self.call(|c| Ok(c.session.parts().iter().map(|p| Part { id: p.id, name: p.name.clone(), output: p.output }).collect()))
    }

    /// Routes a part to a bus of `OUTPUTS`, where alone it is heard then; saved with the state. Waits for a load in progress.
    pub fn set_part_output(&self, part: u32, output: u32) -> Result<(), String> {
        self.call(move |c| c.session.set_part_output(part, 0, Some(output)).and_then(|()| c.session.commit()))
    }

    pub fn parameters() -> &'static [Parameter] {
        &PARAMETERS.parameters
    }

    /// Any thread, the audio thread included (no locks, no allocation): the DAW's value for a parameter, clamped to its
    /// range. The control thread plays it as the device's panel control would, at once; an ID not in `parameters` is
    /// ignored.
    pub fn set_parameter(&self, id: u32, value: f64) {
        let id = id as usize;
        let (Some(p), Some(to), Some(moved)) = (Self::parameters().get(id), self.shared.values.get(id), self.shared.moved.get(id)) else { return };
        if !value.is_nan() {
            to.store(value.clamp(p.min, p.max).to_bits(), Relaxed);
            moved.store(true, Release);
        }
    }

    /// The last value set, or the default; none for an unknown ID.
    pub fn parameter(&self, id: u32) -> Option<f64> {
        self.shared.values.get(id as usize).map(|v| f64::from_bits(v.load(Relaxed)))
    }

    /// Every Performance installed.
    pub fn library(&self) -> Result<Vec<Item>, String> {
        self.call(|c| {
            let query = LibraryQuery { kind: "performance".into(), limit: u32::MAX, ..LibraryQuery::default() };
            let found = c.session.library_query(&query)?.items.into_iter().map(|i| i.item);
            Ok(found.map(|i| Item { id: i.id, name: i.name, library: i.library, tags: i.tags }).collect())
        })
    }

    /// Loads it from the library; returns at once (`status`).
    pub fn pick(&self, id: &str) {
        self.shared.loading();
        let id = id.to_owned();
        self.post(move |c| {
            c.load(Performance { id: id.clone(), name: String::new() }, |s| s.load_performance_from_library(&id, false));
        });
    }

    pub fn status(&self) -> Status {
        self.shared.status().0.clone()
    }

    /// The instance's state for the DAW's project, versioned: the Performance's identity, the whole Performance as the
    /// engine saves it, packages and samples by reference, not embedded, and the parameters' values. A restore that did
    /// not open is kept and given back as it came, so saving the project loses nothing.
    pub fn state(&self) -> Result<Vec<u8>, String> {
        self.call(Control::save)
    }

    /// Loads a state as `pick` does, returning at once, and sets the parameters' values without playing them: the
    /// Performance holds what they did. An error for bytes that are not a state this build reads (nothing changes then).
    pub fn set_state(&self, bytes: &[u8]) -> Result<(), String> {
        let state = State::unpack(bytes)?;
        for &(id, value) in &state.values {
            let (id, value) = (id as usize, f64::from(value));
            let (Some(p), Some(to), Some(moved)) = (Self::parameters().get(id), self.shared.values.get(id), self.shared.moved.get(id)) else { continue };
            moved.store(false, Relaxed);
            to.store(if value.is_finite() { value.clamp(p.min, p.max) } else { p.default }.to_bits(), Relaxed);
        }
        self.shared.loading();
        let bytes: Arc<[u8]> = bytes.into();
        self.post(move |c| c.restore(state, bytes));
        Ok(())
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.shared.active.store(false, Release);
        // The audio side first: the plugins' last owner is then the Session, on the thread that made them.
        *self.audio.get_mut() = None;
        self.shared.stopping.store(true, Release);
        self.tasks = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

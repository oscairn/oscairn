// SPDX-License-Identifier: AGPL-3.0-or-later
//! RFC 0047 step 1: the core every DAW plugin format wraps, one Performance per plugin instance, on the Rust Session
//! (hosts/plugin-core/plugin_core.cpp is the C++ one it replaces at RFC 0049's flip). No format's types here: each format
//! is a thin shell over `Instance`.
#![cfg(any(unix, windows))]

mod state;

use oscairn_control::files::library::{LibraryItem, LibraryQuery};
use oscairn_control::local_socket::LocalServer;
use oscairn_control::local_transport::make_private_directory;
pub use oscairn_control::session::Missing;
use oscairn_control::session::{ChangeKind, ControlGroup, ControlInput, ControlInputKind, ExportSigning, SessionAudio};
use oscairn_control::Session;
pub use oscairn_control::transport::HostTransport;
use oscairn_engine_core::graph::Port;
use oscairn_engine_core::Event;
use state::State;
use std::cell::UnsafeCell;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{BuildHasher, Hasher};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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
    /// sets it for every instance in the process, and instruments with the same sample libraries, of any of them, share a
    /// worker, so its cache holds the samples once (#303).
    pub worker: String,
    /// Called when the learned slots' names or values changed by themselves, so that the shell has its DAW read them again.
    /// From the instance's control thread, so it only passes the word on.
    pub changed: Option<Box<dyn Fn() + Send>>,
    /// Told, on the control thread, of each change made through the editor (`editor_socket`), for the DAW to save.
    pub edited: Option<Box<dyn Fn() + Send>>,
}
impl Default for Config {
    fn default() -> Self {
        Config { sample_rate: 48000.0, max_frames: 512, bundled_plugins: PathBuf::new(), worker: String::new(), changed: None, edited: None }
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

/// A parameter the DAW sees and automates. The list is fixed and its IDs stable, whatever Performance plays (RFC 0047): the
/// universal logical controls, which every Performance has, then the slots `learn` fills, whose names move
/// (`parameter_name`).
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

/// What a learned slot plays (#298): a plugin's parameter, the slot's 0 to 1 over its range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Learned {
    /// The plugin's name in the Performance, by which it is found again.
    pub node: String,
    pub param: u32,
    /// The parameter's name.
    pub name: String,
    /// The DAW has moved it.
    pub automated: bool,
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
    /// The plugins, sample libraries, samples and model items it uses that are not here, by ID and version, for an app to
    /// find and install; also after a restore that Failed for want of them (#300).
    pub absent: Vec<Missing>,
    /// The plugins whose worker process failed since the load, each with why. Such a plugin is silent until it is started
    /// again, by itself, up to three times a minute; the others and the DAW play on (#303).
    pub crashed: Vec<String>,
}

// The universal logical controls as the DAW's parameters, and the panel control each plays (its identity, as
// Session::controller_control takes it). The scene has no panel control: it selects the Performance's Nth scene.
// A value plays at once, with no pickup: the DAW's automation owns it (ControlGroup's jump).
const KNOBS: u32 = 8;
const SLIDERS: u32 = 8;
const SCENE_SLOTS: u32 = 16;
const UNIVERSAL: usize = (KNOBS + SLIDERS + 3) as usize;
/// The universal controls and the slots learned: the DAW's parameters, by ID.
const SLOTS: usize = 256;
// CLAP_PARAM_IS_STEPPED and CLAP_PARAM_IS_AUTOMATABLE
const STEPPED: u32 = 1;
const AUTOMATABLE: u32 = 1 << 5;

struct Slots {
    parameters: Vec<Parameter>,
    controls: Vec<String>, // the universal ones'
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
    s.parameters.extend((UNIVERSAL..SLOTS).map(|i| Parameter {
        id: i as u32,
        name: format!("Slot {} (unassigned)", i + 1),
        group: "Learned",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        stepped: false,
    }));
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
    offline: AtomicBool,
    values: [AtomicU64; SLOTS], // the parameters' values (f64 bits), from any thread
    moved: [AtomicBool; SLOTS], // set by set_parameter, played by the control thread
    load_gen: AtomicU64, // monotonic generation counter incremented on every pick, restore, and editor open
    status: Mutex<(Status, usize)>, // and the loads asked for that are not over
    slots: Mutex<Assigned>,
}
/// The learned slots, each by its parameter's ID.
#[derive(Default)]
struct Assigned {
    learning: bool,
    now: BTreeMap<u32, Learned>, // of the Performance playing
    kept: BTreeMap<String, BTreeMap<u32, Learned>>, // the others', by its ID, for when it is selected again (#299)
}
impl Shared {
    fn status(&self) -> MutexGuard<'_, (Status, usize)> {
        self.status.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn slots(&self) -> MutexGuard<'_, Assigned> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn loading(&self) -> u64 {
        let generation = self.load_gen.fetch_add(1, AcqRel).wrapping_add(1);
        let mut s = self.status();
        s.0 = Status { load: Load::Loading, performance: std::mem::take(&mut s.0.performance), ..Status::default() };
        s.1 += 1;
        generation
    }
    fn bump_load_gen(&self) {
        self.load_gen.fetch_add(1, AcqRel);
    }
    /// A load is over: `now`, unless another waits behind it, whose end is the one to tell.
    fn loaded(&self, now: Status) {
        let mut s = self.status();
        s.1 = s.1.saturating_sub(1);
        s.0 = if s.1 == 0 { now } else { Status { load: Load::Loading, performance: now.performance, ..Status::default() } };
    }
    fn failed(&self, error: String, absent: Vec<Missing>) {
        let performance = self.status().0.performance.clone();
        self.loaded(Status { load: Load::Failed, performance, error, absent, ..Status::default() });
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
    changed: Option<Box<dyn Fn() + Send>>, // Config's
    learned: BTreeMap<u32, u32>, // the learned slots whose plugin is here, and its node
    named: BTreeMap<u32, Learned>, // the learned slots as they were at the last tick, before the editor opened another
    touched: BTreeSet<(u32, u32)>, // the parameters a plugin's editor holds, by node
    heard: u64,          // the Session's last change followed
    failures: u64,       // the workers' that failed in this process, when last looked at
    failed: BTreeMap<u32, u64>, // and of those of this Performance, by node
    libraries: BTreeMap<String, String>, // the sample libraries' versions as the restored state had them (State's)
    /// The editor's way in, as every UI's: the control protocol, on a socket in `work`.
    server: LocalServer,
    began: Instant,
    open: (u64, String), // the Performance known to be open: Session::opens, and its ID
    edited: Option<Box<dyn Fn() + Send>>, // Config's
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
    fn new(config: &mut Config, shared: Arc<Shared>) -> Result<(Control, SessionAudio, PathBuf), String> {
        let outputs = (0..OUTPUTS as u32).map(|id| Port { id, channels: 2 }).collect();
        let mut session = Session::with_layout(config.sample_rate, config.max_frames, Vec::new(), outputs)?;
        let mut policy = session.placement_policy();
        if policy.worker.is_empty() {
            policy.worker.clone_from(&config.worker);
        }
        (policy.chain, policy.share_samples) = (true, true);
        session.set_placement_policy(policy);
        session.use_own_assets();
        session.set_controllers(panel(), Vec::new())?;
        if !config.bundled_plugins.as_os_str().is_empty() {
            session.set_bundled_plugins(vec![config.bundled_plugins.clone()]);
        }
        let audio = session.take_audio().ok_or("the session has no audio side")?;
        let work = scratch();
        make_private_directory(&work).map_err(|e| format!("cannot create {}: {e}", work.display()))?;
        let (mut server, socket) = (LocalServer::new(), work.join("ui.sock"));
        if let Err(e) = server.listen(&socket) {
            eprintln!("oscairn plugin: no editor: {}: {e}", socket.display()); // the instance plays without one
        }
        let mut control = Control {
            session,
            shared,
            work,
            folders: 0,
            unopened: Arc::default(),
            changed: config.changed.take(),
            learned: BTreeMap::new(),
            named: BTreeMap::new(),
            touched: BTreeSet::new(),
            heard: 0,
            failures: 0,
            failed: BTreeMap::new(),
            libraries: BTreeMap::new(),
            server,
            began: Instant::now(),
            open: Default::default(),
            edited: config.edited.take(),
        };
        control.open = control.open_now();
        Ok((control, audio, socket))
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
                Err(RecvTimeoutError::Timeout) => quietly(|| self.tick()),
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if let Err(e) = done {
                eprintln!("oscairn plugin: {e}");
            }
        }
        drop(self.server);
        drop(self.session);
        let _ = std::fs::remove_dir_all(&self.work);
    }

    fn tick(&mut self) -> Result<(), String> {
        self.play();
        self.session.service()?;
        self.serve();
        self.follow();
        self.named = self.slots_now();
        let failures = oscairn_engine_core::worker_failures();
        if failures != std::mem::replace(&mut self.failures, failures) {
            let crashed = self.crashed();
            self.shared.status().0.crashed.extend(crashed);
        }
        Ok(())
    }
    /// The plugins whose worker failed since the last call.
    fn crashed(&mut self) -> Vec<String> {
        let now = self.session.worker_failures();
        let news = now.values().filter(|(n, f)| self.failed.get(&f.node).is_none_or(|before| n > before));
        let news = news.map(|(_, f)| format!("{}: {}", f.name, f.reason)).collect();
        self.failed = now.into_iter().map(|(node, (n, _))| (node, n)).collect();
        news
    }

    fn open_now(&self) -> (u64, String) {
        (self.session.opens(), self.session.performance_info().id)
    }
    /// The editor's requests answered, and what they changed taken as the DAW's plugin's: the Performance open, the project
    /// to be saved.
    fn serve(&mut self) {
        // The windows of plugins in this process; a worker runs its own.
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        oscairn_engine_core::run_window_events(-1, 0);
        let now = self.began.elapsed().as_nanos() as u64;
        // Around the poll alone: the DAW's automation, played at the tick, is an edit to the Session too. A Performance
        // opened may only be there after a later service.
        let before = (self.server.clients() != 0).then(|| self.session.changes());
        self.server.poll(&mut self.session, now); // may let one in
        let edited = before.is_some_and(|b| self.session.changes() != b);
        let open = self.open_now();
        if !edited && open == self.open {
            return;
        }
        self.unopened = Arc::default(); // what is open is worked on: a save is of it
        let was = std::mem::replace(&mut self.open, open);
        if was.0 != self.open.0 {
            self.opened_there(was.1 != self.open.1);
        } else if was.1 != self.open.1 {
            self.saved_there();
        }
        if let Some(edited) = &self.edited {
            edited();
        }
    }
    /// The editor opened a Performance, `another` or the same again: what `pick` does of it, its learned slots too.
    fn opened_there(&mut self, another: bool) {
        self.shared.bump_load_gen();
        let id = self.open.1.clone();
        if another {
            self.libraries.clear();
        }
        let folder = self.library().ok().and_then(|mut all| all.find(|i| i.id == id)).map(|i| i.path).unwrap_or_default();
        let mut now = self.ready(Performance { id: id.clone(), name: String::new() }, usize::MAX);
        now.absent = self.absent(&folder, true);
        self.crashed();
        let before = self.shared.status().0.performance.id.clone();
        let slots = std::mem::take(&mut self.named);
        self.switch_slots(before, slots, &id, None);
        self.heard = self.session.change_sequence(); // as in `load`
        let mut s = self.shared.status();
        // One the DAW asked for waits behind: its end is the one to tell.
        if s.1 == 0 { s.0 = now } else { s.0.performance = now.performance }
    }
    /// The editor saved what is open as a new Performance: it plays on, its learned slots with it, and the one it was keeps
    /// its own.
    fn saved_there(&mut self) {
        let slots = self.slots_now();
        let performance = Performance { id: self.open.1.clone(), name: self.session.performance_info().name };
        let mut s = self.shared.status();
        let before = std::mem::replace(&mut s.0.performance, performance).id;
        if s.1 == 0 && s.0.load != Load::Ready {
            (s.0.load, s.0.error) = (Load::Ready, String::new());
        }
        drop(s);
        if !slots.is_empty() {
            self.shared.slots().kept.insert(before, slots);
        }
    }

    /// What a load that opened `performance` found missing: right after it a failure is a plugin that is not here, or did
    /// not load; later ones (a worker that crashed) are the session's status, not this report. `notices`: those before it.
    fn ready(&self, performance: Performance, notices: usize) -> Status {
        let now = self.session.session_status();
        let mut s = Status { load: Load::Ready, performance, ..Status::default() };
        s.missing.extend(now.failures.iter().map(|f| format!("{}: {}", f.name, f.reason)));
        s.missing.extend(now.notices.into_iter().skip(notices));
        if s.performance.name.is_empty() {
            s.performance.name = self.session.performance_info().name;
        }
        s
    }

    /// The parameters the DAW moved since the last tick, played as their panel controls, and the learned ones.
    fn play(&mut self) {
        for (id, (moved, value)) in (0..).zip(self.shared.moved.iter().zip(&self.shared.values)).skip(UNIVERSAL) {
            if !moved.swap(false, AcqRel) {
                continue;
            }
            let Some(&node) = self.learned.get(&id) else { continue };
            let mut slots = self.shared.slots();
            let Some(slot) = slots.now.get_mut(&id) else { continue };
            // One that is not there now, as a plugin not installed, plays nothing.
            let (Ok(p), Ok(now)) = (self.session.find_parameter(node, slot.param), self.session.parameter(node, slot.param)) else { continue };
            let to = p.minimum + f64::from_bits(value.load(Relaxed)) * (p.maximum - p.minimum);
            let to = if p.flags & STEPPED != 0 { to.round() } else { to };
            slot.automated |= to != now;
            // As the panel's controls: played, not an edit to undo.
            if let Ok((false, _)) = self.session.apply_parameter(node, slot.param, to) {
                moved.store(true, Release); // its queue is full: at the next tick
            }
        }
        for ((moved, value), control) in self.shared.moved.iter().zip(&self.shared.values).zip(&PARAMETERS.controls) {
            if !moved.swap(false, AcqRel) {
                continue;
            }
            let value = f64::from_bits(value.load(Relaxed));
            if !control.is_empty() {
                self.session.controller_control(control, ControlInput { kind: ControlInputKind::Absolute, value });
            } else if let Some(scene) = (value.round() as usize).checked_sub(1).and_then(|n| self.session.scenes().get(n)).map(|s| s.id) {
                if let Err(e) = self.session.select_scene(scene) {
                    eprintln!("oscairn plugin: {e}");
                }
            }
        }
    }

    /// What the plugins' editors move: a control taken hold of takes the next free slot while learning, and a slot follows
    /// its control, so that the DAW shows it.
    // shortcut: an editor that reports no gestures (CLAP asks for them) is not learned from; a value alone may be a preset's or
    // the plugin's own doing.
    fn follow(&mut self) {
        if self.session.change_sequence() == self.heard {
            return;
        }
        let changes = self.session.changes_after(self.heard);
        self.heard = changes.latest;
        let mut news = false;
        for c in changes.events.iter().filter(|c| c.plugin) {
            let at = (c.node, c.param);
            match c.kind {
                ChangeKind::GestureBegin => {
                    self.touched.insert(at);
                    news |= self.assign(c.node, c.param);
                }
                ChangeKind::GestureEnd => _ = self.touched.remove(&at),
                ChangeKind::Value if self.touched.contains(&at) => news |= self.show(c.node, c.param, c.value),
                _ => {}
            }
        }
        if news {
            self.tell();
        }
    }
    fn tell(&self) {
        if let Some(changed) = &self.changed {
            changed();
        }
    }
    /// While learning, a parameter with no slot takes the next one free in every Performance, so that no lane of another's
    /// plays it; when all are taken, the next free in this one.
    fn assign(&mut self, node: u32, param: u32) -> bool {
        let (Ok(p), Some(name)) = (self.session.find_parameter(node, param), self.session.node_name(node)) else { return false };
        let mut slots = self.shared.slots();
        if !slots.learning || p.flags & AUTOMATABLE == 0 || self.learned.iter().any(|(id, n)| *n == node && slots.now.get(id).is_some_and(|l| l.param == param)) {
            return false;
        }
        let free = |id: &u32| !slots.now.contains_key(id);
        let mut ids = UNIVERSAL as u32..SLOTS as u32;
        let Some(id) = ids.clone().find(|id| free(id) && slots.kept.values().all(|k| !k.contains_key(id))).or_else(|| ids.find(free)) else { return false };
        slots.now.insert(id, Learned { node: name.to_owned(), param, name: p.name.to_string_lossy().into_owned(), automated: false });
        drop(slots);
        self.learned.insert(id, node);
        if let Ok(value) = self.session.parameter(node, param) {
            self.show(node, param, value);
        }
        true
    }
    /// The parameter's value as its slot's; whether it has one.
    fn show(&self, node: u32, param: u32, value: f64) -> bool {
        let slots = self.shared.slots();
        let Some(&id) = self.learned.iter().find(|(id, n)| **n == node && slots.now.get(id).is_some_and(|l| l.param == param)).map(|(id, _)| id) else { return false };
        let (Ok(p), Some(to)) = (self.session.find_parameter(node, param), self.shared.values.get(id as usize)) else { return false };
        let range = p.maximum - p.minimum;
        to.store(if range > 0.0 { ((value - p.minimum) / range).clamp(0.0, 1.0) } else { 0.0 }.to_bits(), Relaxed);
        true
    }
    /// The learned slots with their plugins' names as they are now.
    fn slots_now(&self) -> BTreeMap<u32, Learned> {
        let mut now = self.shared.slots().now.clone();
        for (id, node) in &self.learned {
            if let (Some(l), Some(name)) = (now.get_mut(id), self.session.node_name(*node)) {
                name.clone_into(&mut l.node);
            }
        }
        now
    }
    /// The Performance `id` is open: its learned slots in place of `before`'s, which wait for that to be selected again, or of
    /// all when a restored state brings `kept`.
    fn switch_slots(&mut self, before: String, slots: BTreeMap<u32, Learned>, id: &str, kept: Option<BTreeMap<String, BTreeMap<u32, Learned>>>) {
        let had = !slots.is_empty();
        let mut s = self.shared.slots();
        match kept {
            Some(kept) => s.kept = kept,
            None if had => _ = s.kept.insert(before, slots),
            None => {}
        }
        s.now = s.kept.remove(id).unwrap_or_default();
        self.learned = s.now.iter().filter_map(|(id, l)| Some((*id, self.session.node_id(&l.node)?))).collect();
        let play: Vec<_> = self.learned.iter().filter_map(|(id, node)| Some((*id, *node, s.now.get(id)?.param))).collect();
        let has = !s.now.is_empty();
        drop(s);
        self.touched.clear();
        for (id, node, param) in play {
            // What the DAW moved while the Performance loaded plays next, and is the slot's.
            if let (Some(false), Ok(value)) = (self.shared.moved.get(id as usize).map(|m| m.load(Acquire)), self.session.parameter(node, param)) {
                self.show(node, param, value);
            }
        }
        if had || has {
            self.tell();
        }
    }

    /// What the Performance in `folder` uses that is not here, a library with the version the project had.
    fn absent(&mut self, folder: &str, open: bool) -> Vec<Missing> {
        let mut absent = quietly(|| self.session.missing_in(folder, open)).unwrap_or_default(); // no Performance: the load says so
        for m in absent.iter_mut().filter(|m| m.kind == "library") {
            m.version = self.libraries.get(&m.id).cloned().unwrap_or_default();
        }
        absent
    }

    /// The load of the Performance in `folder`, and what it found missing. Whether it opened. `kept`: a restored state's learned slots.
    fn load(&mut self, performance: Performance, folder: &str, kept: Option<BTreeMap<String, BTreeMap<u32, Learned>>>, open: impl FnOnce(&mut Session) -> Result<(), String>) -> bool {
        let slots = self.slots_now();
        let notices = self.session.session_status().notices.len();
        let session = &mut self.session;
        if let Err(e) = quietly(|| open(session)) {
            let absent = self.absent(folder, false);
            self.shared.failed(e, absent);
            return false;
        }
        self.unopened = Arc::default();
        self.open = self.open_now();
        let mut s = self.ready(performance, notices);
        s.absent = self.absent(folder, true);
        self.crashed(); // a worker shared with another instance may have failed before
        let before = self.shared.status().0.performance.id.clone();
        self.switch_slots(before, slots, &s.performance.id, kept);
        self.shared.loaded(s);
        // The panel's controls find the new Performance's targets in a service: before `play`, or what the DAW moved during
        // the load would play nothing.
        if let Err(e) = quietly(|| self.session.service()) {
            eprintln!("oscairn plugin: {e}");
        }
        self.heard = self.session.change_sequence(); // what the plugins said as they loaded is no one's hand
        true
    }

    /// The library's Performances.
    fn library(&mut self) -> Result<impl Iterator<Item = LibraryItem>, String> {
        let query = LibraryQuery { kind: "performance".into(), limit: u32::MAX, ..LibraryQuery::default() };
        Ok(self.session.library_query(&query)?.items.into_iter().map(|i| i.item))
    }

    fn save(&mut self) -> Result<Vec<u8>, String> {
        if !self.unopened.is_empty() {
            return Ok(self.unopened.to_vec());
        }
        let mut state = State { performance: self.shared.status().0.performance.clone(), ..State::default() };
        state.values = (0..).zip(&self.shared.values).map(|(id, v)| (id, f64::from_bits(v.load(Relaxed)) as f32)).collect();
        state.learned.clone_from(&self.shared.slots().kept);
        let slots = self.slots_now();
        if !slots.is_empty() {
            state.learned.insert(state.performance.id.clone(), slots);
        }
        let folder = scratch();
        let saving = folder.join("performance"); // the save makes it: in the private folder
        let at = saving.to_string_lossy();
        let saved = quietly(|| {
            make_private_directory(&folder).map_err(|e| format!("cannot create {}: {e}", folder.display()))?;
            self.session.snapshot_performance(&at)?;
            self.libraries.extend(self.session.library_versions(&at)?); // one that is not here keeps the version it had
            state.libraries.clone_from(&self.libraries);
            state.read_files(&saving)
        });
        let _ = std::fs::remove_dir_all(&folder);
        saved.and_then(|()| state.pack())
    }

    fn restore(&mut self, state: State, bytes: Arc<[u8]>, prev_values: Box<[u64; SLOTS]>) {
        // Kept while the instance lives: a stand-in's saved state is read from it again at the next save, and the
        // Performance it replaces may ring out from its own.
        self.folders += 1;
        let folder = self.work.join(format!("state-{}", self.folders));
        let written = state.write_files(&folder);
        let prev_libraries = std::mem::replace(&mut self.libraries, state.libraries);
        let at = folder.to_string_lossy();
        let opened = match written {
            Ok(()) => self.load(state.performance, &at, Some(state.learned), |s| s.load_performance(&at, false)),
            Err(e) => {
                self.shared.failed(e, Vec::new());
                false
            }
        };
        if !opened {
            self.libraries = prev_libraries;
            for ((to, moved), bits) in self.shared.values.iter().zip(&self.shared.moved).zip(prev_values.iter().copied()) {
                if !moved.load(Acquire) {
                    to.store(bits, Relaxed);
                }
            }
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
    editor_socket: PathBuf,
    tasks: Option<Sender<Task>>,
    thread: Option<JoinHandle<()>>,
    audio: UnsafeCell<Option<Audio>>, // `process`'s alone until the drop
}
// SAFETY: `audio` is reached in `process`, `reset` and `set_transport` alone, whose caller makes one call at a time, and in the drop; the sender is
// only used through &self on the main thread and is Sync itself; the rest is.
unsafe impl Sync for Instance {}

impl Instance {
    /// Fails when the engine cannot start.
    pub fn new(mut config: Config) -> Result<Instance, String> {
        let shared = Arc::new(Shared {
            active: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            offline: AtomicBool::new(false),
            values: std::array::from_fn(|i| AtomicU64::new(PARAMETERS.parameters.get(i).map_or(0.0, |p| p.default).to_bits())),
            moved: std::array::from_fn(|_| AtomicBool::new(false)),
            load_gen: AtomicU64::new(0),
            status: Mutex::default(),
            slots: Mutex::default(),
        });
        let (tasks, queue) = channel::<Task>();
        let (started, starting) = sync_channel(1);
        let (max_frames, theirs) = (config.max_frames, shared.clone());
        let thread = std::thread::Builder::new()
            .name("oscairn control".into())
            .stack_size(8 << 20) // a main thread's, as the engine's control thread has: graphs and documents are read on it
            .spawn(move || match quietly(|| Control::new(&mut config, theirs)) {
                Ok((control, audio, socket)) => {
                    let _ = started.send(Ok((audio, socket)));
                    control.run(&queue);
                }
                Err(e) => {
                    let _ = started.send(Err(e));
                }
            })
            .map_err(|e| format!("cannot start the control thread: {e}"))?;
        let session = starting.recv().unwrap_or_else(|_| Err("the engine did not start".into()));
        let (session, editor_socket) = session?;
        let audio = Audio { session, events: [Event::default(); MAX_EVENTS], unheard: vec![0.0; CHANNELS * max_frames as usize] };
        Ok(Instance { shared, max_frames, editor_socket, tasks: Some(tasks), thread: Some(thread), audio: UnsafeCell::new(Some(audio)) })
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
        self.call_or_post(move |c| {
            c.session.set_sample_rate(sample_rate)?;
            c.shared.active.store(true, Release);
            Ok(())
        })
    }
    /// `f` on the control thread, waited for; behind a load only asked for, and what fails goes to stderr.
    fn call_or_post(&self, f: impl FnOnce(&mut Control) -> Result<(), String> + Send + 'static) -> Result<(), String> {
        if self.status().load != Load::Loading {
            return self.call(f);
        }
        self.post(move |c| {
            if let Err(e) = f(c) {
                eprintln!("oscairn plugin: {e}");
            }
        });
        Ok(())
    }

    pub fn deactivate(&self) {
        self.shared.active.store(false, Release);
        self.post(|c| c.shared.active.store(false, Release)); // after an activation still waiting behind a load
    }

    /// The DAW renders offline, faster or slower than real time, or in real time again (#301). Offline no voice is shed and
    /// nothing plays before it is there: each block waits for a load in progress, for what the DAW moved before it and for
    /// the plugins, however long they take. Returns when every plugin is told; while a load runs at once, and the blocks wait.
    pub fn set_offline(&self, offline: bool) -> Result<(), String> {
        self.shared.offline.store(offline, Release);
        self.call_or_post(move |c| c.session.set_offline(offline))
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

    /// Audio thread: no locks, no allocation, but offline (`set_offline`). `events` sorted by frame, frames within the block; `buses` left and right of the
    /// main out, then of each other out (`OUTPUTS`), written whole. The main one must be there; another that is not, or is null,
    /// is one the DAW does not take: what plays to it is not heard. False for a block it could not play (no frames or more than
    /// `max_frames`, no main bus, or not active), which then is silence where there is a bus to write, and for one a plugin missed
    /// (its worker late or crashed), where the others play.
    ///
    /// # Safety
    /// One call at a time, `set_transport`'s too, and none during the drop; each channel is null or holds `frames` writable samples,
    /// no other channel's.
    pub unsafe fn process(&self, buses: &[[*mut f32; 2]], frames: u32, events: &[MidiEvent]) -> bool {
        if self.shared.offline.load(Acquire) {
            if let Err(e) = self.call(Control::tick) {
                eprintln!("oscairn plugin: {e}");
            }
        }
        let main = buses.first().is_some_and(|b| b.iter().all(|c| !c.is_null()));
        // SAFETY: the caller's one call at a time.
        let audio = unsafe { &mut *self.audio.get() };
        let playing = self.shared.active.load(Acquire) && main && (1..=self.max_frames).contains(&frames);
        let (Some(Audio { session, events: played, unheard }), true) = (audio, playing) else {
            for channel in buses.iter().flatten().filter(|c| !c.is_null()) {
                // SAFETY: the caller's channel of `frames` samples.
                unsafe { std::slice::from_raw_parts_mut(*channel, frames as usize) }.fill(0.0);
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

    /// Where the control protocol is served for this instance's editor, by the control thread, while the instance lives. Its
    /// folder is this user's alone.
    pub fn editor_socket(&self) -> &std::path::Path {
        &self.editor_socket
    }

    pub fn parameters() -> &'static [Parameter] {
        &PARAMETERS.parameters
    }

    /// The parameter's name as it is now: a learned slot's says what it plays.
    pub fn parameter_name(&self, id: u32) -> Option<String> {
        let name = &Self::parameters().get(id as usize)?.name;
        Some(self.shared.slots().now.get(&id).map_or_else(|| name.clone(), |l| format!("Slot {}: {} {}", id + 1, l.node, l.name)))
    }

    /// Learning (#298): each control moved in a plugin's own editor takes the next free slot, until turned off.
    pub fn learn(&self, on: bool) {
        self.shared.slots().learning = on;
    }

    /// The learned slots of the Performance playing, by parameter ID.
    pub fn learned(&self) -> BTreeMap<u32, Learned> {
        self.shared.slots().now.clone()
    }

    /// The learned slots the DAW automates that picking this Performance would leave unassigned, by name: what to warn of
    /// before the pick (#299). They come back when the Performance playing is picked again.
    pub fn unassigned_by(&self, performance: &str) -> Vec<String> {
        if self.status().performance.id == performance {
            return Vec::new();
        }
        let slots = self.shared.slots();
        let there = slots.kept.get(performance);
        let left = |(id, l): &(&u32, &Learned)| l.automated && there.and_then(|t| t.get(id)).is_none_or(|t| (&t.node, t.param) != (&l.node, l.param));
        slots.now.iter().filter(left).map(|(id, l)| format!("Slot {}: {} {}", id + 1, l.node, l.name)).collect()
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
        self.call(|c| Ok(c.library()?.map(|i| Item { id: i.id, name: i.name, library: i.library, tags: i.tags }).collect()))
    }

    /// Loads it from the library; returns at once (`status`).
    pub fn pick(&self, id: &str) {
        self.shared.loading();
        let id = id.to_owned();
        self.post(move |c| {
            let folder = c.library().ok().and_then(|mut all| all.find(|i| i.id == id)).map(|i| i.path).unwrap_or_default();
            c.libraries.clear();
            c.load(Performance { id: id.clone(), name: String::new() }, &folder, None, |s| s.load_performance_from_library(&id, false));
        });
    }

    /// Monotonic load generation counter, incremented on every `pick`, `set_state`/`restore`, and editor open.
    pub fn load_generation(&self) -> u64 {
        self.shared.load_gen.load(Acquire)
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

    /// Collects what the project uses into one new file at `file`, an .olib library: the Performance as it is now with its
    /// plugins, samples and sounds, as the Library app installs it on another machine, where the project then opens (#300).
    /// Returns what was left out, in words. Waits for it to be written, which for many samples takes a while; an error for a
    /// file that is there already, and for a restore that did not open.
    pub fn collect(&self, file: &str) -> Result<Vec<String>, String> {
        let file = file.to_owned();
        self.call(move |c| {
            if !c.unopened.is_empty() {
                return Err("the project's Performance is not open, so there is nothing to collect".into());
            }
            quietly(|| c.session.export_performance(&file, false, &ExportSigning::default()))
        })
    }

    /// Loads a state as `pick` does, returning at once, and sets the parameters' values without playing them: the
    /// Performance holds what they did. An error for bytes that are not a state this build reads (nothing changes then).
    pub fn set_state(&self, bytes: &[u8]) -> Result<(), String> {
        let state = State::unpack(bytes)?;
        let mut prev_values = Box::new([0u64; SLOTS]);
        for (dst, src) in prev_values.iter_mut().zip(&self.shared.values) {
            *dst = src.load(Relaxed);
        }
        for ((p, to), moved) in Self::parameters().iter().zip(&self.shared.values).zip(&self.shared.moved) {
            moved.store(false, Relaxed);
            to.store(p.default.to_bits(), Relaxed);
        }
        for &(id, value) in &state.values {
            let (id, value) = (id as usize, f64::from(value));
            let (Some(p), Some(to)) = (Self::parameters().get(id), self.shared.values.get(id)) else { continue };
            to.store(if value.is_finite() { value.clamp(p.min, p.max) } else { p.default }.to_bits(), Relaxed);
        }
        self.shared.loading();
        let bytes: Arc<[u8]> = bytes.into();
        self.post(move |c| c.restore(state, bytes, prev_values));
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

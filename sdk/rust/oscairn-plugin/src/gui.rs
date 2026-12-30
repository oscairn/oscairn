// SPDX-License-Identifier: MIT
//! A plugin's own editor in another host's window: CLAP's GUI extension (`clap.gui`, RFC 0048 step 9).
//!
//! The crate answers every `clap.gui` call and checks what the host sends; the plugin gives an [`Editor`], the toolkit
//! side, from [`crate::MainThread::editor`], and says in [`crate::Plugin::GUI`] how it can show. The editor is
//! embedded in the window the host gives (Cocoa on macOS, Win32 on Windows, X11 on Linux), or, where it cannot be,
//! floats in a window of its own: on a Linux desktop with no X server to embed into (Wayland without Xwayland), or in
//! a host that asks for a floating window. Every call is the host's main thread's (CLAP).

use crate::{Block, Event, Host, MainThread, Note, Params};
use std::ffi::{c_void, CStr};
use std::io::{BufRead, BufReader, Read, Write};
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::ptr::NonNull;
use std::sync::atomic::{
    AtomicBool, AtomicI32, AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

/// The largest width or height the crate passes on or reports, in pixels; a host's larger or zero size is refused.
pub const MAX_SIDE: u32 = 16384;

/// How a plugin's editor can show ([`crate::Plugin::GUI`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gui {
    /// In the host's window, through [`Editor::attach`].
    pub embedded: bool,
    /// In a window the editor opens itself, when shown.
    pub floating: bool,
}

impl Gui {
    /// No editor: `clap.gui` is not offered.
    pub const NONE: Gui = Gui { embedded: false, floating: false };
    /// Embedded where the system allows, floating where it does not.
    pub const ANY: Gui = Gui { embedded: true, floating: true };
}

/// The host's window an embedded editor goes into, never null.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parent {
    /// macOS: an `NSView*`.
    Cocoa(NonNull<c_void>),
    /// Windows: an `HWND`.
    Win32(NonNull<c_void>),
    /// Linux: an X11 window's id.
    X11(NonZeroU64),
}

/// How the editor may be resized, with [`Editor::hints`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hints {
    pub horizontal: bool,
    pub vertical: bool,
    /// Width to height, kept when resized; None: any.
    pub aspect: Option<(u32, u32)>,
    /// Width and height, inclusive; the crate keeps them within 1 to [`MAX_SIDE`].
    pub min: (u32, u32),
    pub max: (u32, u32),
}

/// A plugin's editor, made by [`crate::MainThread::editor`] for one `clap.gui` create and dropped at its destroy (or
/// the plugin's, if the host never calls it), which must close every window and process it opened. Called on the
/// host's main thread only, one call at a time; it should not call [`crate::Host`]'s GUI requests from inside one of
/// these calls (a host that answers them at once is then refused). A panic drops the editor: the host's later calls
/// fail until it creates another.
pub trait Editor {
    /// The current size in pixels.
    fn size(&self) -> (u32, u32);
    /// How it may be resized; None: a fixed size (the default).
    fn hints(&self) -> Option<Hints> {
        None
    }
    /// Resize to this size, already fitted to [`Editor::hints`]; false if it could not.
    fn set_size(&mut self, _width: u32, _height: u32) -> bool {
        false
    }
    /// The host's scale (2.0 is 200 %), on systems that do not give it in logical pixels; false to work it out alone.
    fn set_scale(&mut self, _scale: f64) -> bool {
        false
    }
    /// Embed into the host's window (an embedded editor only, at most once). Err with the reason, logged to the host.
    fn attach(&mut self, parent: Parent) -> Result<(), String>;
    /// Show or hide the editor; false if it could not.
    fn show(&mut self, visible: bool) -> bool;
    /// The host's title for a floating window.
    fn set_title(&mut self, _title: &str) {}
}

/// The window API this system embeds into.
pub(crate) const NATIVE: &CStr = if cfg!(target_os = "macos") {
    clap_sys::ext::gui::CLAP_WINDOW_API_COCOA
} else if cfg!(target_os = "windows") {
    clap_sys::ext::gui::CLAP_WINDOW_API_WIN32
} else {
    clap_sys::ext::gui::CLAP_WINDOW_API_X11
};

/// Whether the Linux desktop has the display variable `name` (an X server, or a Wayland compositor).
fn display(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

/// Whether the native API can be used now: always on macOS and Windows, with an X server on Linux.
fn native_here() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows")) || display("DISPLAY")
}

/// Whether `gui` can show with `api` (None: the host left it to the plugin, allowed for a floating window only).
pub(crate) fn supported(gui: Gui, api: Option<&CStr>, floating: bool) -> bool {
    let wayland = cfg!(not(any(target_os = "macos", target_os = "windows"))) && display("WAYLAND_DISPLAY");
    match (floating, api) {
        (false, Some(api)) => gui.embedded && api == NATIVE && native_here(),
        (false, None) => false,
        (true, None) => gui.floating && (native_here() || wayland),
        (true, Some(api)) => gui.floating && ((api == NATIVE && native_here()) || (wayland && api == clap_sys::ext::gui::CLAP_WINDOW_API_WAYLAND)),
    }
}

/// The API and mode the plugin would choose: embedded when it can be, else floating, else None.
pub(crate) fn preferred(gui: Gui) -> Option<(&'static CStr, bool)> {
    if supported(gui, Some(NATIVE), false) {
        Some((NATIVE, false))
    } else if supported(gui, Some(NATIVE), true) {
        Some((NATIVE, true))
    } else {
        supported(gui, None, true).then_some((clap_sys::ext::gui::CLAP_WINDOW_API_WAYLAND, true))
    }
}

/// The resize hints the crate reports: `hints` with its bounds within 1 to [`MAX_SIDE`] and min no more than max.
pub(crate) fn bounded(hints: Hints) -> Hints {
    let side = |v: u32| v.clamp(1, MAX_SIDE);
    let min = (side(hints.min.0), side(hints.min.1));
    let max = (side(hints.max.0).max(min.0), side(hints.max.1).max(min.1));
    Hints { aspect: hints.aspect.filter(|&(w, h)| w > 0 && h > 0), min, max, ..hints }
}

/// The size nearest `want` that `hints` allows, from the current size `now`: an axis that cannot resize keeps its
/// side, each side within the bounds, and the height follows the width where the aspect is kept.
pub(crate) fn fit(hints: Hints, now: (u32, u32), want: (u32, u32)) -> (u32, u32) {
    let h = bounded(hints);
    let mut w = if h.horizontal { want.0 } else { now.0 }.clamp(h.min.0, h.max.0);
    let mut ht = if h.vertical { want.1 } else { now.1 }.clamp(h.min.1, h.max.1);
    if let Some((aw, ah)) = h.aspect {
        let scale = |v: u32, num: u32, den: u32| {
            ((u64::from(v) * u64::from(num) + u64::from(den) / 2) / u64::from(den)).min(u64::from(MAX_SIDE)) as u32
        };
        let raw_ht = scale(w, ah, aw);
        ht = raw_ht.clamp(h.min.1, h.max.1);
        if ht != raw_ht {
            // Recompute width only when height hit a bound, then re-derive height so fit() is idempotent.
            w = scale(ht, aw, ah).clamp(h.min.0, h.max.0);
            ht = scale(w, ah, aw).clamp(h.min.1, h.max.1);
        }
    }
    (w, ht)
}

/// One parameter's edits from the editor that the host has not been told yet.
#[derive(Default)]
struct Edit {
    value: AtomicBool, // a new value
    held: AtomicBool,  // the person holds it (between a gesture's begin and end)
    began: AtomicBool, // a gesture began, kept until told: one begun and ended between two blocks is told too
    told: AtomicBool,  // the host was told the gesture began
}

/// The editor's edits waiting for the host, one set of flags a parameter in the table's order: the editor's threads
/// write them and the audio thread (or a flush) reads them, with no lock and no allocation.
pub(crate) struct Edits {
    any: AtomicBool,
    closed: AtomicBool,
    slots: Box<[Edit]>,
}

impl Edits {
    pub(crate) fn new(params: usize) -> Edits {
        Edits { any: AtomicBool::new(false), closed: AtomicBool::new(false), slots: (0..params).map(|_| Edit::default()).collect() }
    }

    /// Tells the host every edit since the last call at the block's start: a gesture's begin, the latest value, its
    /// end. What the host's queue refuses waits for the next block. Each flag is taken by a swap, so a host that
    /// processes and flushes at once still gets each event once.
    pub(crate) fn tell(&self, block: &mut Block) {
        if !self.any.swap(false, Acquire) {
            return;
        }
        let mut left = false;
        for (i, slot) in self.slots.iter().enumerate() {
            let Some(p) = block.params.table().get(i) else { break };
            let began = slot.began.swap(false, Acquire);
            let held = slot.held.load(Acquire);
            if (held || began) && !slot.told.swap(true, Relaxed) && !block.gesture(p.id, true, 0) {
                slot.told.store(false, Relaxed);
                slot.began.fetch_or(began, Relaxed);
                left = true;
                continue; // the value waits for its gesture
            }
            if slot.value.swap(false, Acquire) && !block.send(&Event::Param { id: p.id, value: block.params.at(i), note: Note::ANY }, 0) {
                slot.value.store(true, Relaxed);
                left = true;
            }
            if !held && slot.told.swap(false, Relaxed) && !block.gesture(p.id, false, 0) {
                slot.told.store(true, Relaxed);
                left = true;
            }
        }
        if left {
            self.any.store(true, Release);
        }
    }

    /// Clears every open gesture so the host receives `CLAP_EVENT_PARAM_GESTURE_END` when the editor exits or hides.
    pub(crate) fn end_gestures(&self) -> bool {
        let mut any = false;
        for slot in &self.slots {
            if slot.held.swap(false, Release) || slot.told.load(Relaxed) {
                any = true;
            }
        }
        if any {
            self.any.store(true, Release);
        }
        any
    }

    /// Whether a floating editor's window closed by itself since the last call (the host is then told, on its main
    /// thread).
    pub(crate) fn closed(&self) -> bool {
        self.closed.swap(false, Relaxed)
    }
}

/// Read-only performance input snapshot for an editor (`oscairn.performance`, RFC 0048 step 7a):
/// held keys, last note event, wheels, pedals, and transport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Performance {
    /// Bitmask of held MIDI keys 0..=63.
    pub held_lo: u64,
    /// Bitmask of held MIDI keys 64..=127.
    pub held_hi: u64,
    /// Most recent note event `(key, velocity 0..=127, on)`, or None if no note has played.
    pub last_note: Option<(u8, u8, bool)>,
    /// Pitch bend 0..=16383, or None until moved.
    pub pitch_bend: Option<u16>,
    /// Mod wheel (CC 1) 0..=127, or None until moved.
    pub mod_wheel: Option<u8>,
    /// Sustain pedal (CC 64) 0..=127, or None until moved.
    pub sustain: Option<u8>,
    /// Sostenuto pedal (CC 66) 0..=127, or None until moved.
    pub sostenuto: Option<u8>,
    /// Soft pedal (CC 67) 0..=127, or None until moved.
    pub soft: Option<u8>,
    /// Expression pedal (CC 11) 0..=127, or None until moved.
    pub expression: Option<u8>,
    /// Foot controller (CC 4) 0..=127, or None until moved.
    pub foot: Option<u8>,
    pub playing: bool,
    pub tempo: f64,
    pub beat: f64,
}

impl Performance {
    /// Whether MIDI `key` (0..=127) is currently held.
    pub fn is_held(&self, key: u8) -> bool {
        if key < 64 {
            self.held_lo >> key & 1 != 0
        } else if key < 128 {
            self.held_hi >> (key - 64) & 1 != 0
        } else {
            false
        }
    }
}

/// Lock-free, allocation-free tap updated on the audio thread and read by the UI thread.
pub(crate) struct PerformanceTap {
    held: [AtomicU64; 2],
    last_note: AtomicU32, // u32::MAX when none, else (on << 16) | (vel << 8) | key
    pitch_bend: AtomicI32,
    ccs: [AtomicI32; 6], // mod(1), sustain(64), sostenuto(66), soft(67), expression(11), foot(4)
    playing: AtomicBool,
    tempo: AtomicU64,
    beat: AtomicU64,
}

impl PerformanceTap {
    pub(crate) fn new() -> PerformanceTap {
        PerformanceTap {
            held: [AtomicU64::new(0), AtomicU64::new(0)],
            last_note: AtomicU32::new(u32::MAX),
            pitch_bend: AtomicI32::new(-1),
            ccs: [const { AtomicI32::new(-1) }; 6],
            playing: AtomicBool::new(false),
            tempo: AtomicU64::new(120.0_f64.to_bits()),
            beat: AtomicU64::new(0.0_f64.to_bits()),
        }
    }

    /// Clears all held-key bits (lock-free, allocation-free), called on CLAP `deactivate` and `reset`.
    pub(crate) fn clear_held(&self) {
        self.held[0].store(0, Relaxed);
        self.held[1].store(0, Relaxed);
    }

    fn set_key(&self, key: u8, on: bool, velocity: u8) {
        let word = usize::from(key >= 64);
        let bit = 1u64 << (key & 63);
        if on {
            self.held[word].fetch_or(bit, Relaxed);
        } else {
            self.held[word].fetch_and(!bit, Relaxed);
        }
        self.last_note.store(u32::from(on) << 16 | u32::from(velocity & 127) << 8 | u32::from(key & 127), Relaxed);
    }

    /// Audio thread: records a decoded event using atomics only (no lock, no allocation).
    pub(crate) fn record_event(&self, event: &Event) {
        match *event {
            Event::NoteOn { note, velocity } if (0..128).contains(&note.key) => {
                let vel = if velocity.is_finite() { (velocity.clamp(0.0, 1.0) * 127.0).round() as u8 } else { 0 };
                self.set_key(note.key as u8, true, vel);
            }
            Event::NoteOff { note, velocity, .. } if (0..128).contains(&note.key) => {
                let vel = if velocity.is_finite() { (velocity.clamp(0.0, 1.0) * 127.0).round() as u8 } else { 0 };
                self.set_key(note.key as u8, false, vel);
            }
            Event::Choke(note) => {
                if (0..128).contains(&note.key) {
                    self.set_key(note.key as u8, false, 0);
                } else {
                    self.held[0].store(0, Relaxed);
                    self.held[1].store(0, Relaxed);
                }
            }
            Event::Midi { data: [status, a, b], .. } => {
                let (a, b) = (a & 127, b & 127);
                match status & 0xf0 {
                    0xb0 => match a {
                        1 => self.ccs[0].store(i32::from(b), Relaxed),
                        64 => self.ccs[1].store(i32::from(b), Relaxed),
                        66 => self.ccs[2].store(i32::from(b), Relaxed),
                        67 => self.ccs[3].store(i32::from(b), Relaxed),
                        11 => self.ccs[4].store(i32::from(b), Relaxed),
                        4 => self.ccs[5].store(i32::from(b), Relaxed),
                        120 | 123 => {
                            self.held[0].store(0, Relaxed);
                            self.held[1].store(0, Relaxed);
                        }
                        _ => {}
                    },
                    0xe0 => self.pitch_bend.store(i32::from(a) | i32::from(b) << 7, Relaxed),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Audio thread: records transport state using atomics only (no lock, no allocation).
    pub(crate) fn record_transport(&self, t: &clap_sys::events::clap_event_transport) {
        use clap_sys::events::{CLAP_TRANSPORT_HAS_BEATS_TIMELINE, CLAP_TRANSPORT_HAS_TEMPO, CLAP_TRANSPORT_IS_PLAYING};
        use clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR;
        self.playing.store(t.flags & CLAP_TRANSPORT_IS_PLAYING != 0, Relaxed);
        if t.flags & CLAP_TRANSPORT_HAS_TEMPO != 0 && t.tempo.is_finite() && t.tempo > 0.0 {
            self.tempo.store(t.tempo.to_bits(), Relaxed);
        }
        if t.flags & CLAP_TRANSPORT_HAS_BEATS_TIMELINE != 0 {
            let beat = t.song_pos_beats as f64 / CLAP_BEATTIME_FACTOR as f64;
            if beat.is_finite() {
                self.beat.store(beat.to_bits(), Relaxed);
            }
        }
    }

    pub(crate) fn snapshot(&self) -> Performance {
        let opt7 = |v: i32| (0..128).contains(&v).then_some(v as u8);
        let opt14 = |v: i32| (0..=16383).contains(&v).then_some(v as u16);
        let last = self.last_note.load(Relaxed);
        let last_note = (last != u32::MAX).then_some(((last & 127) as u8, ((last >> 8) & 127) as u8, (last >> 16) & 1 != 0));
        Performance {
            held_lo: self.held[0].load(Relaxed),
            held_hi: self.held[1].load(Relaxed),
            last_note,
            pitch_bend: opt14(self.pitch_bend.load(Relaxed)),
            mod_wheel: opt7(self.ccs[0].load(Relaxed)),
            sustain: opt7(self.ccs[1].load(Relaxed)),
            sostenuto: opt7(self.ccs[2].load(Relaxed)),
            soft: opt7(self.ccs[3].load(Relaxed)),
            expression: opt7(self.ccs[4].load(Relaxed)),
            foot: opt7(self.ccs[5].load(Relaxed)),
            playing: self.playing.load(Relaxed),
            tempo: f64::from_bits(self.tempo.load(Relaxed)),
            beat: f64::from_bits(self.beat.load(Relaxed)),
        }
    }
}

/// What an editor edits: this instance's parameters, told to the host as the plugin's own changes (CLAP's parameter
/// values and gestures from the plugin), with their texts. Given to [`crate::MainThread::editor`]; any thread may
/// use it while the editor lives, but not after it is dropped.
#[derive(Clone)]
pub struct Controls {
    pub(crate) params: Arc<Params>,
    pub(crate) edits: Arc<Edits>,
    pub(crate) perf: Arc<PerformanceTap>,
    pub(crate) host: Host,
    pub(crate) main: Option<Arc<dyn MainThread>>,
    pub(crate) text: fn(Option<&dyn MainThread>, u32, f64) -> Option<String>,
}

impl Controls {
    /// The parameters' current values, as the plugin plays them.
    pub fn params(&self) -> &Params {
        &self.params
    }
    /// The person set parameter `id` to `value` (plain, not normalized): stored at once, as [`Params::set`] does, and
    /// told to the host at its next block or flush. False for an id the table does not have, a read-only parameter, or
    /// a value not finite.
    pub fn edit(&self, id: u32, value: f64) -> bool {
        let Some(i) = self.params.index(id).filter(|_| value.is_finite()) else { return false };
        if self.params.table().get(i).is_none_or(|p| p.flags & clap_sys::ext::params::CLAP_PARAM_IS_READONLY != 0) {
            return false;
        }
        let Some(slot) = self.edits.slots.get(i) else { return false };
        self.params.set(id, value);
        slot.value.store(true, Release);
        self.edits.any.store(true, Release);
        self.host.request_flush();
        true
    }
    /// The person began (or ended) holding parameter `id`; the host hears it with the values between. False for an
    /// id the table does not have or a read-only parameter.
    pub fn gesture(&self, id: u32, begin: bool) -> bool {
        let Some(i) = self.params.index(id) else { return false };
        if self.params.table().get(i).is_none_or(|p| p.flags & clap_sys::ext::params::CLAP_PARAM_IS_READONLY != 0) {
            return false;
        }
        let Some(slot) = self.edits.slots.get(i) else { return false };
        if begin {
            slot.began.store(true, Release);
        }
        slot.held.store(begin, Release);
        self.edits.any.store(true, Release);
        self.host.request_flush();
        true
    }
    /// Ends every open gesture and asks the host to flush so no gesture stays stuck open after teardown.
    pub(crate) fn end_gestures(&self) {
        if self.edits.end_gestures() {
            self.host.request_flush();
        }
    }
    /// The plugin's text for parameter `id` at `value`: [`crate::MainThread::value_to_text`]'s, else
    /// [`crate::Plugin::value_to_text`]'s. None when refused or the plugin panicked.
    pub fn text(&self, id: u32, value: f64) -> Option<String> {
        let (text, main) = (self.text, self.main.as_deref());
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| text(main, id, value))).ok().flatten()
    }
    /// A floating editor's window was closed by the person: the host is told on its main thread
    /// (`clap_host_gui.closed`, not destroyed), and may show the editor again.
    pub fn closed(&self) {
        self.edits.closed.store(true, Relaxed);
        self.host.request_callback();
    }
    /// Read-only snapshot of the performance input this instance has received (notes, wheels, pedals, transport).
    pub fn performance(&self) -> Performance {
        self.perf.snapshot()
    }
}

/// The size a [`Module`] reports: its window is its own, so the host only reads it.
pub const MODULE_SIZE: (u32, u32) = (640, 400);
/// The longest line read from a module; a longer one ends it.
const MODULE_LINE: u64 = 4096;
/// How often a module is sent the values that changed (the host's automation, a state load).
const MODULE_POLL: Duration = Duration::from_millis(33);
/// The most lines of the module's, and to it, waiting at once; past it, the module waits (its lines) or lines are
/// dropped (to it: values are sent again when they change).
const MODULE_QUEUE: usize = 256;

/// A plugin UI built from the Oscairn elements (`sdk/elements`, RFC 0048 step 5) as the editor: the module's program
/// runs as a process of its own, `<program> --stdio`, in a floating window, bound to this instance's parameters over
/// its standard input and output. Shown, it is started (again, if its window was closed); hidden or dropped, it is
/// ended. Offer it with `Gui { embedded: false, floating: true }`.
///
/// The wire, one line each way, numbers as Rust prints and parses an `f64`: the module asks `list` (answered with a
/// `param <id> <min> <max> <0|1 stepped> <name>` line a parameter, then `end`), `get <id>...` (a `value <id> <value>`
/// each), `set <id> <value>` (stored, then its `value`), `gesture <id> <0|1>` and `text <id> <value>` (`text <id>
/// <text>`); `value` lines also come when a value changes, and `title <text>` when the host suggests a window title. A
/// line that is not one of these is passed over; one longer than 4096 bytes ends the module. What it writes to its
/// standard error goes to the host's log.
pub struct Module {
    program: PathBuf,
    controls: Controls,
    size: (u32, u32),
    title: Option<String>,
    running: Option<Running>,
}

struct Running {
    child: Arc<Mutex<Child>>,
    stop: Arc<AtomicBool>,
    to_tx: SyncSender<String>,
    serve: JoinHandle<()>,
}

/// A line from the module's process: of its output, or of its standard error; or its output's end.
enum From {
    Out(String),
    Err(String),
    End,
}

impl Module {
    pub fn new(program: impl Into<PathBuf>, controls: Controls) -> Module {
        Module { program: program.into(), controls, size: MODULE_SIZE, title: None, running: None }
    }

    /// Sets the preferred size reported by [`Editor::size`] (clamped to `1..=MAX_SIDE` by the FFI layer).
    pub fn with_size(mut self, width: u32, height: u32) -> Module {
        self.size = (width, height);
        self
    }

    fn start(&mut self) -> Result<(), String> {
        self.controls.edits.closed.store(false, Relaxed);
        let (stdin_cfg, stdin_write) = module_stdin()?;
        let mut child = Command::new(&self.program)
            .arg("--stdio")
            .stdin(stdin_cfg)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", self.program.display()))?;
        let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the module's pipes were not made".into());
        };
        let (from_tx, from_rx) = sync_channel(MODULE_QUEUE);
        let (to_tx, to_rx) = sync_channel::<String>(MODULE_QUEUE);
        if let Some(title) = self.title.as_deref() {
            let _ = to_tx.try_send(format!("title {title}\n"));
        }
        let (stop, controls) = (Arc::new(AtomicBool::new(false)), self.controls.clone());
        let child = Arc::new(Mutex::new(child));
        let (s, c, serve_tx) = (stop.clone(), child.clone(), to_tx.clone());
        let started = (|| {
            // These three touch nothing of the plugin's, so they may outlive it (a module whose children keep its pipes).
            std::thread::Builder::new().name("oscairn-module-out".into()).spawn(read_lines(out, From::Out, from_tx.clone(), true))?;
            std::thread::Builder::new().name("oscairn-module-err".into()).spawn(read_lines(err, From::Err, from_tx, false))?;
            let mut stdin_write = stdin_write;
            std::thread::Builder::new().name("oscairn-module-in".into()).spawn(move || {
                while let Ok(line) = to_rx.recv() {
                    if !write_stdin_nosigpipe(&mut stdin_write, line.as_bytes()) {
                        return;
                    }
                }
            })?;
            std::thread::Builder::new().name("oscairn-module".into()).spawn(move || {
                serve(&controls, &from_rx, &serve_tx, &s);
                end(&c);
                controls.end_gestures();
                if !s.load(Relaxed) {
                    controls.closed();
                }
            })
        })();
        match started {
            Ok(serve) => {
                self.running = Some(Running { child, stop, to_tx, serve });
                Ok(())
            }
            Err(e) => {
                stop.store(true, Relaxed);
                end(&child);
                Err(format!("cannot start the module's threads: {e}"))
            }
        }
    }

    fn stop(&mut self) {
        if let Some(r) = self.running.take() {
            r.stop.store(true, Relaxed);
            end(&r.child);
            let _ = r.serve.join();
        }
        self.controls.edits.closed.store(false, Relaxed);
        self.controls.end_gestures();
    }
}

#[cfg(unix)]
type ModuleStdin = std::os::unix::net::UnixStream;
#[cfg(not(unix))]
type ModuleStdin = std::io::PipeWriter;

/// Creates the child's stdin channel without holding a duplicate read end open (so killing a stalled child
/// immediately unblocks the writer with EPIPE/BrokenPipe instead of deadlocking) and without raising SIGPIPE.
#[cfg(unix)]
fn module_stdin() -> Result<(Stdio, ModuleStdin), String> {
    use std::os::fd::OwnedFd;
    let (parent, child) = std::os::unix::net::UnixStream::pair().map_err(|e| e.to_string())?;
    #[cfg(target_vendor = "apple")]
    {
        use std::os::fd::AsRawFd;
        const SOL_SOCKET: i32 = 0xffff;
        const SO_NOSIGPIPE: i32 = 0x1022;
        extern "C" {
            fn setsockopt(s: i32, level: i32, name: i32, val: *const std::ffi::c_void, len: u32) -> i32;
        }
        let one: i32 = 1;
        // SAFETY: valid owned UnixStream fd and stack-allocated i32 option value of size 4.
        unsafe {
            setsockopt(parent.as_raw_fd(), SOL_SOCKET, SO_NOSIGPIPE, (&one as *const i32).cast(), 4);
        }
    }
    Ok((Stdio::from(OwnedFd::from(child)), parent))
}

#[cfg(not(unix))]
fn module_stdin() -> Result<(Stdio, ModuleStdin), String> {
    let (read, write) = std::io::pipe().map_err(|e| e.to_string())?;
    Ok((Stdio::from(read), write))
}

#[cfg(target_os = "linux")]
fn write_stdin_nosigpipe(stream: &mut ModuleStdin, mut bytes: &[u8]) -> bool {
    use std::os::fd::AsRawFd;
    const MSG_NOSIGNAL: i32 = 0x4000;
    extern "C" {
        fn send(s: i32, buf: *const std::ffi::c_void, len: usize, flags: i32) -> isize;
    }
    let fd = stream.as_raw_fd();
    while !bytes.is_empty() {
        // SAFETY: valid owned UnixStream fd and slice pointer/len for the duration of the syscall.
        let n = unsafe { send(fd, bytes.as_ptr().cast(), bytes.len(), MSG_NOSIGNAL) };
        if n > 0 {
            bytes = &bytes[n as usize..];
        } else if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        } else {
            return false;
        }
    }
    true
}

#[cfg(not(target_os = "linux"))]
fn write_stdin_nosigpipe(stream: &mut ModuleStdin, bytes: &[u8]) -> bool {
    stream.write_all(bytes).is_ok()
}

impl Editor for Module {
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn attach(&mut self, _: Parent) -> Result<(), String> {
        Err("a UI module's window floats".into())
    }
    fn show(&mut self, visible: bool) -> bool {
        if !visible {
            self.stop();
            return true;
        }
        if let Some(r) = self.running.as_ref() {
            if matches!(r.child.lock().unwrap_or_else(PoisonError::into_inner).try_wait(), Ok(None)) {
                return true;
            }
            self.stop(); // closed or gone: started again
        }
        match self.start() {
            Ok(()) => true,
            Err(e) => {
                self.controls.host.log(clap_sys::ext::log::CLAP_LOG_ERROR, &e);
                false
            }
        }
    }
    fn set_title(&mut self, title: &str) {
        let clean = one_line(title, 256);
        if let Some(r) = self.running.as_ref() {
            let _ = r.to_tx.try_send(format!("title {clean}\n"));
        }
        self.title = if clean.is_empty() { None } else { Some(clean) };
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Ends the module's process (a kill, then its exit status taken).
fn end(child: &Mutex<Child>) {
    let mut child = child.lock().unwrap_or_else(PoisonError::into_inner);
    let _ = child.kill();
    let _ = child.wait();
}

/// A thread's body: each line of `pipe`, up to [`MODULE_LINE`], to `tx`, until the pipe ends or a line is too long;
/// then [`From::End`] if `last`.
fn read_lines(pipe: impl Read + Send + 'static, wrap: fn(String) -> From, tx: SyncSender<From>, last: bool) -> impl FnOnce() + Send + 'static {
    move || {
        let mut pipe = BufReader::new(pipe);
        loop {
            let mut line = Vec::new();
            match pipe.by_ref().take(MODULE_LINE).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.last() != Some(&b'\n') => break, // too long, or cut by the module's exit
                Ok(_) => {}
            }
            if tx.send(wrap(String::from_utf8_lossy(&line).trim_end().to_owned())).is_err() {
                return;
            }
        }
        if last {
            let _ = tx.send(From::End);
        }
    }
}

/// The module's session, on a thread of its own until `stop` or the module's output ends (its window closed, or a line
/// too long). Answers each line and sends the values that changed; never waits on the module.
fn serve(controls: &Controls, from: &Receiver<From>, to: &SyncSender<String>, stop: &AtomicBool) {
    let mut seen: Vec<Option<u64>> = vec![None; controls.params.table().len()];
    let mut answer = String::new();
    while !stop.load(Relaxed) {
        match from.recv_timeout(MODULE_POLL) {
            Ok(From::Out(line)) => {
                answer.clear();
                let updated = respond(controls, &line, &mut answer);
                if !answer.is_empty() && to.try_send(std::mem::take(&mut answer)).is_ok() {
                    if let Some((i, bits)) = updated {
                        if let Some(slot) = seen.get_mut(i) {
                            *slot = Some(bits);
                        }
                    }
                }
            }
            Ok(From::Err(line)) => controls.host.log(clap_sys::ext::log::CLAP_LOG_INFO, &line),
            Err(RecvTimeoutError::Timeout) => {}
            Ok(From::End) | Err(RecvTimeoutError::Disconnected) => return,
        }
        // The values the module has not seen: sent until it takes them.
        let mut changed = String::new();
        for (i, (p, seen)) in controls.params.table().iter().zip(seen.iter_mut()).enumerate() {
            let v = controls.params.at(i);
            if *seen != Some(v.to_bits()) {
                changed += &format!("value {} {v}\n", p.id);
                *seen = Some(v.to_bits());
            }
        }
        if !changed.is_empty() && to.try_send(changed).is_err() {
            seen.fill(None);
        }
    }
}

/// One line of text with no line breaks, at most `max` characters.
fn one_line(text: &str, max: usize) -> String {
    text.chars().take(max).map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Writes the answer to the module's `line` to `out` (nothing for a line that is not a request).
/// Returns `(index, bits)` when a `"set"` already emitted the parameter's latest value, so the caller can mark it seen.
pub(crate) fn respond(controls: &Controls, line: &str, out: &mut String) -> Option<(usize, u64)> {
    let mut words = line.split_ascii_whitespace();
    let id = |w: Option<&str>| w.and_then(|w| w.parse::<u32>().ok()).filter(|id| controls.params.index(*id).is_some());
    let number = |w: Option<&str>| w.and_then(|w| w.parse::<f64>().ok()).filter(|v| v.is_finite());
    let value = |out: &mut String, id: u32| *out += &format!("value {id} {}\n", controls.params.get(id));
    match words.next() {
        Some("list") => {
            for p in controls.params.table() {
                *out += &format!("param {} {} {} {} {}\n", p.id, p.min, p.max, u8::from(p.is_stepped()), one_line(p.name, 256));
            }
            *out += "end\n";
        }
        Some("get") => words.take(controls.params.table().len()).filter_map(|w| id(Some(w))).for_each(|id| value(out, id)),
        Some("set") => {
            if let (Some(id), Some(v)) = (id(words.next()), number(words.next())) {
                controls.edit(id, v);
                let now = controls.params.get(id);
                *out += &format!("value {id} {now}\n");
                return controls.params.index(id).map(|i| (i, now.to_bits()));
            }
        }
        Some("gesture") => {
            if let (Some(id), Some(begin @ ("0" | "1"))) = (id(words.next()), words.next()) {
                controls.gesture(id, begin == "1");
            }
        }
        Some("text") => {
            if let (Some(id), Some(v)) = (id(words.next()), number(words.next())) {
                if let Some(text) = controls.text(id, v) {
                    *out += &format!("text {id} {}\n", one_line(&text, 256));
                }
            }
        }
        Some("performance") => {
            let p = controls.performance();
            let opt = |v: Option<u8>| v.map_or(-1, i32::from);
            let bend = p.pitch_bend.map_or(-1, i32::from);
            let (last_key, last_vel, last_on) = p.last_note.map_or((-1, 0, 0), |(k, v, on)| (i32::from(k), v, u8::from(on)));
            *out += &format!(
                "perf {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}\n",
                p.held_lo,
                p.held_hi,
                bend,
                opt(p.mod_wheel),
                opt(p.sustain),
                opt(p.sostenuto),
                opt(p.soft),
                opt(p.expression),
                opt(p.foot),
                u8::from(p.playing),
                p.tempo,
                p.beat,
                last_key,
                last_vel,
                last_on,
            );
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const FREE: Hints = Hints { horizontal: true, vertical: true, aspect: None, min: (100, 50), max: (2000, 1000) };

    #[test]
    fn fit_keeps_bounds_axes_and_aspect() {
        assert_eq!(fit(FREE, (400, 300), (0, 0)), (100, 50));
        assert_eq!(fit(FREE, (400, 300), (u32::MAX, u32::MAX)), (2000, 1000));
        assert_eq!(fit(Hints { vertical: false, ..FREE }, (400, 300), (800, 900)), (800, 300));
        assert_eq!(fit(Hints { aspect: Some((2, 1)), ..FREE }, (400, 200), (800, 900)), (800, 400));
        // The height reaches its max first: the width follows it back.
        assert_eq!(fit(Hints { aspect: Some((1, 1)), ..FREE }, (400, 400), (1500, 1500)), (1000, 1000));
        // Non-exact aspect ratios (16:9) stay idempotent so gui_set_size accepts what gui_adjust_size returned.
        let wide = Hints { aspect: Some((16, 9)), min: (400, 225), max: (1600, 500), ..FREE };
        for want in [(1000, 562), (1200, 700), (640, 360), (401, 226)] {
            let adjusted = fit(wide, (800, 450), want);
            assert_eq!(fit(wide, (800, 450), adjusted), adjusted, "fit not idempotent for {want:?} -> {adjusted:?}");
        }
    }

    #[test]
    fn bounded_repairs_hostile_hints() {
        let bad = bounded(Hints { horizontal: true, vertical: true, aspect: Some((0, 3)), min: (0, 9000), max: (u32::MAX, 10) });
        assert_eq!(bad, Hints { horizontal: true, vertical: true, aspect: None, min: (1, 9000), max: (MAX_SIDE, 9000) });
        assert_eq!(fit(bad, (1, 1), (0, 0)), (1, 9000));
    }
}

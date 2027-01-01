// SPDX-License-Identifier: AGPL-3.0-or-later
//! The graph for the Rust Session (RFC 0049 step 4, its skeleton): graph.cpp's Graph over the Rust route and note tables
//! (edit.rs, edit_notes.rs), the plan compiler (plan.rs) and the engine core's block (run.rs), for Rust callers.
//! Split by thread: `Graph` is the control thread's (nodes, edits, commit), `GraphAudio` the audio thread's (the plan
//! playing, the block); they share only `Exchange`, through atomics.
//!
//! CLAP plugins in this process or in workers, where the placement policy puts them, and LV2 plugins (plugin.rs's Plugin::load).
//!
//! shortcut: notes, audio routes, parameter lanes (mappings and controls), MIDI taps and a listener; no shared engines or
//! effect contexts or audio helpers yet. Each comes with the Session section that first needs it (the #23 plan for step 4).

use crate::audio::{Audio, Peaks};
use crate::bindings::*;
use crate::budget::Activity;
pub use crate::edit::Port; // kick::clap::Port's ID and channels: a port of the audio layout
use crate::edit::{self, Facts, Route as AudioRoute, Routes};
pub use crate::edit::{INPUT_IN, INPUT_OUT};
use crate::edit_notes::{self, Hold, Note, Notes as NoteTable};
use crate::event::Event;
use crate::math;
use crate::notes::Notes;
use crate::plan;
pub use crate::plan::hears;
pub use crate::pool::Host;
/// Graph::MidiMessage: one message for hardware MIDI outputs, its ports the outputs' numbers, a bit each.
pub use crate::bindings::oscairn_midi as MidiMessage;
pub use crate::route::Zone;
use crate::route::Zones;
use crate::run::Run;
use clap_sys::events::clap_event_transport;
use clap_sys::ext::params::CLAP_PARAM_IS_READONLY;
use crate::plugin::Plugin;
use crate::worker_host::GroupRoute;
use oscairn_clap_host::{oscairn_clap_assets, TransportWatch};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering::*};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

pub const GRAPH_INPUT: u32 = 0xFFFF_FFFE;
pub const GRAPH_OUTPUT: u32 = 0xFFFF_FFFF;
pub const MAX_AUDIO_CHANNELS: u32 = 256; // Graph::maxAudioChannels

/// Global output mode for Main Out (channels 0 and 1), for mono venues (#1013).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputMode {
    /// Pass Left and Right unchanged.
    #[default]
    Stereo = 0,
    /// Sum 0.5 * (L + R) to both Left and Right.
    MonoSum = 1,
    /// Mirror Left to both Left and Right (avoids stereo phase cancellation).
    LeftOnly = 2,
}

impl OutputMode {
    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::MonoSum,
            2 => Self::LeftOnly,
            _ => Self::Stereo,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stereo => "stereo",
            Self::MonoSum => "mono-sum",
            Self::LeftOnly => "left-only",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "stereo" => Some(Self::Stereo),
            "mono-sum" => Some(Self::MonoSum),
            "left-only" => Some(Self::LeftOnly),
            _ => None,
        }
    }
}

/// Applies `mode` in-place to a stereo Main Out pair (`left`, `right`).
/// Real-time safe: zero allocations, zero locks.
#[inline]
pub fn apply_output_mode(left: &mut [f32], right: &mut [f32], mode: OutputMode) {
    match mode {
        OutputMode::Stereo => {}
        OutputMode::MonoSum => {
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                let m = 0.5 * (*l + *r);
                *l = m;
                *r = m;
            }
        }
        OutputMode::LeftOnly => {
            for (l, r) in left.iter_mut().zip(right.iter_mut()) {
                *r = *l;
            }
        }
    }
}
pub const LIVE_GAINS: usize = 256; // Graph::liveGains
pub const GAIN_MUTE: u32 = 0x100; // Graph::gainMute
const RING_OUT_CHANNELS: u32 = 4;
const NOTE_END_QUIET: f64 = 2.0; // Graph::noteEndQuiet, seconds
const MIXING_RESERVE: f32 = 0.15; // worker::mixingReserve
const MAX_MIDI_OUT: usize = 1024; // Graph::maxMidiOut
const RETIRED: usize = 8; // Graph::Retired's room
const QUEUED_PARAMETERS: usize = 256; // Graph::queuedParameters
const QUEUED_MODULATION: u64 = 1 << 32; // in a queued parameter's second word
const QUEUED_GLIDE: u64 = 1 << 33;
const GLIDE_SECONDS: f64 = 0.01; // `Graph::glide_parameter`
const GLIDE_PIECE: u32 = 32; // frames between a gliding parameter's points, where the block's events have room for them
const PARAM_IS_STEPPED: u32 = 1; // CLAP_PARAM_IS_STEPPED
const BEAT_SPACE: u16 = 1001; // kick::clap::Host::beatSpace
const BEAT_FACTOR: f64 = (1u64 << 31) as f64; // CLAP_BEATTIME_FACTOR

/// What an edit threw (graph.cpp's throwIf, and the plan's own failures), as its message.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused(pub &'static str);

fn refused(code: i32) -> Result<(), Refused> {
    const MESSAGES: [&str; 15] = [
        "",
        "no such source node",
        "the source has no audio outputs",
        "the source has no note outputs",
        "no such destination node",
        "the destination has no audio inputs",
        "the destination has no note inputs",
        "Unknown audio endpoint node",
        "Audio channel range exceeds selected port",
        "Unknown audio port ID",
        "Audio route gain must be finite and within -16..16",
        "Audio connection limit exceeded",
        "invalid or too many note zones",
        "a MIDI channel is 1 to 16, or 0 for each message's own",
        "invalid harmony: zones, root or scale",
    ];
    match code {
        0 => Ok(()),
        _ => Err(Refused(usize::try_from(code).ok().and_then(|c| MESSAGES.get(c)).copied().unwrap_or("graph edit failed"))),
    }
}

/// One audio connection, AudioConnection's fields: from a node's port and channel to another's, `channels` wide.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Connection {
    pub from: (u32, u32, u32),
    pub to: (u32, u32, u32),
    pub channels: u32,
    pub gain: f64,
    pub live: [u8; 4],
}

/// Graph::ControlCurve: one curve on a control's path, its kind as MacroTarget::Curve numbers them. `points` are a
/// Table's (2 or more), empty for the others.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ControlCurve {
    pub kind: u8,
    pub start: f64,
    pub end: f64,
    pub shift: f64,
    pub low: f64,
    pub high: f64,
    pub exponent: f64,
    pub points: Vec<f64>,
}
impl ControlCurve {
    /// The curve, 0..1 to 0..1 (a table's to -1..1), for the plan's run and both Sessions.
    pub fn shape(&self, value: f64) -> f64 {
        curve_shape(self.kind, self.low, self.high, self.exponent, &self.points, value)
    }
    /// Graph::ControlCurve::point: its point in the range, start at 0 and end at 1.
    pub fn point(&self, x: f64) -> f64 {
        (self.end - self.start).mul_add(self.shape(x), self.start)
    }
}
/// ControlCurve::shape, the points borrowed (a C++ caller's); mul_add, so the values are the same at every optimization
/// level.
pub fn curve_shape(kind: u8, low: f64, high: f64, exponent: f64, points: &[f64], value: f64) -> f64 {
    let x = value.clamp(0.0, 1.0);
    match kind {
        1 => (math::exp(4.0 * x) - 1.0) / (math::exp(4.0) - 1.0),
        2 => math::log1p((math::exp(4.0) - 1.0) * x) / 4.0,
        3 => x * x * (3.0 - 2.0 * x),
        4 if x > 0.0 => math::exp((high - low).mul_add(x, low) / 20.0 * std::f64::consts::LN_10),
        4 => 0.0,
        5 => math::pow(x, exponent),
        6 => {
            // The points evenly over 0..1, linear between: a 7-bit value v of 128 points is point v.
            let at = x * (points.len() as f64 - 1.0);
            let i = (at as usize).min(points.len().saturating_sub(2));
            match (points.get(i), points.get(i + 1)) {
                (Some(&a), Some(&b)) => (b - a).mul_add(at - i as f64, a),
                _ => 0.0, // validCurve keeps two at least
            }
        }
        7 => f64::from(x >= 0.5), // a stepped parameter under a morph (#497): one version's value or the other's
        _ => x,
    }
}
/// Graph::ControlTarget: a parameter a lane's control reaches, the curves on the way, the control's value when the
/// path was made (a modulating event's origin), and whether it reaches the parameter as modulation. With GRAPH_OUTPUT as
/// its target it reaches a live gain: `param` is the slot, with GAIN_MUTE its mute (from a half up). `yields`: left out, as a
/// gain is, where it would close a cycle (what a morph's scenes hold is no assignment to refuse).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ControlTarget {
    pub target: u32,
    pub param: u32,
    pub path: Vec<ControlCurve>,
    pub origin: f64,
    pub modulate: bool,
    pub yields: bool,
}
/// Graph::ControlTargets: by (source node, lane).
pub type ControlTargets = BTreeMap<(u32, u32), Vec<ControlTarget>>;
/// Graph::Mapping: a lane's events straight to a parameter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mapping {
    pub source: u32,
    pub lane: u32,
    pub target: u32,
    pub param: u32,
}

/// A node: its plugin, and what the plans share of it. A copy is the same node (Graph::Node), as the undo history holds it.
#[derive(Clone)]
pub struct Hosted {
    pub host: Arc<Host>,
    activity: Arc<Activity>,
    peaks: Arc<Peaks>,
    retiring: bool,
    pub audio_inputs: u32,
    pub audio_outputs: u32,
    // Node::effectGroup: its address the plan's group, a native effect context's its source's.
    group: Arc<u8>,
}


/// Graph::MidiTap: the notes and controllers leaving a node (or GRAPH_INPUT), through zones, sent to hardware MIDI outputs
/// (`ports`, a bit each) on `channel` (0: each message's own). A `destination` that changed releases the held notes where
/// they were played; renumbered `ports` alone do not.
#[derive(Clone, PartialEq)]
pub struct MidiTap {
    pub key: u32,
    pub from: u32,
    pub zones: Vec<Zone>,
    pub ports: u64,
    pub channel: u8,
    pub destination: u64,
}

/// Graph::Harmony: a part's key for the plugins of its chain, its input's chord held through its zones (RFC 0033).
pub struct Harmony {
    pub key: u32,
    pub nodes: Vec<u32>,
    pub input: bool,
    pub zones: Vec<Zone>,
    pub root: u8,
    pub scale: u16,
}

/// The ports' channels, checked as countChannels: none empty, at most 256 in all, no ID twice.
fn count_channels(host: &Host, input: bool) -> Result<u32, Refused> {
    host.ports(input, |ports| {
        let mut count = 0u32;
        for (i, p) in ports.iter().enumerate() {
            if p.channels == 0 || p.channels > MAX_AUDIO_CHANNELS - count || ports.iter().take(i).any(|q| q.id == p.id) {
                return Err(Refused("Invalid audio ports: zero/too many channels or duplicate port ID"));
            }
            count += p.channels;
        }
        Ok(count)
    })
}

/// A compiled graph (Graph::Plan): the steps in order, everything the block needs made beforehand.
struct Plan {
    // Freed in this order (Drop): the block, then its audio and notes, then the steps' hosts, then the ledgers.
    run: *mut Run,
    audio: *mut Audio,
    notes: *mut Notes,
    steps: Vec<Step>,
    held: *mut Hold,
    replacement: u64, // Graph::Plan::replacementSerial: a plan from publish_replacement differs from the one before
    ramp_gains: bool, // a played change: the gains of routes in both plans, and those ending, ramp over 5 ms
    // See Graph::grouped.
    grouped: Vec<u32>,
    heard: Vec<u32>, // the graph input's audio ports routed anywhere (GraphAudio::hears_input)
    input_ports: Vec<Port>, // the layout's input ports compiled into this plan, in channel-offset order
}
/// Plan::Step::Fused: a route from a step whose worker renders this one's block in its round trip.
struct Fuse {
    source: usize,
    from: u32,
    to: u32,
    gain: f32,
    live: [u8; 4],
    first: bool,
}
/// Graph::Listener: receives note events entering or emitted by each node during a block.
/// Called on the audio thread; implementations must not allocate, take locks, or perform I/O.
pub trait Listener {
    fn events(&mut self, node: u32, events: &[Event], emitted: bool);
}

struct ContextStep {
    host: Arc<Host>,
    activity: Arc<Activity>,
    peaks: Arc<Peaks>,
    channel: i16,
    offset: u32,
    channels: u32,
    id: u32,
}

struct Step {
    node: u32,
    host: Arc<Host>,
    fused: Vec<Fuse>, // RFC 0045's plugin groups: the routes from its sources rendered in its round trip
    _activity: Arc<Activity>,
    _peaks: Option<Arc<Peaks>>,
    contexts: Vec<ContextStep>,
    inputs: u32,
    outputs: u32,
    buffers_in: *const *mut f32,
    buffers_out: *const *mut f32,
    _output_ptrs: Vec<*mut f32>, // non-empty only for non-shared ring-out on draft-5 plugins (context slots nulled)
}
// SAFETY: a plan is made on the control thread, handed whole to the audio thread through Exchange, and handed back to be
// freed; one thread uses it at a time.
unsafe impl Send for Plan {}
impl Drop for Plan {
    fn drop(&mut self) {
        // SAFETY: each made for this plan by its constructor and freed once, here, the block first.
        unsafe {
            if !self.run.is_null() {
                crate::rust_core_run_free(self.run);
            }
            if !self.audio.is_null() {
                crate::rust_core_audio_free(self.audio);
            }
            crate::rust_core_notes_free(self.notes);
            self.steps.clear();
            edit_notes::release(self.held);
        }
    }
}

const LIVE_TAKEN: u32 = u32::MAX; // a live gain request's code: none pending
const LIVE_JUMP: u32 = u32::MAX - 1; // the next block starts at the target
fn live_word(target: f32, code: u32) -> u64 {
    u64::from(code) << 32 | u64::from(target.to_bits())
}
fn live_target(word: u64) -> f32 {
    f32::from_bits(word as u32)
}

/// What the two threads share: the plan handed over, the plans handed back, and the live gains.
struct Exchange {
    pending: AtomicPtr<Plan>,
    retired: [AtomicPtr<Plan>; RETIRED],
    head: AtomicUsize, // the audio thread's pushes
    tail: AtomicUsize, // the control thread's pops
    // Each live gain slot's request (Graph::live_): the target's float bits low, the code high (LIVE_TAKEN: taken; 0: a
    // one-block ramp; LIVE_JUMP; else a ramp over that many frames from live_ramp_from).
    live: [AtomicU64; LIVE_GAINS],
    live_ramp_from: [AtomicU32; LIVE_GAINS], // see Graph::ramp_live_gain
    live_playing: [AtomicU32; LIVE_GAINS], // where the lanes that move a gain have it, written by the audio thread
    // Graph::queued_: parameter values and modulation for the next block, one producer (the control thread), one consumer.
    queued: [[AtomicU64; 4]; QUEUED_PARAMETERS], // node, param (with QUEUED_MODULATION or QUEUED_GLIDE), the value's or amount's bits, a glide's start
    queue_head: AtomicUsize,
    queue_tail: AtomicUsize,
    frames: AtomicU64, // the frames processed, written by the audio thread alone (Graph::frames_)
    rate: AtomicU64,   // sample rate bits (Graph::set_sample_rate), written by control thread, read by audio thread
    pause_held: AtomicBool,   // Graph::pause_ (AudioPause): control thread wants audio blocks paused
    pause_inside: AtomicBool, // audio thread is currently inside GraphAudio::process
    voice_budget: AtomicU32,  // Graph::setVoiceBudget's microseconds (f32 bits): RFC 0018's budget, -1 RFC 0045's load guard
    drops: AtomicU64,         // Graph::eventDrops_: events lost past a plugin's block or the MIDI out, counted by the audio thread
    output_peaks: [AtomicU32; 16], // the graph output channels' peaks, written by the audio thread, read by take_output_peaks
    output_mode: AtomicU8,         // global Main Out folding (OutputMode), written by control thread, read by audio thread (#1013)
    output_mirrors: AtomicU64,     // bit p (p >= 1) mirrors output port 0 (Main) post-output_mode into port p (#1032)
}
impl Exchange {
    fn pop(&self) -> Option<Box<Plan>> {
        let tail = self.tail.load(Relaxed);
        if tail == self.head.load(Acquire) {
            return None;
        }
        let p = self.retired.get(tail % RETIRED).map_or(null_mut(), |s| s.swap(null_mut(), Relaxed));
        self.tail.store(tail + 1, Release);
        // SAFETY: a plan Box::into_raw made and the audio thread pushed once; popped once.
        (!p.is_null()).then(|| unsafe { Box::from_raw(p) })
    }
}
impl Drop for Exchange {
    fn drop(&mut self) {
        while self.pop().is_some() {}
        let p = self.pending.swap(null_mut(), AcqRel);
        if !p.is_null() {
            // SAFETY: a plan commit made and the audio thread never took.
            drop(unsafe { Box::from_raw(p) });
        }
    }
}

/// The control thread's graph.
pub struct Graph {
    rate: f64,
    max_frames: u32,
    inputs: Vec<Port>,
    input_channels: u32,
    outputs: Vec<Port>,
    output_channels: u32,
    routes: *mut Routes,
    notes: *mut NoteTable,
    hosts: BTreeMap<u32, Hosted>,
    removed: Vec<Arc<Host>>, // plugins taken out that a plan may still play: serviced until let go
    next_id: u32,
    replacement: u64, // Graph::replacementSerial_
    exchange: Arc<Exchange>,
    param_targets: BTreeMap<(u32, u32), (u32, u32)>, // (source, lane) -> (target, param)
    control_targets: ControlTargets,
    planned: BTreeMap<u32, *const Host>, // the nodes at the last commit, by their plugin (Graph::planned_)
    // Control thread: see grouped().
    grouped: Vec<u32>,
    settle_at: u64,                          // the frame a played change's ramp is over by, or 0 (settled)
    inputs_until: u64,                       // the frame the last Performance's input routes have faded out by, or 0
    assets: Option<oscairn_clap_assets>,     // where its plugins resolve sound assets (Graph::assets_): the Session's store
    offline: bool,                           // Graph::mode_: the plugins it loads render offline
}

// SAFETY: its tables are its own, reached only through it; the plugins (Instance) are Send. It stays on the thread
// that made its plugins (the CLAP main thread) by the Session's convention, as the C++ Graph does.
unsafe impl Send for Graph {}

/// Graph::NoteCost (graph.h): the activity the voice budget keeps for a node.
/// Its load guard counts the lane's voice limit and what it took, and the notes faded, choked and held off and the blocks lost or unfit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteCost {
    pub rest: f64,
    pub per_note: f64,
    pub lane_limit: f32,
    pub lane_took: f32,
    pub stolen: u64,
    pub stolen_for_device: u64,
    pub hard_chokes: u64,
    pub stolen_for_loss: u64,
    pub lost_blocks: u64,
    pub stolen_for_deadline: u64,
    pub unfit_blocks: u64,
    pub importance_mismatch: u64,
    pub held_off: u64,
}
impl Default for NoteCost {
    fn default() -> Self {
        // graph.h's NoteCost defaults: unmeasured rest and per-note costs are -1.
        Self {
            rest: -1.0, per_note: -1.0, stolen: 0, hard_chokes: 0, stolen_for_device: 0,
            lane_limit: 0.0, lane_took: 0.0, stolen_for_loss: 0, lost_blocks: 0,
            stolen_for_deadline: 0, unfit_blocks: 0, importance_mismatch: 0, held_off: 0,
        }
    }
}

/// A parameter on its way to a value (`Graph::glide_parameter`): where it is, and the frames left.
struct Glide {
    node: u32,
    param: u32,
    at: f64,
    to: f64,
    left: u32,
}

/// A parameter's value or modulation as the plugin gets it, at `time`.
fn param_event(node: u32, param: u32, kind: u16, value: f64, time: u32) -> oscairn_param {
    let mut m = Event::header(crate::event::PARAM_SIZE, time, crate::event::CORE_SPACE, kind, 1); // CLAP_EVENT_IS_LIVE
    m.set_u32(16, param);
    m.set_address(crate::event::PARAM_NOTE, -1, -1, -1, -1);
    m.set_f64(48, value); // a value and an amount alike
    oscairn_param { node, event: m }
}

/// The audio thread's graph: the plan playing and the block's own state.
pub struct GraphAudio {
    exchange: Arc<Exchange>,
    current: *mut Plan,
    rate: f64,
    max_frames: u32,
    output_channels: u32,
    output_port_ranges: Box<[(usize, usize)]>, // (start_channel, channels) per output port, precomputed at layout time (#1032)
    live_from: [f32; LIVE_GAINS],
    live_to: [f32; LIVE_GAINS],
    live_remaining: [u32; LIVE_GAINS], // frames left in a ramp over several blocks
    live_set: [f32; LIVE_GAINS], // as set_live_gain gave them, a muted one negative
    free_beats: f64,
    watch: TransportWatch,
    next_note_id: u32,
    midi: Box<[oscairn_midi]>, // MAX_MIDI_OUT, made with the graph: off the stack of whoever builds or moves it
    midi_count: u32,
    params: Box<[oscairn_param]>, // QUEUED_PARAMETERS: this block's queued values and modulation (Graph::blockParameters_)
    glides: Vec<Glide>,                         // room for QUEUED_PARAMETERS, never grown
    panic_input: bool,                          // the next block releases the graph input's notes (Graph::panicInput)
    gone: u64,                                  // sources whose controls the next block puts at rest (sources_gone)
    panic_notes: bool,                          // the next block resets every plugin that takes notes (Graph::panicNotes)
    deadlines: bool,
    low_slack: f32,
    worker_budget_us: f32,
    audio_cores: f32,
    parallel: bool,          // RFC 0034: a wave's workers started together (OSCAIRN_GRAPH_SERIAL measures without)
    callback_deadline: i64, // realtime.h's callbackDeadline: steady_clock ns no wait on a worker goes past; 0 none
    pub note_shift: i16,
    /// Sources Octave/Transpose leaves alone (#985: apps' own), a bit each.
    pub unshifted: u64,
}
// SAFETY: the plan it plays is its own (Exchange's contract); the rest is plain data.
unsafe impl Send for GraphAudio {}
impl Drop for GraphAudio {
    fn drop(&mut self) {
        if !self.current.is_null() {
            // SAFETY: the plan it adopted, freed once.
            drop(unsafe { Box::from_raw(self.current) });
        }
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// steady_clock's nanoseconds, the clock a worker's deadline and the callback's are on.
fn now() -> i64 {
    crate::worker::sys::steady_ns()
}

impl Graph {
    /// A graph at `rate` with blocks of at most `max_frames`, and its audio thread's half. The audio layout is
    /// AudioLayout's default: no inputs, one stereo main output.
    pub fn new(rate: f64, max_frames: u32) -> Result<(Graph, GraphAudio), Refused> {
        Graph::with_layout(rate, max_frames, Vec::new(), vec![Port { id: 0, channels: 2 }])
    }

    /// Graph::Graph with an AudioLayout: the hardware's input ports, sent from GRAPH_INPUT, and output ports.
    pub fn with_layout(rate: f64, max_frames: u32, inputs: Vec<Port>, outputs: Vec<Port>) -> Result<(Graph, GraphAudio), Refused> {
        if !rate.is_finite() || rate <= 0.0 || max_frames == 0 || max_frames > 1_048_576 {
            return Err(Refused("Invalid graph sample rate or block size"));
        }
        let count = |ports: &[Port]| ports.iter().try_fold(0u32, |n, p| n.checked_add(p.channels).filter(|&n| p.channels > 0 && n <= MAX_AUDIO_CHANNELS));
        let (Some(input_channels), Some(output_channels)) = (count(&inputs), count(&outputs)) else {
            return Err(Refused("Invalid graph audio layout"));
        };
        let _ = START_CLOCK.get_or_init(Instant::now);
        // SAFETY: the layout's ports, read during the call.
        let routes = unsafe { edit::create(inputs.as_ptr(), inputs.len() as u32, outputs.as_ptr(), outputs.len() as u32) };
        // SAFETY: a new table.
        let notes = unsafe { edit_notes::create() };
        let exchange = Arc::new(Exchange {
            pending: AtomicPtr::new(null_mut()),
            retired: std::array::from_fn(|_| AtomicPtr::new(null_mut())),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            live: std::array::from_fn(|i| AtomicU64::new(live_word(if i == usize::from(INPUT_OUT) { 0.0 } else { 1.0 }, LIVE_TAKEN))),
            live_ramp_from: std::array::from_fn(|_| AtomicU32::new(1f32.to_bits())),
            live_playing: std::array::from_fn(|_| AtomicU32::new(1f32.to_bits())),
            queued: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0))),
            queue_head: AtomicUsize::new(0),
            queue_tail: AtomicUsize::new(0),
            frames: AtomicU64::new(0),
            rate: AtomicU64::new(rate.to_bits()),
            pause_held: AtomicBool::new(false),
            pause_inside: AtomicBool::new(false),
            voice_budget: AtomicU32::new(0f32.to_bits()),
            drops: AtomicU64::new(0),
            output_peaks: std::array::from_fn(|_| AtomicU32::new(0)),
            output_mode: AtomicU8::new(OutputMode::Stereo as u8),
            output_mirrors: AtomicU64::new(0),
        });
        let worker_budget_us =
            env("OSCAIRN_WORKER_BUDGET_US").and_then(|us| us.parse::<i64>().ok()).filter(|&us| us > 0 && us <= 60_000_000).map_or(0.0, |us| us as f32); // workerAllowance at 1 frame and 1 MHz: 0.5 us unless overridden, which is under 1
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as u32;
        let audio_cores = env("OSCAIRN_AUDIO_CORES").and_then(|n| n.parse::<i32>().ok()).filter(|&n| n > 0).map_or(cores.max(2) - 1, |n| n as u32);
        let mut ch_offset = 0usize;
        let output_port_ranges: Box<[(usize, usize)]> = outputs
            .iter()
            .map(|p| {
                let range = (ch_offset, p.channels as usize);
                ch_offset += p.channels as usize;
                range
            })
            .collect();
        let audio = GraphAudio {
            exchange: exchange.clone(),
            current: null_mut(),
            rate,
            max_frames,
            output_channels,
            output_port_ranges,
            live_from: [1.0; LIVE_GAINS],
            live_to: [1.0; LIVE_GAINS],
            live_remaining: [0; LIVE_GAINS],
            live_set: [1.0; LIVE_GAINS],
            free_beats: 0.0,
            watch: TransportWatch::default(),
            next_note_id: 0,
            midi: vec![oscairn_midi { time: 0, ports: 0, size: 0, bytes: [0; 3] }; MAX_MIDI_OUT].into_boxed_slice(),
            midi_count: 0,
            params: (0..QUEUED_PARAMETERS).map(|_| oscairn_param { node: 0, event: Event([0; 64]) }).collect(),
            glides: Vec::with_capacity(QUEUED_PARAMETERS),
            panic_input: false,
            gone: 0,
            panic_notes: false,
            deadlines: env("OSCAIRN_WORKER_DEADLINE").is_some_and(|v| v != "0"),
            low_slack: env("OSCAIRN_DEADLINE_SLACK_US").map_or(0.0, |us| us.trim().parse::<f32>().unwrap_or(0.0).clamp(0.0, 1e6)),
            worker_budget_us,
            audio_cores: audio_cores as f32,
            parallel: env("OSCAIRN_GRAPH_SERIAL").is_none_or(|v| v.starts_with('0')),
            callback_deadline: 0,
            note_shift: 0,
            unshifted: 0,
        };
        let graph = Graph {
            rate,
            max_frames,
            inputs,
            input_channels,
            outputs,
            output_channels,
            routes,
            notes,
            hosts: BTreeMap::new(),
            removed: Vec::new(),
            next_id: 1,
            replacement: 0,
            exchange,
            param_targets: BTreeMap::new(),
            control_targets: BTreeMap::new(),
            planned: BTreeMap::new(),
            grouped: Vec::new(),
            settle_at: 0,
            inputs_until: 0,
            assets: None,
            offline: false,
        };
        Ok((graph, audio))
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Graph::setVoiceBudget: RFC 0018's shared budget in microseconds a block, or -1 (RFC 0045's load guard: notes give way
    /// before a block is missed), or 0 none. Any thread; the next block takes it.
    pub fn set_voice_budget(&self, microseconds: f64) {
        let us = if microseconds.is_finite() { microseconds as f32 } else { 0.0 };
        self.exchange.voice_budget.store(us.to_bits(), Relaxed);
    }
    /// As last set.
    pub fn voice_budget(&self) -> f64 {
        f64::from(f32::from_bits(self.exchange.voice_budget.load(Relaxed)))
    }

    /// Graph::seedNoteCost: saved costs used until the audio thread has measured its own.
    pub fn seed_note_cost(&self, node: u32, rest: f64, per_note: f64) {
        if let Some(n) = self.hosts.get(&node) {
            n.activity.seed_rest.set(rest as f32);
            n.activity.seed_note.set(per_note as f32);
        }
    }

    /// The saved costs most recently given by `seed_note_cost` (-1 when none). `note_cost` deliberately
    /// reports only the audio thread's live values, as Graph::noteCost does.
    pub fn seeded_note_cost(&self, node: u32) -> Option<(f32, f32)> {
        let n = self.hosts.get(&node)?;
        Some((n.activity.seed_rest.get(), n.activity.seed_note.get()))
    }

    /// Graph::setSampleRate: pauses the audio thread while reconfiguring every live and retired plugin host at `rate`
    /// (keeping `max_frames`). Returns an error listing every host that refused, after attempting the rest.
    pub fn set_sample_rate(&mut self, rate: f64) -> Result<(), String> {
        if !rate.is_finite() || rate <= 0.0 {
            return Err("A sample rate must be positive".into());
        }
        if rate == self.rate {
            return Ok(());
        }
        struct PauseHold<'a>(&'a Exchange);
        impl Drop for PauseHold<'_> {
            fn drop(&mut self) {
                self.0.pause_held.store(false, SeqCst);
            }
        }
        self.exchange.pause_held.store(true, SeqCst);
        let _hold = PauseHold(&self.exchange);
        while self.exchange.pause_inside.load(SeqCst) {
            std::thread::yield_now();
        }
        let failed = self.each_plugin(|host| host.reconfigure(rate, self.max_frames));
        self.rate = rate;
        self.exchange.rate.store(rate.to_bits(), Release);
        failed.map_err(|failed| format!("Not at the new sample rate: {failed}"))
    }
    pub fn output_ports(&self) -> &[Port] {
        &self.outputs
    }
    /// The audio layout's inputs, which GRAPH_INPUT sends.
    pub fn input_ports(&self) -> &[Port] {
        &self.inputs
    }
    pub fn input_channels(&self) -> u32 {
        self.input_channels
    }
    /// Add a dynamic input port (e.g. a virtual App audio input, #985) to the graph's layout.
    pub fn add_input_port(&mut self, port: Port) -> Result<(), Refused> {
        if port.channels == 0 || self.inputs.iter().any(|p| p.id == port.id) {
            return Err(Refused("Invalid graph audio layout"));
        }
        let Some(total) = self.input_channels.checked_add(port.channels).filter(|&n| n <= MAX_AUDIO_CHANNELS) else {
            return Err(Refused("Invalid graph audio layout"));
        };
        // SAFETY: this graph's route table.
        let rc = unsafe { edit::add_input_port(self.routes, port) };
        if rc != 0 {
            return Err(Refused("Invalid graph audio layout"));
        }
        self.inputs.push(port);
        self.input_channels = total;
        Ok(())
    }
    /// Insert a dynamic input port at the front of the graph's layout (e.g. hardware audio input port 0, #1017),
    /// keeping its channels before USB and App audio ports.
    pub fn add_input_port_front(&mut self, port: Port) -> Result<(), Refused> {
        self.add_input_port(port)?;
        if self.inputs.len() > 1 {
            if let Some(last) = self.inputs.pop() {
                self.inputs.insert(0, last);
            }
            // SAFETY: this graph's route table and valid `self.inputs` slice.
            unsafe { edit::reorder_input_ports(self.routes, self.inputs.as_ptr(), self.inputs.len() as u32) };
        }
        Ok(())
    }
    /// Remove a dynamic input port and any routes referencing it (#985).
    pub fn remove_input_port(&mut self, id: u32) {
        // SAFETY: this graph's route table.
        unsafe { edit::remove_input_port(self.routes, id) };
        self.inputs.retain(|p| p.id != id);
        self.input_channels = self.inputs.iter().fold(0u32, |n, p| n.saturating_add(p.channels));
    }
    pub fn output_channels(&self) -> u32 {
        self.output_channels
    }
    pub fn contains(&self, id: u32) -> bool {
        self.hosts.contains_key(&id)
    }
    pub fn node(&self, id: u32) -> Option<&Hosted> {
        self.hosts.get(&id)
    }
    /// Graph::takePeaks: read a node's sixteen peak floats and reset them for the next control tick.
    pub fn take_peaks(&self, id: u32) -> [f32; 16] {
        let Some(hosted) = self.hosts.get(&id) else { return [0.0; 16] };
        hosted.peaks.each_ref().map(|peak| f32::from_bits(peak.swap(0, Relaxed)))
    }
    /// The graph output channels' peaks since the last read, for the master meter.
    pub fn take_output_peaks(&self) -> [f32; 16] {
        std::array::from_fn(|i| self.exchange.output_peaks.get(i).map(|p| f32::from_bits(p.swap(0, Relaxed))).unwrap_or(0.0))
    }
    /// Sets the global Main Out folding mode (#1013), read atomically on the audio thread.
    pub fn set_output_mode(&self, mode: OutputMode) {
        self.exchange.output_mode.store(mode as u8, Relaxed);
    }
    /// Returns the global Main Out folding mode (#1013).
    pub fn output_mode(&self) -> OutputMode {
        OutputMode::from_u8(self.exchange.output_mode.load(Relaxed))
    }
    /// Sets the bitmask of extra output ports (`p >= 1 && p < 64`) that mirror port 0 (Main) post-`OutputMode` (#1032).
    /// Bit 0 is always cleared since port 0 is Main itself.
    pub fn set_output_mirrors(&self, mask: u64) {
        self.exchange.output_mirrors.store(mask & !1u64, Relaxed);
    }
    /// Returns the active output mirror bitmask (#1032).
    pub fn output_mirrors(&self) -> u64 {
        self.exchange.output_mirrors.load(Relaxed) & !1u64
    }

    pub fn nodes(&self) -> impl Iterator<Item = (u32, &Hosted)> {
        self.hosts.iter().map(|(id, h)| (*id, h))
    }

    /// `Graph::effectSource`: the first node in the same effect group, excluding `except`: nodes sharing an engine, or a
    /// native effect's contexts.
    pub fn effect_source(&self, id: u32, except: &[u32]) -> u32 {
        // A shared sound's group is its engine's, however its node was added.
        let group = |n: &Hosted| n.host.context().map_or(Arc::as_ptr(&n.group).cast(), |c| Arc::as_ptr(&c.engine.group));
        let Some(source) = self.hosts.get(&id).map(group) else { return id };
        self.hosts
            .iter()
            .find(|(node, hosted)| !except.contains(node) && group(hosted) == source)
            .map(|(node, _)| *node)
            .unwrap_or(id)
    }


    /// Graph::add: a CLAP plugin loaded in this process, a node of its own; plain instruments are wrapped in a pool.
    pub fn add(&mut self, path: &str, plugin_id: &str) -> Result<u32, String> {
        self.add_inner(path, plugin_id, 0)
    }

    /// Graph::add with the memory room available to the state being activated (RFC 0025).
    pub fn add_with_memory(&mut self, path: &str, plugin_id: &str, memory_room: u64) -> Result<u32, String> {
        self.add_inner(path, plugin_id, memory_room)
    }

    fn add_inner(&mut self, path: &str, plugin_id: &str, memory_room: u64) -> Result<u32, String> {
        if self.next_id >= GRAPH_INPUT {
            return Err("Graph node IDs exhausted".into());
        }
        let instance = Plugin::load(path, plugin_id, self.rate, self.max_frames, self.offline, memory_room, self.assets).map_err(|f| f.message)?;
        let host = Host::wrap(instance, self.rate, self.max_frames);
        host.set_assets(self.assets); // a pool passes it on to the instances it loads later
        let (audio_inputs, audio_outputs) = (count_channels(&host, true).map_err(|r| r.0)?, count_channels(&host, false).map_err(|r| r.0)?);
        let id = self.next_id;
        self.next_id += 1;
        let hosted = Hosted {
            host: Arc::new(host),
            activity: Arc::default(),
            peaks: Arc::new(Default::default()),
            retiring: false,
            audio_inputs,
            audio_outputs,
            group: Arc::default(),
        };
        self.hosts.insert(id, hosted);
        Ok(id)
    }

    /// Graph::addEffectContext: a native effect context created from `source` as a node of its own.
    pub fn add_effect_context(&mut self, source: u32) -> Result<u32, String> {
        if self.next_id >= GRAPH_INPUT {
            return Err("Graph node IDs exhausted".into());
        }
        let parent = self.hosts.get(&source).ok_or_else(|| "no such graph node".to_string())?;
        let group = parent.group.clone();
        let instance = parent.host.effect_context().map_err(|f| f.message)?;
        self.add_hosted(Arc::new(Host::direct(instance)), group)
    }

    /// Graph::addEffectContext from another graph, for a playing effect source (performance.cpp:2153).
    pub fn add_effect_context_from(&mut self, current: &Graph, source: u32) -> Result<u32, String> {
        if self.next_id >= GRAPH_INPUT {
            return Err("Graph node IDs exhausted".into());
        }
        let parent = current.hosts.get(&source).ok_or_else(|| "no such graph node".to_string())?;
        let group = parent.group.clone();
        let instance = parent.host.effect_context().map_err(|f| f.message)?;
        self.add_hosted(Arc::new(Host::direct(instance)), group)
    }

    /// Graph::add(host): a plugin already loaded (taken over from another graph, or kept warm) as a node of its own,
    /// counted afresh.
    pub fn add_host(&mut self, host: Arc<Host>) -> Result<u32, String> {
        let group = host.context().map_or_else(Arc::default, |c| c.engine.group.clone()); // graph.cpp:282
        self.add_hosted(host, group)
    }
    fn add_hosted(&mut self, host: Arc<Host>, group: Arc<u8>) -> Result<u32, String> {
        if self.next_id >= GRAPH_INPUT {
            return Err("Graph node IDs exhausted".into());
        }
        let (audio_inputs, audio_outputs) = (count_channels(&host, true).map_err(|r| r.0)?, count_channels(&host, false).map_err(|r| r.0)?);
        let id = self.next_id;
        self.next_id += 1;
        self.hosts
            .insert(id, Hosted { host, activity: Arc::default(), peaks: Arc::new(Default::default()), retiring: false, audio_inputs, audio_outputs, group });
        Ok(id)
    }

    /// Graph::reload: node `id`'s plugin loaded afresh in its place, the node's counters kept.
    pub fn reload(&mut self, id: u32, path: &str, plugin_id: &str) -> Result<(), String> {
        self.reload_inner(id, path, plugin_id, 0)
    }

    /// Graph::reload with the memory room available to the restored state.
    pub fn reload_with_memory(&mut self, id: u32, path: &str, plugin_id: &str, memory_room: u64) -> Result<(), String> {
        self.reload_inner(id, path, plugin_id, memory_room)
    }

    fn reload_inner(&mut self, id: u32, path: &str, plugin_id: &str, memory_room: u64) -> Result<(), String> {
        if !self.hosts.contains_key(&id) {
            return Err("no such graph node".into());
        }
        let instance = Plugin::load(path, plugin_id, self.rate, self.max_frames, self.offline, memory_room, self.assets).map_err(|f| f.message)?;
        let host = Host::wrap(instance, self.rate, self.max_frames);
        host.set_assets(self.assets);
        self.set_host(id, Arc::new(host))
    }

    /// Graph::setHost: node `id` played by another plugin (a stand-in in its place), the node's counters kept.
    pub fn set_host(&mut self, id: u32, host: Arc<Host>) -> Result<(), String> {
        let Some(mut node) = self.hosts.get(&id).cloned() else { return Err("no such graph node".into()) };
        (node.audio_inputs, node.audio_outputs) = (count_channels(&host, true).map_err(|r| r.0)?, count_channels(&host, false).map_err(|r| r.0)?);
        node.host = host;
        if let Some(old) = self.hosts.insert(id, node) {
            self.removed.push(old.host);
        }
        Ok(())
    }

    /// Graph::share: turn `id` into a context of the engine it already plays, pruning routes that no longer fit.
    pub fn share(&mut self, id: u32, host: Arc<Host>) -> Result<(), String> {
        let Some(node) = self.hosts.get(&id).cloned() else { return Err("no such graph node".into()) };
        let Some(context) = host.context() else { return Err("not a sound context of the node's own instance".into()) };
        if !Arc::ptr_eq(&context.engine.host, &node.host) {
            return Err("not a sound context of the node's own instance".into());
        }
        let (audio_inputs, audio_outputs) = (count_channels(&host, true).map_err(|r| r.0)?, count_channels(&host, false).map_err(|r| r.0)?);
        let mut node = node;
        node.group = context.engine.group.clone(); // graph.cpp:291
        node.host = host;
        node.audio_inputs = audio_inputs;
        node.audio_outputs = audio_outputs;
        self.hosts.insert(id, node);
        let facts = self.facts();
        // SAFETY: this graph's route table and facts, used for this edit only.
        unsafe { edit::share(self.routes, &facts, id) };
        Ok(())
    }

    /// Graph::release: the node taken out as remove does, its plugin handed to the caller instead of the removed list
    /// (the plan playing it holds its own reference until it is let go).
    pub fn release(&mut self, node: u32) -> Option<Arc<Host>> {
        let host = self.hosts.get(&node)?.host.clone();
        self.remove(node);
        if let Some(at) = self.removed.iter().rposition(|h| Arc::ptr_eq(h, &host)) {
            self.removed.remove(at);
        }
        Some(host)
    }

    /// Graph::idle: `node` rang out: held `held_frames` since it retired, or sounding nothing and asleep, quiet
    /// `quiet_frames`, or retired `limit_frames`.
    pub fn idle(&self, node: u32, quiet_frames: u64, limit_frames: u64, held_frames: u64) -> bool {
        self.hosts.get(&node).is_none_or(|n| {
            let a = &n.activity;
            let age = a.age.load(Relaxed);
            age >= held_frames || (a.sounding.load(Relaxed) == 0 && (a.asleep.load(Relaxed) || a.quiet.load(Relaxed) >= quiet_frames || age >= limit_frames))
        })
    }

    fn facts(&self) -> Facts {
        Facts {
            context: std::ptr::from_ref(self).cast_mut().cast(),
            exists: fact_exists,
            ports: fact_ports,
            main_ports: fact_main_ports,
            rings_out: fact_rings_out,
            channels: fact_channels,
            retiring: fact_retiring,
            note_ports: fact_note_ports,
        }
    }

    /// Graph::connectAudio(AudioConnection): staged, the whole connection or nothing.
    pub fn connect_audio(&mut self, c: &Connection) -> Result<(), Refused> {
        let route = AudioRoute {
            from: edit::Endpoint { node: c.from.0, port: c.from.1, channel: c.from.2 },
            to: edit::Endpoint { node: c.to.0, port: c.to.1, channel: c.to.2 },
            channels: c.channels,
            gain: c.gain,
            live: c.live,
        };
        let facts = self.facts();
        // SAFETY: this graph's table and facts, the route read during the call.
        refused(unsafe { edit::connect(self.routes, &facts, &route, 1) })
    }

    /// Graph::connectAudio(from, to): the two nodes' main ports, as the C++ graph matches their channels.
    pub fn connect_nodes(&mut self, from: u32, to: u32) -> Result<(), Refused> {
        let ambiguous = |id: u32, input| self.hosts.get(&id).is_some_and(|n| n.host.ports(input, |p| p.len() > 1) && n.host.main_ports(input).is_err());
        if ambiguous(from, false) || ambiguous(to, true) {
            return Err(Refused("No unambiguous main audio bus; specify port/channel routes"));
        }
        let facts = self.facts();
        // SAFETY: this graph's table and facts, used during the call.
        refused(unsafe { edit::connect_nodes(self.routes, &facts, from, to) })
    }
    /// Graph::disconnectAudio(from, to): every route between the two nodes.
    pub fn disconnect_nodes(&mut self, from: u32, to: u32) {
        // SAFETY: this graph's table.
        unsafe { edit::disconnect_nodes(self.routes, from, to) };
    }

    /// The staged audio routes, a channel each (Graph::describe's audioRoutes).
    pub fn audio_routes(&self) -> Vec<Connection> {
        self.staged_routes()
            .iter()
            .map(|r| Connection {
                from: (r.from.node, r.from.port, r.from.channel),
                to: (r.to.node, r.to.port, r.to.channel),
                channels: r.channels,
                gain: r.gain,
                live: r.live,
            })
            .collect()
    }
    fn staged_routes(&self) -> &[AudioRoute] {
        let mut data = std::ptr::null();
        // SAFETY: this graph's table; the list lives until its next edit, after this borrow of self.
        unsafe {
            let n = edit::get(self.routes, &mut data);
            edit::slice(data, n)
        }
    }
    fn note_edges(&self) -> &[Note] {
        let mut data = std::ptr::null();
        // SAFETY: as staged_routes.
        unsafe {
            let n = edit_notes::connections(self.notes, &mut data);
            edit::slice(data, n)
        }
    }
    /// The staged note connections.
    pub fn note_connections(&self) -> Vec<(u32, u32)> {
        self.note_edges().iter().map(|n| (n.from, n.to)).collect()
    }
    /// A staged note connection's zones (Graph::describe's noteZones): none when it passes every note or is not there.
    pub fn note_zones(&self, from: u32, to: u32) -> Vec<Zone> {
        // SAFETY: the table's own zone list for the connection, read before its next edit.
        self.note_edges().iter().find(|n| (n.from, n.to) == (from, to)).map_or_else(Vec::new, |n| unsafe { edit::slice(n.zones, n.zone_count) }.to_vec())
    }

    /// Graph::connectNotes: a note connection, with a new ledger for the destination's note ports.
    pub fn connect_notes(&mut self, from: u32, to: u32, zones: &[Zone]) -> Result<(), Refused> {
        let facts = self.facts();
        // SAFETY: this graph's facts; the zones read during the call.
        refused(unsafe { edit::check_notes(&facts, from, to, zones.as_ptr(), zones.len() as u32) })?;
        let Some(node) = self.hosts.get(&to) else { return refused(4) };
        let clap = (0..16).fold(0u16, |m, p| m | u16::from(node.host.uses_clap_notes(p)) << p);
        let (ports, fade) = (node.host.note_input_ports(), (self.rate * 0.005) as u32);
        // SAFETY: this graph's table; the zones read during the call.
        unsafe { edit_notes::connect(self.notes, from, to, zones.as_ptr(), zones.len() as u32, ports, clap, fade) };
        Ok(())
    }

    /// Graph::disconnectRoute: the channel pairs of `c` through the same live gains, staged.
    pub fn disconnect_route(&mut self, c: &Connection) -> Result<(), Refused> {
        let route = AudioRoute {
            from: edit::Endpoint { node: c.from.0, port: c.from.1, channel: c.from.2 },
            to: edit::Endpoint { node: c.to.0, port: c.to.1, channel: c.to.2 },
            channels: c.channels,
            gain: c.gain,
            live: c.live,
        };
        let facts = self.facts();
        // SAFETY: this graph's table and facts, the route read during the call.
        refused(unsafe { edit::disconnect(self.routes, &facts, &route, true) })
    }

    /// Graph::setMidiTaps: what plays to hardware MIDI outputs, staged. A tap whose chosen destination changed is a different
    /// tap: the next block sends its held notes' offs with the old ports and channel.
    pub fn set_midi_taps(&mut self, taps: &[MidiTap]) -> Result<(), Refused> {
        let facts = self.facts();
        for t in taps {
            // SAFETY: this graph's facts and the tap's zones, read during the call.
            refused(unsafe { edit::check_tap(&facts, t.from, t.zones.as_ptr(), t.zones.len() as u32, t.channel) })?;
        }
        let old: Vec<edit::Tap> = self.staged_taps().iter().map(|t| edit::Tap { key: t.key, from: t.from, destination: t.destination }).collect();
        let next: Vec<edit::Tap> = taps.iter().map(|t| edit::Tap { key: t.key, from: t.from, destination: t.destination }).collect();
        let mut kept = vec![-1i32; next.len()];
        // SAFETY: the lists above, read during the call; `kept` has an entry for each of `next`.
        unsafe { edit::keep_taps(old.as_ptr(), old.len() as u32, next.as_ptr(), next.len() as u32, kept.as_mut_ptr()) };
        let set: Vec<edit_notes::Tap> = taps
            .iter()
            .map(|t| edit_notes::Tap {
                key: t.key,
                from: t.from,
                destination: t.destination,
                ports: t.ports,
                channel: t.channel,
                zones: t.zones.as_ptr(),
                zone_count: t.zones.len() as u32,
                ledger: null_mut(),
            })
            .collect();
        // SAFETY: this graph's table; the taps and their zones read during the call.
        unsafe { edit_notes::set_taps(self.notes, set.as_ptr(), set.len() as u32, kept.as_ptr()) };
        Ok(())
    }
    fn staged_taps(&self) -> &[edit_notes::Tap] {
        let mut data = std::ptr::null();
        // SAFETY: this graph's table; the list lives until its next edit, after this borrow of self.
        unsafe {
            let n = edit_notes::taps(self.notes, &mut data);
            edit::slice(data, n)
        }
    }

    /// Graph::setHarmonies: each part's harmony (RFC 0033) for the plugins of its chain, with the chord held at its note
    /// input through its zones, staged. Held keys came through the old input and zones: a harmony whose either changed
    /// starts fresh.
    pub fn set_harmonies(&mut self, harmonies: &[Harmony]) -> Result<(), Refused> {
        for h in harmonies {
            // SAFETY: the zones, read during the call.
            refused(unsafe { edit::check_harmony(h.zones.as_ptr(), h.zones.len() as u32, h.root, h.scale) })?;
        }
        let old: Vec<edit::Harmony> =
            self.staged_harmonies().iter().map(|h| edit::Harmony { key: h.key, input: h.input, zones: h.zones, zone_count: h.zone_count }).collect();
        let next: Vec<edit::Harmony> =
            harmonies.iter().map(|h| edit::Harmony { key: h.key, input: h.input, zones: h.zones.as_ptr(), zone_count: h.zones.len() as u32 }).collect();
        let mut kept = vec![-1i32; next.len()];
        // SAFETY: the lists above (the old ones the table's, alive until its next edit, below), read during the call.
        unsafe { edit::keep_harmonies(old.as_ptr(), old.len() as u32, next.as_ptr(), next.len() as u32, kept.as_mut_ptr()) };
        let set: Vec<edit_notes::HarmonyStaged> = harmonies
            .iter()
            .map(|h| edit_notes::HarmonyStaged {
                key: h.key,
                input: h.input,
                root: h.root,
                scale: h.scale,
                zones: h.zones.as_ptr(),
                zone_count: h.zones.len() as u32,
                nodes: h.nodes.as_ptr(),
                node_count: h.nodes.len() as u32,
                ledger: null_mut(),
                last: null_mut(),
            })
            .collect();
        // SAFETY: this graph's table; the harmonies, their zones and nodes read during the call.
        unsafe { edit_notes::set_harmonies(self.notes, set.as_ptr(), set.len() as u32, kept.as_ptr()) };
        Ok(())
    }
    fn staged_harmonies(&self) -> &[edit_notes::HarmonyStaged] {
        let mut data = std::ptr::null();
        // SAFETY: this graph's table; the list lives until its next edit, after this borrow of self.
        unsafe {
            let n = edit_notes::harmonies(self.notes, &mut data);
            edit::slice(data, n)
        }
    }

    /// Graph::setDraining: the note connection takes no new notes (its held ones play out), staged.
    pub fn set_draining(&mut self, from: u32, to: u32, draining: bool) {
        // SAFETY: this graph's table.
        unsafe { edit_notes::set_draining(self.notes, from, to, draining) };
    }
    /// The staged note connections that drain (Graph::describe's draining).
    pub fn draining(&self) -> Vec<(u32, u32)> {
        let mut data = std::ptr::null();
        // SAFETY: this graph's table, its pairs alive until its next edit.
        unsafe {
            let n = edit_notes::draining(self.notes, &mut data);
            edit::slice(data, n * 2).chunks_exact(2).map(|p| (p[0], p[1])).collect()
        }
    }
    /// Graph::setRetiring: the node counts the notes it holds (for ring-out) from the next plan; counting starts afresh,
    /// and it is not idle until it has been counted.
    pub fn set_retiring(&mut self, node: u32, retiring: bool) {
        let Some(n) = self.hosts.get_mut(&node) else { return };
        if n.retiring == retiring {
            return;
        }
        n.retiring = retiring;
        let activity = Activity::default();
        activity.sounding.store(u32::MAX, Relaxed);
        n.activity = Arc::new(activity);
    }

    /// A Sound changed in place: `nodes` ring out in this graph as carry_over's do in a replacement, staged. They retire, what
    /// they play into stays with its live gains frozen, their note connections drain, and no other audio reaches them.
    pub fn retire(&mut self, nodes: &std::collections::BTreeSet<u32>) -> Result<(), Refused> {
        let live = self.live_gains();
        let mut frozen: Vec<Connection> = Vec::new();
        for r in self.audio_routes().into_iter().filter(|r| nodes.contains(&r.from.0) || nodes.contains(&r.to.0)) {
            self.disconnect_route(&r)?;
            if !nodes.contains(&r.from.0) {
                continue;
            }
            let gain = r.live.iter().fold(r.gain, |gain, &slot| gain * f64::from(live[usize::from(slot)]));
            // Ways through different live gains, frozen, are one route: their gains summed.
            match frozen.iter_mut().find(|x| (x.from, x.to, x.channels) == (r.from, r.to, r.channels)) {
                Some(same) => same.gain += gain,
                None => frozen.push(Connection { gain, live: [0; 4], ..r }),
            }
        }
        for r in &frozen {
            self.connect_audio(r)?;
        }
        for (from, to) in self.note_connections() {
            if nodes.contains(&from) || nodes.contains(&to) {
                self.set_draining(from, to, true);
            }
        }
        for &node in nodes {
            self.forget_targets(node);
            self.set_retiring(node, true);
        }
        Ok(())
    }

    /// The parameter mappings and controls' targets from and to `node` gone, staged.
    fn forget_targets(&mut self, node: u32) {
        self.param_targets.retain(|from, to| from.0 != node && to.0 != node);
        self.control_targets.retain(|from, list| {
            list.retain(|t| t.target != node);
            from.0 != node && !list.is_empty()
        });
    }

    /// Graph::disconnectNotes: the note connection and its zones, staged.
    pub fn disconnect_notes(&mut self, from: u32, to: u32) {
        // SAFETY: this graph's table.
        unsafe { edit_notes::disconnect(self.notes, from, to) };
    }

    /// Graph::restore: a held node put back under its ID, staged like add, replacing (and retiring) any node there now;
    /// its connections are the caller's to make again.
    pub fn restore(&mut self, id: u32, node: Hosted) -> Result<(), Refused> {
        if id == 0 || id >= GRAPH_INPUT {
            return Err(Refused("invalid node to restore"));
        }
        if self.hosts.contains_key(&id) {
            self.remove(id);
        }
        self.hosts.insert(id, node);
        self.next_id = self.next_id.max(id + 1);
        Ok(())
    }

    /// Graph::remove: the node and its connections, staged. The plan playing holds its plugin until it is let go.
    pub fn remove(&mut self, node: u32) {
        if let Some(gone) = self.hosts.remove(&node) {
            self.removed.push(gone.host);
        }
        self.forget_targets(node);
        // SAFETY: this graph's tables.
        unsafe {
            edit::erase_node(self.routes, node);
            edit_notes::erase_node(self.notes, node, true);
        }
    }

    /// Graph::commit: the staged graph compiled and handed to the audio thread; a cycle changes nothing. A played change
    /// (`ramp_gains`): the routes taken out stay a ramp's length at gain 0, from wherever the audio thread is now to past
    /// the block that takes the plan up, so they fade as the gains of routes in both plans do (issue 477).
    pub fn commit(&mut self, ramp_gains: bool) -> Result<(), Refused> {
        let now = self.exchange.frames.load(Relaxed);
        let until = now + 2 * u64::from(self.max_frames) + u64::from(self.ramp_frames());
        let mut ramp = ramp_gains || (self.settle_at != 0 && now < self.settle_at); // a commit during a played change's ramp carries it on
                                                                                    // SAFETY: this graph's table.
        let mut ending = unsafe { edit::end_routes(self.routes, ramp, now, until) };
        let mut plan = match self.compile() {
            Ok(plan) => plan,
            Err(e) if !ending => return Err(e),
            Err(_) => {
                // A route ending closed a cycle: cut instead.
                // SAFETY: this graph's table.
                unsafe { edit::end_routes(self.routes, false, u64::MAX, 0) };
                ending = false;
                self.compile()?
            }
        };
        // SAFETY: this graph's table.
        unsafe { edit::committed(self.routes) };
        ramp = ramp || ending;
        self.settle_at = if ramp { until } else { 0 };
        if now >= self.inputs_until {
            self.inputs_until = 0;
        }
        plan.ramp_gains = ramp;
        self.grouped.clone_from(&plan.grouped);
        self.collect();
        self.planned = self.hosts.iter().map(|(&id, n)| (id, Arc::as_ptr(&n.host))).collect();
        let old = self.exchange.pending.swap(Box::into_raw(plan), AcqRel);
        if !old.is_null() {
            // SAFETY: a plan the audio thread never took.
            drop(unsafe { Box::from_raw(old) });
        }
        Ok(())
    }

    /// Graph::settled: false once a played change's ramp, or a switch's fade of the input, is over (then a commit leaves its faded
    /// routes out).
    pub fn settled(&self) -> bool {
        let now = self.exchange.frames.load(Relaxed);
        [self.settle_at, self.inputs_until].iter().all(|&at| at == 0 || now < at)
    }
    /// Graph::rampFrames: a played change's ramp, 5 ms.
    fn ramp_frames(&self) -> u32 {
        ((self.rate * 0.005) as u32).max(1)
    }

    /// Graph::grouped: whether the plan last committed renders `node` in its sources' round trip (RFC 0045's plugin groups).
    pub fn grouped(&self, node: u32) -> bool {
        self.grouped.contains(&node)
    }

    /// Graph::planned: whether the plan last committed has this node's plugin (anything else waits for its commit).
    pub fn planned(&self, node: u32) -> bool {
        self.planned.get(&node).is_some_and(|&p| self.hosts.get(&node).is_some_and(|n| std::ptr::eq(p, Arc::as_ptr(&n.host))))
    }

    /// Graph::mapParamTarget: a lane of `source` drives `param` of `target`, staged.
    pub fn map_param_target(&mut self, source: u32, lane: u32, target: u32, param: u32) -> Result<(), Refused> {
        if !self.hosts.contains_key(&source) || source == target {
            return Err(Refused("a parameter mapping needs two different nodes"));
        }
        let Some(t) = self.hosts.get(&target) else { return Err(Refused("a parameter mapping needs two different nodes")) };
        if !t.host.parameters(|ps| ps.iter().any(|p| p.id == param && p.flags & CLAP_PARAM_IS_READONLY == 0)) {
            return Err(Refused("the target has no such parameter, or it is read-only"));
        }
        self.param_targets.insert((source, lane), (target, param));
        Ok(())
    }
    /// Whether a lane may move the plugin its own follows, late (RFC 0002): only where no block is longer than the delay.
    pub fn delays_lanes(&self) -> bool {
        self.max_frames <= crate::run::LANE_DELAY
    }
    /// Graph::unmapParamTarget.
    pub fn unmap_param_target(&mut self, source: u32, lane: u32) {
        self.param_targets.remove(&(source, lane));
    }
    /// Graph::mappings, by source and lane.
    pub fn mappings(&self) -> Vec<Mapping> {
        self.param_targets.iter().map(|(&(source, lane), &(target, param))| Mapping { source, lane, target, param }).collect()
    }
    /// Graph::setControlTargets: only what can be compiled, a source and targets in the graph and no lane driving its
    /// own node; staged.
    pub fn set_control_targets(&mut self, mut targets: ControlTargets) {
        targets.retain(|from, list| {
            list.retain(|t| (self.hosts.contains_key(&t.target) || t.target == GRAPH_OUTPUT) && t.target != from.0 && !t.path.is_empty());
            self.hosts.contains_key(&from.0) && !list.is_empty()
        });
        let (was, live) = (self.lane_slots(), self.live_gains());
        self.control_targets = targets;
        // A gain a lane starts to move is where it is until its first block.
        for slot in self.lane_slots().difference(&was) {
            if let (Some(p), Some(v)) = (self.exchange.live_playing.get(*slot), live.get(*slot)) {
                p.store(v.to_bits(), Relaxed);
            }
        }
    }
    /// The live gains the staged control targets move.
    fn lane_slots(&self) -> std::collections::BTreeSet<usize> {
        self.control_targets.values().flatten().filter(|t| t.target == GRAPH_OUTPUT).map(|t| (t.param & 0xff) as usize).collect()
    }
    pub fn control_targets(&self) -> &ControlTargets {
        &self.control_targets
    }
    /// Graph::queueParameter: a parameter's plain value at the next block, without a plan. False: the queue is full.
    pub fn queue_parameter(&self, node: u32, param: u32, value: f64) -> bool {
        self.queue(node, param, value, 0, 0.0)
    }
    /// Graph::queueModulation: a parameter's CLAP modulation, plain, at the next block. False: the queue is full.
    pub fn queue_modulation(&self, node: u32, param: u32, amount: f64) -> bool {
        self.queue(node, param, amount, QUEUED_MODULATION, 0.0)
    }
    /// A parameter's plain value reached in a straight line over `glide_frames`, from the next block on: from `from`, or from
    /// where a glide it is still in has brought it. A value queued plainly ends the glide. False: the queue is full.
    pub fn glide_parameter(&self, node: u32, param: u32, from: f64, to: f64) -> bool {
        self.queue(node, param, to, QUEUED_GLIDE, from)
    }
    /// How long a glide takes.
    pub fn glide_frames(&self) -> u32 {
        ((self.rate * GLIDE_SECONDS) as u32).max(1)
    }
    fn queue(&self, node: u32, param: u32, value: f64, kind: u64, from: f64) -> bool {
        let x = &*self.exchange;
        let head = x.queue_head.load(Relaxed);
        if head - x.queue_tail.load(Acquire) == QUEUED_PARAMETERS {
            return false;
        }
        if let Some(slot) = x.queued.get(head % QUEUED_PARAMETERS) {
            slot[0].store(u64::from(node), Relaxed);
            slot[1].store(u64::from(param) | kind, Relaxed);
            slot[2].store(value.to_bits(), Relaxed);
            slot[3].store(from.to_bits(), Relaxed);
        }
        x.queue_head.store(head + 1, Release);
        true
    }

    /// The plans the audio thread let go, freed, and the plugins taken out that only this graph still holds.
    pub fn collect(&mut self) {
        while self.exchange.pop().is_some() {}
        // A plugin may be listed more than once: each entry is one of the list's own holds.
        let listed = |h: &Arc<Host>| self.removed.iter().filter(|r| Arc::ptr_eq(r, h)).count();
        let alone: Vec<*const Host> = self.removed.iter().filter(|h| Arc::strong_count(h) == listed(h)).map(Arc::as_ptr).collect();
        self.removed.retain(|h| !alone.contains(&Arc::as_ptr(h)));
    }

    /// Graph::heldRemoved: the plugins taken out not freed yet.
    pub fn held_removed(&self) -> usize {
        self.removed.len()
    }

    /// Graph::setLiveGain: slot 1 to 255's gain, from the next block; `ramp` false starts it there. A muted fader's is its
    /// level negative (silent), so a lane that lifts the mute knows the level.
    pub fn set_live_gain(&self, slot: u32, gain: f32, ramp: bool) {
        if slot == 0 || slot as usize >= LIVE_GAINS {
            return;
        }
        let gain = bounded_gain(gain);
        // A jump not yet taken stays one: a part given a fresh slot then moved before the audio thread saw it.
        self.publish_live(slot, gain, if ramp { 0 } else { LIVE_JUMP }, true);
    }

    /// Graph::rampLiveGain: `slot` ramped linearly from `from` to `to` over `frames` samples on the audio thread, in whole
    /// blocks: it lands on `to` at the end of the block its last sample falls in. 0 frames is a one-block ramp from where the
    /// slot stands. Target, length and kind are one word, so the audio thread sees the old request or the whole new one.
    pub fn ramp_live_gain(&self, slot: u32, from: f32, to: f32, frames: u32) {
        if slot == 0 || slot as usize >= LIVE_GAINS {
            return;
        }
        let (from, to) = (bounded_gain(from), bounded_gain(to));
        if let Some(f) = self.exchange.live_ramp_from.get(slot as usize) {
            f.store(from.to_bits(), Relaxed); // published by the word's release
        }
        self.publish_live(slot, to, frames.min(LIVE_JUMP - 1), false);
    }

    fn publish_live(&self, slot: u32, target: f32, code: u32, keep_jump: bool) {
        if let Some(w) = self.exchange.live.get(slot as usize) {
            let next = |was: u64| Some(live_word(target, if keep_jump && (was >> 32) as u32 == LIVE_JUMP { LIVE_JUMP } else { code }));
            let _ = w.fetch_update(Release, Relaxed, next); // always Some: never refused
        }
    }

    /// Graph::liveGainPlaying: a live gain as set, or one a lane moves where the lane has it.
    pub fn live_gain_playing(&self, slot: u8) -> f32 {
        self.live_gains().get(usize::from(slot)).copied().unwrap_or(1.0)
    }

    /// Graph::service: the plans let go freed, each plugin's main-thread work, those taken out but still playing too.
    pub fn service(&mut self) {
        self.collect();
        for node in self.hosts.values() {
            node.host.service();
        }
        for host in &self.removed {
            host.service();
        }
    }

    /// Graph::prepareReplacement: an empty graph like this one, its node IDs going on from here, built beside it and
    /// published whole (publish_replacement). Its own plans go nowhere: it has no audio thread.
    pub fn prepare_replacement(&self) -> Result<Graph, Refused> {
        let (mut next, _) = Graph::with_layout(self.rate, self.max_frames, self.inputs.clone(), self.outputs.clone())?;
        next.next_id = self.next_id;
        next.assets = self.assets;
        next.offline = self.offline;
        Ok(next)
    }

    /// Whether its plugins render offline (ProcessingMode), those it holds and those it loads from now on.
    pub fn offline(&self) -> bool {
        self.offline
    }
    /// Between blocks. On a failure the others follow, and what failed is named.
    pub fn set_offline(&mut self, offline: bool) -> Result<(), String> {
        self.offline = offline;
        self.each_plugin(|host| host.set_offline(offline)).map_err(|failed| format!("Not in the new rendering mode: {failed}"))
    }
    /// `change` made to each plugin the graph holds, once however many nodes it plays; the failures by the plugins' names.
    fn each_plugin(&self, change: impl Fn(&Host) -> Result<(), oscairn_clap_host::Failure>) -> Result<(), String> {
        let mut done = std::collections::BTreeSet::new();
        let mut failed = Vec::new();
        for host in self.hosts.values().map(|n| &n.host).chain(&self.removed) {
            let host = host.context().map_or_else(|| host.clone(), |c| c.engine.host.clone());
            if !done.insert(Arc::as_ptr(&host) as usize) {
                continue;
            }
            if let Err(e) = change(&host) {
                failed.push(format!("{}: {}", host.descriptor(|d| d.name.to_string_lossy().into_owned()), e.message));
            }
        }
        if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
    }

    /// Graph::setAssets: where the plugins it loads from now on resolve sound assets (none: they cannot), and those it
    /// holds. The store outlives every plugin given it.
    pub fn set_assets(&mut self, assets: Option<oscairn_clap_assets>) {
        self.assets = assets;
        for node in self.hosts.values() {
            node.host.set_assets(assets);
        }
    }
    /// The store set_assets gave, for a plugin loaded beside the graph and then added to it.
    pub fn assets(&self) -> Option<oscairn_clap_assets> {
        self.assets
    }

    /// Graph::reserveIds: keep IDs already assigned to a prepared replacement graph so plugins added meanwhile cannot take them.
    pub fn reserve_ids(&mut self, next: &Graph) {
        self.next_id = self.next_id.max(next.next_id);
    }

    /// The live gains as the route edits freeze them: their targets, and one a lane moves where the lane has it.
    fn live_gains(&self) -> [f32; LIVE_GAINS] {
        let (x, lanes) = (&*self.exchange, self.lane_slots());
        std::array::from_fn(|i| {
            let playing = x.live_playing.get(i).filter(|_| lanes.contains(&i)).map(|p| f32::from_bits(p.load(Relaxed)));
            playing.or_else(|| x.live.get(i).map(|w| live_target(w.load(Relaxed)))).unwrap_or(1.0).max(0.0)
        })
    }

    /// Graph::carryOver: each of `ids` taken from `current` as it is (its plugin, counters and meters), retiring, with
    /// its routes (live gains frozen) and its note connections draining.
    pub fn carry_over(&mut self, current: &Graph, ids: &std::collections::BTreeSet<u32>) -> Result<(), Refused> {
        for id in ids {
            if self.hosts.contains_key(id) {
                return Err(Refused("a carried-over node ID is taken"));
            }
            if !current.hosts.contains_key(id) {
                return Err(Refused("no such graph node"));
            }
        }
        for id in ids {
            let Some(mut node) = current.hosts.get(id).cloned() else { continue };
            // Graph::setRetiring: counting starts afresh, not idle until it has been counted. At every change, one already
            // retiring too: the node table's carry_over clears the flag, so setRetiring always gives new counters.
            node.retiring = true;
            let activity = Activity::default();
            activity.sounding.store(u32::MAX, Relaxed);
            node.activity = Arc::new(activity);
            self.hosts.insert(*id, node);
        }
        self.next_id = self.next_id.max(current.next_id); // a replacement prepared ahead: the current graph may have added since
        let (list, live): (Vec<u32>, _) = (ids.iter().copied().collect(), current.live_gains());
        // SAFETY: both graphs' tables, the lists read during the calls.
        unsafe {
            edit::carry_over(self.routes, current.routes, live.as_ptr(), list.as_ptr(), list.len() as u32);
            edit_notes::carry_over(self.notes, current.notes, list.as_ptr(), list.len() as u32);
        }
        Ok(())
    }

    /// Graph::takeNotes: `node` here takes over `from`'s notes in `current`. The input's connection takes the old ledger
    /// (with none, the held notes are released); a retiring source's connection comes along draining.
    pub fn take_notes(&mut self, current: &Graph, from: u32, node: u32) {
        let facts = self.facts();
        // SAFETY: both graphs' tables and this graph's facts.
        unsafe { edit_notes::take_notes(self.notes, &facts, current.notes, from, node) };
    }

    /// Graph::ringOut: `from`'s routes in `current` played through `node`'s ring-out port here; how many it could not.
    pub fn ring_out(&mut self, current: &Graph, from: u32, node: u32) -> Result<usize, Refused> {
        let (facts, live, mut lost) = (self.facts(), current.live_gains(), 0u64);
        // SAFETY: both graphs' tables and this graph's facts.
        refused(unsafe { edit::ring_out(self.routes, &facts, current.routes, live.as_ptr(), from, node, &mut lost) })?;
        Ok(lost as usize)
    }

    /// Graph::fadeRoutes: the output routes from `nodes` (and from `ringing`'s ring-out ports) through live gain `slot`.
    pub fn fade_routes(&mut self, nodes: &std::collections::BTreeSet<u32>, ringing: &std::collections::BTreeSet<u32>, slot: u8) {
        let (a, b): (Vec<u32>, Vec<u32>) = (nodes.iter().copied().collect(), ringing.iter().copied().collect());
        // SAFETY: this graph's table, the lists read during the call.
        unsafe { edit::fade_routes(self.routes, a.as_ptr(), a.len() as u32, b.as_ptr(), b.len() as u32, slot) };
    }
    /// Graph::fadeFrom: what `nodes` feed the output through, faded by live gain `slot`.
    pub fn fade_from(&mut self, nodes: &std::collections::BTreeSet<u32>, slot: u8) {
        let (a, live): (Vec<u32>, _) = (nodes.iter().copied().collect(), self.live_gains());
        // SAFETY: this graph's table, the list and gains read during the call.
        unsafe { edit::fade_from(self.routes, a.as_ptr(), a.len() as u32, slot, live.as_ptr()) };
    }
    /// Graph::unfade: no route through live gain `slot` any more.
    pub fn unfade(&mut self, slot: u8) {
        // SAFETY: this graph's table.
        unsafe { edit::unfade(self.routes, slot) };
    }
    /// Graph::dropRingOut: `node`'s ring-out routes gone (`older`: only the older pair's).
    pub fn drop_ring_out(&mut self, node: u32, older: bool) {
        // SAFETY: this graph's table.
        unsafe { edit::drop_ring_out(self.routes, node, older) };
    }
    /// Graph::ringOutRoutes: how many routes leave `node`'s ring-out port.
    pub fn ring_out_routes(&self, node: u32) -> usize {
        // SAFETY: this graph's table.
        unsafe { edit::ring_out_routes(self.routes, node) as usize }
    }

    /// Graph::publishReplacement: `next` compiled and published in one step, the audio thread taking it as a new
    /// Performance (begin_block's true). `on_publish` runs between the compile and the swap, which cannot fail. The
    /// plugins here that `next` does not hold go to the removed list; one carried over or taken over under another ID
    /// stays in use, and listing it too would keep it alive for ever (collect frees at one owner). The mappings and
    /// control targets are `next`'s from then on, and its nodes the planned ones. `next` is left with this graph's old
    /// nodes, tables and targets.
    pub fn publish_replacement(&mut self, next: &mut Graph, on_publish: impl FnOnce()) -> Result<(), Refused> {
        if next.rate != self.rate || next.max_frames != self.max_frames || next.output_channels != self.output_channels {
            return Err(Refused("Replacement device layout mismatch"));
        }
        // Static hardware/USB input ports (id < 100) must match; dynamic App audio ports (id >= 100) are synced to `self`.
        const DYNAMIC_INPUT_PORT_BASE: u32 = 100;
        if !self.inputs.iter().filter(|p| p.id < DYNAMIC_INPUT_PORT_BASE).eq(next.inputs.iter().filter(|p| p.id < DYNAMIC_INPUT_PORT_BASE)) {
            return Err(Refused("Replacement device layout mismatch"));
        }
        let gone_ports: Vec<u32> = next
            .inputs
            .iter()
            .filter(|p| p.id >= DYNAMIC_INPUT_PORT_BASE && !self.inputs.iter().any(|s| s.id == p.id && s.channels == p.channels))
            .map(|p| p.id)
            .collect();
        for id in gone_ports {
            next.remove_input_port(id);
        }
        for &port in &self.inputs {
            if port.id >= DYNAMIC_INPUT_PORT_BASE && !next.inputs.iter().any(|p| p.id == port.id) {
                next.add_input_port(port)?;
            }
        }
        if next.inputs != self.inputs {
            next.inputs.clone_from(&self.inputs);
            next.input_channels = self.input_channels;
            // SAFETY: `next.routes` is valid and `next.inputs` lives for the call.
            unsafe { edit::reorder_input_ports(next.routes, next.inputs.as_ptr(), next.inputs.len() as u32) };
        }
        next.replacement = self.replacement + 1;
        // What the input plays here fades out as what it plays there fades in, a plugin in both hearing one turn into the other.
        let until = self.exchange.frames.load(Relaxed) + 2 * u64::from(self.max_frames) + u64::from(self.ramp_frames());
        let to = |node: u32| {
            let was = &self.hosts.get(&node)?.host;
            next.hosts.iter().find(|(_, n)| Arc::ptr_eq(&n.host, was)).map(|(&id, _)| id)
        };
        // SAFETY: both graphs' tables.
        let leaving = unsafe { edit::leave_inputs(next.routes, self.routes, &self.live_gains(), until, to) };
        let plan = next.compile()?;
        self.grouped.clone_from(&plan.grouped);
        let staying: Vec<*const Host> = next.hosts.values().map(|n| Arc::as_ptr(&n.host)).collect();
        on_publish();
        let gone = self.hosts.values().filter(|n| !staying.contains(&Arc::as_ptr(&n.host))).map(|n| n.host.clone());
        self.removed.extend(gone.collect::<Vec<_>>());
        std::mem::swap(&mut self.hosts, &mut next.hosts);
        std::mem::swap(&mut self.routes, &mut next.routes);
        std::mem::swap(&mut self.notes, &mut next.notes);
        // The parameter mappings and the controls' targets are the replacement's, as the plan it compiled them into.
        std::mem::swap(&mut self.param_targets, &mut next.param_targets);
        std::mem::swap(&mut self.control_targets, &mut next.control_targets);
        self.inputs_until = if leaving { until } else { 0 };
        self.next_id = next.next_id;
        self.replacement = next.replacement;
        self.planned = self.hosts.iter().map(|(&id, n)| (id, Arc::as_ptr(&n.host))).collect(); // Graph::notePlanned
        let old = self.exchange.pending.swap(Box::into_raw(plan), AcqRel);
        if !old.is_null() {
            // SAFETY: a plan the audio thread never took.
            drop(unsafe { Box::from_raw(old) });
        }
        Ok(())
    }

    /// Graph::noteCost(node): `node`'s own, as the audio thread keeps it (none if not here).
    pub fn note_cost(&self, node: u32) -> Option<NoteCost> {
        Some(Self::cost_of(&self.hosts.get(&node)?.activity))
    }
    /// Graph::noteCost(node, true): its instance's, which a shared instance's sounds have in common and the load guard's
    /// lane is.
    pub fn instance_note_cost(&self, node: u32) -> Option<NoteCost> {
        let n = self.hosts.get(&node)?;
        Some(Self::cost_of(n.host.context_ref().map_or(&*n.activity, |c| &*c.engine.activity)))
    }
    fn cost_of(a: &Activity) -> NoteCost {
        NoteCost {
            rest: f64::from(a.rest.get()),
            per_note: f64::from(a.per_note.get()),
            lane_limit: a.lane_limit.get(),
            lane_took: a.lane_took.get(),
            stolen: a.stolen.load(Relaxed),
            stolen_for_device: a.stolen_for_device.load(Relaxed),
            hard_chokes: a.hard_chokes.load(Relaxed),
            stolen_for_loss: a.faded_for_loss.load(Relaxed),
            lost_blocks: a.lost.load(Relaxed),
            stolen_for_deadline: a.faded_for_deadline.load(Relaxed),
            unfit_blocks: a.unfit.load(Relaxed),
            importance_mismatch: a.importance_mismatch.load(Relaxed),
            held_off: a.held_off.load(Relaxed),
        }
    }
    /// Graph::outputGuard: the output guard's total and current run for `node` (none if not here).
    pub fn output_guard(&self, node: u32) -> (u64, u32) {
        self.hosts.get(&node).map_or((0, 0), |n| {
            let a = &n.activity;
            (a.bad_output.load(Relaxed), a.bad_run.load(Relaxed))
        })
    }

    /// Graph::eventDrops: events lost since the graph was made, past what a plugin's block or the MIDI out holds.
    pub fn event_drops(&self) -> u64 {
        self.exchange.drops.load(Relaxed)
    }

    /// Graph::sounding: voice count currently sounding on `node`, or `u32::MAX` when absent.
    pub fn sounding(&self, node: u32) -> u32 {
        self.hosts.get(&node).map_or(u32::MAX, |n| n.activity.sounding.load(Relaxed))
    }



    /// Graph::silent: `node` sounds nothing, and has slept or been quiet `quiet_frames`. A node not here is silent (the
    /// C++ throws; its callers ask only of nodes there).
    pub fn silent(&self, node: u32, quiet_frames: u64) -> bool {
        self.hosts.get(&node).is_none_or(|n| {
            let a = &n.activity;
            a.sounding.load(Relaxed) == 0 && (a.asleep.load(Relaxed) || a.quiet.load(Relaxed) >= quiet_frames)
        })
    }

    /// Graph::compile, for what this graph holds so far.
    fn compile(&self) -> Result<Box<Plan>, Refused> {
        let mut input = plan::Input {
            ramped: false, // a played change keeps the nodes it reaches out of plugin groups instead (end_routes' ramping)
            worker_groups: env("OSCAIRN_WORKER_GROUPS").is_none_or(|v| v != "0"),
            delays: self.delays_lanes(),
            worker_rest: worker_rest(),
            max_frames: self.max_frames,
            layout_inputs: self.inputs.iter().map(|p| plan::Port { id: p.id, channels: p.channels }).collect(),
            layout_outputs: self.outputs.iter().map(|p| plan::Port { id: p.id, channels: p.channels }).collect(),
            ..Default::default()
        };
        // Hosts, effect groups and note routes numbered by first appearance; each node its own group, a native effect
        // context its source's (Graph::compile's groupIds: one group renders in waves apart). Lanes: the worker audio
        // threads the nodes render on, 0 the engine's own.
        let mut host_ids: Vec<*const Host> = Vec::new();
        let mut lane_ids: Vec<*const c_void> = vec![std::ptr::null()];
        let number = |ids: &mut Vec<*const Host>, p: *const Host| match ids.iter().position(|&q| q == p) {
            Some(i) => i as u32,
            None => {
                ids.push(p);
                ids.len() as u32 - 1
            }
        };
        let mut group_ids: Vec<*const ()> = vec![std::ptr::null()];
        let number_group = |ids: &mut Vec<*const ()>, p: *const ()| match ids.iter().position(|&q| q == p) {
            Some(i) => i as u32,
            None => {
                ids.push(p);
                ids.len() as u32 - 1
            }
        };
        let ports = |h: &Host, input: bool| h.ports(input, |p| p.iter().map(|p| plan::Port { id: p.id, channels: p.channels }).collect());
        // The parameters lanes target, sorted: a node's are listed in its plugin's order.
        let mut targets: Vec<(u32, u32)> = self.param_targets.values().copied().collect();
        targets.extend(self.control_targets.values().flatten().map(|t| (t.target, t.param)));
        targets.sort_unstable();
        let params = |id: u32, h: &Host| -> Vec<plan::Param> {
            h.parameters(|ps| {
                ps.iter()
                    .filter(|p| targets.binary_search(&(id, p.id)).is_ok())
                    .map(|p| plan::Param {
                        id: p.id,
                        minimum: p.minimum,
                        maximum: p.maximum,
                        stepped: p.flags & PARAM_IS_STEPPED != 0,
                        readonly: p.flags & CLAP_PARAM_IS_READONLY != 0,
                    })
                    .collect()
            })
        };
        for (&id, node) in &self.hosts {
            let context = node.host.context();
            let engine = context.as_ref().map(|c| number(&mut host_ids, Arc::as_ptr(&c.engine.host))).unwrap_or(0);
            let group = if let Some(c) = context.as_ref() {
                number_group(&mut group_ids, Arc::as_ptr(&c.engine.group) as *const ())
            } else {
                number_group(&mut group_ids, Arc::as_ptr(&node.group) as *const ())
            };
            let context_bus_channels = node.host.context_bus_count().saturating_mul(2);
            let (engine_inputs, engine_outputs, engine_buses) = if let Some(c) = context.as_ref() {
                let port_out = count_channels(&c.engine.host, false)?;
                let engine_ctx = c.engine.host.context_bus_count();
                let engine_outputs = port_out.wrapping_add(engine_ctx.saturating_mul(2));
                let engine_buses = c.engine.host.ports(false, |ps| {
                    if engine_ctx > 0 {
                        let mut main_offset = 0u32;
                        let mut main_channels = ps.first().map_or(0, |p| p.channels);
                        let mut offset = 0u32;
                        for p in ps {
                            if p.flags & clap_sys::ext::audio_ports::CLAP_AUDIO_PORT_IS_MAIN != 0 {
                                main_offset = offset;
                                main_channels = p.channels;
                                break;
                            }
                            offset = offset.wrapping_add(p.channels);
                        }
                        let mut buses = Vec::with_capacity(1 + engine_ctx as usize);
                        buses.push((main_offset, main_channels));
                        for k in 0..engine_ctx {
                            buses.push((port_out.wrapping_add(k.saturating_mul(2)), 2));
                        }
                        buses
                    } else {
                        let mut offset = 0u32;
                        ps.iter()
                            .map(|p| {
                                let entry = (offset, p.channels);
                                offset = offset.wrapping_add(p.channels);
                                entry
                            })
                            .collect()
                    }
                });
                (count_channels(&c.engine.host, true)?, engine_outputs, engine_buses)
            } else {
                (0, 0, Vec::new())
            };
            input.nodes.push(plan::Node {
                id,
                host: number(&mut host_ids, Arc::as_ptr(&node.host)),
                group,
                retiring: node.retiring,
                audio_inputs: node.audio_inputs,
                audio_outputs: node.audio_outputs,
                inputs: ports(&node.host, true),
                outputs: ports(&node.host, false),
                rings_out: node.host.rings_out(),
                context_bus_channels,
                context: context.is_some(),
                engine,
                bus: context.as_ref().map_or(0, |c| c.bus),
                channel: context.as_ref().map_or(0, |c| c.channel),
                engine_inputs,
                engine_outputs,
                engine_buses,
                params: params(id, &node.host),
                lane: {
                    let lane = node.host.lane();
                    match lane_ids.iter().position(|&l| l == lane) {
                        Some(i) => i as u32,
                        None => {
                            lane_ids.push(lane);
                            lane_ids.len() as u32 - 1
                        }
                    }
                },
                // A played change's ramp keeps only the nodes it reaches out of plugin groups (edit.rs's ramping).
                // SAFETY: this graph's table.
                groupable: node.host.groupable() && !unsafe { edit::ramping(self.routes, id) },
                late: node.host.one_block_late(),
            });
        }
        let planned = {
            let mut data = std::ptr::null();
            // SAFETY: this graph's table; the list lives until its next edit, after this compile.
            unsafe {
                let n = edit::planned(self.routes, &mut data); // with a played change's routes ending
                edit::slice(data, n)
            }
        };
        for r in planned {
            input.routes.push(plan::Route {
                from: plan::Endpoint { node: r.from.node, port: r.from.port, channel: r.from.channel },
                to: plan::Endpoint { node: r.to.node, port: r.to.port, channel: r.to.channel },
                channels: r.channels,
                gain: r.gain,
                live: r.live,
            });
        }
        let edges = self.note_edges();
        let draining = self.draining();
        let mut route_ids: Vec<*mut crate::route::NoteRoute> = Vec::new();
        for e in edges {
            let route = match route_ids.iter().position(|&r| r == e.ledger) {
                Some(i) => i as u32,
                None => {
                    route_ids.push(e.ledger);
                    route_ids.len() as u32 - 1
                }
            };
            // SAFETY: the edge's zones, alive with the table.
            let part = unsafe { edit::slice(e.zones, e.zone_count) }.first().map_or(0, |z| z.part);
            input.notes.push(plan::NoteEdge {
                from: e.from,
                to: e.to,
                route,
                zones: e.zone_count,
                part,
                draining: draining.binary_search(&(e.from, e.to)).is_ok(),
            });
        }
        let harmony_list = self.staged_harmonies();
        // SAFETY: each harmony's nodes, alive with the table.
        input.harmonies = harmony_list.iter().map(|h| unsafe { edit::slice(h.nodes, h.node_count) }.to_vec()).collect();
        let tap_list = self.staged_taps();
        input.taps = tap_list.iter().map(|t| t.from).collect();
        input.mappings = self.param_targets.iter().map(|(&(source, lane), &(target, param))| plan::Mapping { source, lane, target, param }).collect();
        let lanes: Vec<&Vec<ControlTarget>> = self.control_targets.values().collect();
        input.controls = self
            .control_targets
            .iter()
            .map(|(&(source, lane), list)| plan::ControlLane {
                source,
                lane,
                targets: list.iter().map(|t| plan::ControlTarget { target: t.target, param: t.param, yields: t.yields }).collect(),
            })
            .collect();
        let mut out = plan::Output::default();
        plan::plan(&input, &mut out).map_err(|f| Refused(f.message()))?;

        let hosted = |id: u32| self.hosts.get(&id).ok_or(Refused(plan::Fail::Range.message()));
        // The ledgers first, so the plan frees them after what names them.
        // SAFETY: this graph's table.
        let held = unsafe { edit_notes::hold(self.notes) };
        let mut plan = Box::new(Plan {
            run: null_mut(),
            audio: null_mut(),
            notes: null_mut(),
            steps: Vec::new(),
            held,
            replacement: self.replacement,
            ramp_gains: false,
            grouped: out.grouped.clone(),
            // The staged routes, not the planned: one a played change took out is only fading.
            heard: self.staged_routes().iter().filter(|r| r.from.node == GRAPH_INPUT).map(|r| r.from.port).collect(),
            input_ports: self.inputs.clone(),
        });
        #[allow(clippy::type_complexity)]
        let mut audio_steps: Vec<(
            *const c_void,
            &plan::Step,
            *mut oscairn_peaks,
            *mut oscairn_activity,
            Vec<oscairn_audio_route>,
            Vec<oscairn_bus>,
            Vec<oscairn_context>,
        )> = Vec::new();
        for s in &out.steps {
            let n = hosted(s.node)?;
            let (host, activity, peaks, contexts) = if s.shared {
                let c = n.host.context().ok_or(Refused(plan::Fail::Range.message()))?;
                let mut contexts = Vec::new();
                for x in &s.contexts {
                    let cn = hosted(x.node)?;
                    if cn.host.context().is_none() {
                        return Err(Refused(plan::Fail::Range.message()));
                    }
                    contexts.push(ContextStep {
                        host: cn.host.clone(),
                        activity: cn.activity.clone(),
                        peaks: cn.peaks.clone(),
                        channel: x.channel,
                        offset: x.offset,
                        channels: x.channels,
                        id: x.node,
                    });
                }
                (c.engine.host.clone(), c.engine.activity.clone(), None, contexts)
            } else {
                (n.host.clone(), n.activity.clone(), Some(n.peaks.clone()), Vec::new())
            };
            let buses: Vec<oscairn_bus> = contexts
                .iter()
                .map(|c| oscairn_bus {
                    offset: c.offset,
                    channels: c.channels,
                    peaks: Some(crate::Shared::new(&*c.peaks)),
                    activity: Some(crate::Shared::new(&*c.activity)),
                })
                .collect();
            let core_contexts: Vec<oscairn_context> = contexts
                .iter()
                .map(|c| oscairn_context {
                    channel: c.channel,
                    activity: Arc::as_ptr(&c.activity).cast_mut().cast(),
                    id: c.id,
                })
                .collect();
            let host_ptr: *const c_void = Arc::as_ptr(&host).cast();
            let peaks_ptr: *mut oscairn_peaks =
                peaks.as_ref().map_or(std::ptr::null_mut(), |p| Arc::as_ptr(p).cast_mut().cast());
            let activity_ptr: *mut oscairn_activity = Arc::as_ptr(&activity).cast_mut().cast();
            let routes = s.sources.iter().map(audio_route).collect::<Vec<_>>();
            plan.steps.push(Step {
                node: s.node,
                host,
                fused: s
                    .fused
                    .iter()
                    .map(|f| Fuse { source: usize::try_from(f.source).unwrap_or(usize::MAX), from: f.from, to: f.to, gain: f.gain, live: f.live, first: f.first })
                    .collect(),
                _activity: activity,
                _peaks: peaks,
                contexts,
                inputs: s.audio_inputs,
                outputs: s.audio_outputs,
                buffers_in: std::ptr::null(),
                buffers_out: std::ptr::null(),
                _output_ptrs: Vec::new(),
            });
            audio_steps.push((host_ptr, s, peaks_ptr, activity_ptr, routes, buses, core_contexts));
        }
        let steps: Vec<oscairn_audio_step> = audio_steps
            .iter()
            .map(|(host, s, peaks, activity, routes, buses, _)| oscairn_audio_step {
                host: *host,
                inputs: s.audio_inputs,
                outputs: s.audio_outputs,
                metered: s.audio_outputs - if s.ring_out { RING_OUT_CHANNELS } else { 0 } - s.context_bus_channels,
                peaks: *peaks,
                activity: *activity,
                routes: routes.as_ptr(),
                route_count: routes.len() as u32,
                buses: buses.as_ptr(),
                bus_count: buses.len() as u32,
            })
            .collect();
        let outputs: Vec<oscairn_audio_route> = out.outputs.iter().map(audio_route).collect();
        // SAFETY: the arrays above, read during the call.
        plan.audio = unsafe {
            crate::rust_core_audio_new(steps.as_ptr(), steps.len() as u32, outputs.as_ptr(), outputs.len() as u32, self.input_channels, self.output_channels, self.max_frames)
        };
        for (i, (step, s)) in plan.steps.iter_mut().zip(&out.steps).enumerate() {
            // SAFETY: the plan's audio, and one of its steps.
            unsafe {
                step.buffers_in = crate::rust_core_audio_buffers(plan.audio, i as i32, false);
                step.buffers_out = crate::rust_core_audio_buffers(plan.audio, i as i32, true);
            }
            // A non-shared draft-5 plugin ringing out leaves its context-bus slots null so the host passes
            // context_outputs(null, 0) instead of diverting an incoming sound with output_bus > 0 off Main.
            if !s.shared && s.ring_out && s.context_bus_channels != 0 && !step.buffers_out.is_null() {
                let n = s.audio_outputs as usize;
                // SAFETY: `rust_core_audio_buffers` returns `s.audio_outputs` pointers for this step.
                let mut ptrs = unsafe { std::slice::from_raw_parts(step.buffers_out, n) }.to_vec();
                let ctx_end = n.saturating_sub(RING_OUT_CHANNELS as usize);
                let ctx_start = ctx_end.saturating_sub(s.context_bus_channels as usize);
                for slot in ptrs.get_mut(ctx_start..ctx_end).into_iter().flatten() {
                    *slot = std::ptr::null_mut();
                }
                step.buffers_out = ptrs.as_ptr();
                step._output_ptrs = ptrs;
            }
        }
        // The notes, then the block around them.
        let zones: Vec<Vec<Zones>> = out
            .steps
            .iter()
            .map(|s| {
                s.notes
                    .iter()
                    .map(|ns| {
                        let e = edges.get(ns.edge as usize);
                        // SAFETY: the edge's zones, alive with the table.
                        e.map_or_else(Zones::default, |e| Zones::of(unsafe { edit::slice(e.zones, e.zone_count) }))
                    })
                    .collect()
            })
            .collect();
        let peers: Vec<Vec<Vec<*mut oscairn_route>>> = out
            .steps
            .iter()
            .map(|s| s.notes.iter().map(|ns| ns.peers.iter().filter_map(|&p| edges.get(p as usize)).map(|e| e.ledger).collect()).collect())
            .collect();
        let sources: Vec<Vec<oscairn_source>> = out
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| {
                s.notes
                    .iter()
                    .enumerate()
                    .filter_map(|(k, ns)| {
                        let (z, p) = (zones.get(i)?.get(k)?, peers.get(i)?.get(k)?);
                        Some(oscairn_source {
                            route: edges.get(ns.edge as usize)?.ledger,
                            zones: z,
                            peers: p.as_ptr(),
                            peer_count: p.len() as u32,
                            channel: ns.channel,
                            draining: ns.draining,
                            from: ns.step,
                        })
                    })
                    .collect()
            })
            .collect();
        let links: Vec<Vec<oscairn_link>> = out.steps.iter().map(|s| s.next.iter().map(|l| oscairn_link { step: l.step, gain: l.gain }).collect()).collect();
        let lane_routes: Vec<Vec<oscairn_lane_route>> = out
            .steps
            .iter()
            .map(|s| {
                s.routes
                    .iter()
                    .map(|r| oscairn_lane_route {
                        lane: r.lane,
                        target: r.target,
                        param: r.param,
                        minimum: r.minimum,
                        maximum: r.maximum,
                        stepped: r.stepped,
                        notes: r.notes,
                        channel: r.channel,
                        control: r.control,
                        delayed: r.delayed,
                    })
                    .collect()
            })
            .collect();
        let mut core_steps = Vec::new();
        for (i, s) in out.steps.iter().enumerate() {
            let (Some((host, _, _, activity, _, _, contexts)), Some(src), Some(next), Some(routes)) = (audio_steps.get(i), sources.get(i), links.get(i), lane_routes.get(i))
            else {
                return Err(Refused(plan::Fail::Range.message()));
            };
            core_steps.push(oscairn_step {
                activity: *activity,
                sources: src.as_ptr(),
                source_count: src.len() as u32,
                contexts: contexts.as_ptr(),
                context_count: contexts.len() as u32,
                lane: s.lane,
                in_process: s.in_process,
                late_lane: s.late,
                next: next.as_ptr(),
                next_count: next.len() as u32,
                host: *host,
                id: s.node,
                harmony: s.harmony,
                lane_routes: routes.as_ptr(),
                lane_route_count: routes.len() as u32,
                lanes_in: s.lanes_in,
                may_rest: s.may_rest,
            });
        }
        // The controls the steps' lane routes name, by index: each its path of curves (the run copies them).
        let mut chosen = Vec::new();
        for &(lane, target) in &out.controls {
            chosen.push(lanes.get(lane as usize).and_then(|l| l.get(target as usize)).ok_or(Refused(plan::Fail::Range.message()))?);
        }
        let paths: Vec<Vec<oscairn_curve>> = chosen
            .iter()
            .map(|c| {
                c.path
                    .iter()
                    .map(|k| oscairn_curve {
                        kind: k.kind,
                        start: k.start,
                        end: k.end,
                        shift: k.shift,
                        low: k.low,
                        high: k.high,
                        exponent: k.exponent,
                        points: k.points.as_ptr(),
                        point_count: k.points.len() as u32,
                    })
                    .collect()
            })
            .collect();
        let controls: Vec<oscairn_control> = chosen
            .iter()
            .zip(&paths)
            .map(|(c, p)| oscairn_control { path: p.as_ptr(), count: p.len() as u32, origin: c.origin, modulate: c.modulate })
            .collect();
        // Each part's harmony: its held chord's ledger and zones (at most eight, as NoteZones holds), its key.
        // SAFETY: each harmony's zones, alive with the table.
        let harmony_zones: Vec<Zones> = harmony_list.iter().map(|h| Zones::of(unsafe { edit::slice(h.zones, h.zone_count) })).collect();
        let harmonies: Vec<oscairn_harmony_source> = harmony_list
            .iter()
            .zip(&harmony_zones)
            .map(|(h, z)| oscairn_harmony_source {
                route: h.ledger,
                zones: z,
                input: h.input,
                root: h.root,
                scale: h.scale,
                last: h.last.cast(),
                key: h.key,
                node_count: h.node_count,
                nodes: h.nodes,
            })
            .collect();
        // The taps to hardware MIDI outputs, each reading the step of the node it leaves.
        // SAFETY: each tap's zones, alive with the table.
        let tap_zones: Vec<Zones> = tap_list.iter().map(|t| Zones::of(unsafe { edit::slice(t.zones, t.zone_count) })).collect();
        let mut taps = Vec::with_capacity(out.taps.len());
        for &(tap, step) in &out.taps {
            let (t, zones) = tap_list.get(tap as usize).zip(tap_zones.get(tap as usize)).ok_or(Refused(plan::Fail::Range.message()))?;
            taps.push(oscairn_tap { step, route: t.ledger, zones, ports: t.ports, channel: t.channel, key: t.key });
        }
        let mut budgeted = vec![false; core_steps.len()];
        // SAFETY: the arrays above, read during the calls; the routes and activities they name live as long as the plan.
        unsafe {
            plan.notes = crate::rust_core_notes_new(core_steps.as_ptr(), core_steps.len() as u32, out.lanes, budgeted.as_mut_ptr());
            plan.run = crate::rust_core_run_new(
                plan.notes,
                plan.audio,
                core_steps.as_ptr(),
                budgeted.as_ptr(),
                core_steps.len() as u32,
                out.waves.as_ptr(),
                out.waves.len() as u32,
                harmonies.as_ptr(),
                harmonies.len() as u32,
                taps.as_ptr(),
                taps.len() as u32,
                controls.as_ptr(),
                controls.len() as u32,
            );
        }
        Ok(plan)
    }
}

/// A live gain within what a route takes (edit.rs, 16), as a document's level may be any number; NaN is silence.
fn bounded_gain(gain: f32) -> f32 {
    if gain.is_nan() { 0.0 } else { gain.clamp(-16.0, 16.0) }
}

fn audio_route(r: &plan::AudioRoute) -> oscairn_audio_route {
    oscairn_audio_route { source: r.source, from: r.from, to: r.to, gain: r.gain, live: r.live }
}

/// worker::workerRest (OSCAIRN_WORKER_REST, read once): "0" never, "disabled", else all; as realtime.h numbers them.
fn worker_rest() -> u8 {
    static REST: OnceLock<u8> = OnceLock::new();
    *REST.get_or_init(|| match std::env::var("OSCAIRN_WORKER_REST").unwrap_or_default().as_str() {
        "0" => 2,
        "disabled" => 0,
        _ => 1,
    })
}

static START_CLOCK: OnceLock<Instant> = OnceLock::new();

impl Drop for Graph {
    fn drop(&mut self) {
        // SAFETY: this graph's tables, freed once; the plans holding ledgers keep them (edit_notes::hold).
        unsafe {
            edit::destroy(self.routes);
            edit_notes::destroy(self.notes);
        }
    }
}

// The facts the edits ask of this graph (graph.cpp's GraphFacts); the context is the graph, read during an edit.
fn graph_of<'a>(c: *mut c_void) -> &'a Graph {
    // SAFETY: Graph::facts's context, the graph making the edit, alive and unchanged during it.
    unsafe { &*c.cast::<Graph>() }
}
unsafe extern "C" fn fact_exists(c: *mut c_void, id: u32) -> bool {
    graph_of(c).hosts.contains_key(&id)
}
unsafe extern "C" fn fact_ports(c: *mut c_void, id: u32, outputs: bool, out: *mut Port, capacity: u32) -> u32 {
    let Some(n) = graph_of(c).hosts.get(&id) else { return 0 };
    n.host.ports(!outputs, |p| {
        for (i, port) in p.iter().take(capacity as usize).enumerate() {
            // SAFETY: room for `capacity` ports (slice's contract).
            unsafe { *out.add(i) = Port { id: port.id, channels: port.channels } };
        }
        p.len() as u32
    })
}
unsafe extern "C" fn fact_main_ports(c: *mut c_void, id: u32, input: bool, out: *mut u32, capacity: u32) -> u32 {
    let main = graph_of(c).hosts.get(&id).and_then(|n| n.host.main_ports(input).ok()).unwrap_or_default();
    // SAFETY: room for `capacity` IDs.
    unsafe { std::ptr::copy_nonoverlapping(main.as_ptr(), out, main.len().min(capacity as usize)) };
    main.len() as u32
}
unsafe extern "C" fn fact_rings_out(c: *mut c_void, id: u32) -> bool {
    graph_of(c).hosts.get(&id).is_some_and(|n| n.host.rings_out())
}
unsafe extern "C" fn fact_channels(c: *mut c_void, id: u32, outputs: bool) -> u32 {
    graph_of(c).hosts.get(&id).map_or(0, |n| if outputs { n.audio_outputs } else { n.audio_inputs })
}
unsafe extern "C" fn fact_retiring(c: *mut c_void, id: u32) -> bool {
    graph_of(c).hosts.get(&id).is_some_and(|n| n.retiring)
}
unsafe extern "C" fn fact_note_ports(c: *mut c_void, id: u32, outputs: bool) -> u32 {
    graph_of(c).hosts.get(&id).map_or(0, |n| if outputs { n.host.note_output_ports() } else { n.host.note_input_ports() })
}

/// PluginHost::maxGroupRoutes: a node's routes at most, its channels' (OSCAIRN_WORKER_MAX_FUSED).
const MAX_GROUP_ROUTES: usize = OSCAIRN_WORKER_MAX_FUSED as usize;
/// One block's plugin calls (graph.cpp's Calls): the plan playing, the block's frames, transport and optional listener.
struct Calls<'a> {
    plan: *const Plan,
    frames: u32,
    transport: *const clap_event_transport,
    listener: Option<&'a mut dyn Listener>,
    live_from: *const f32,
    live_to: *const f32,
}
fn step<'a>(c: *mut c_void, s: u32) -> Option<&'a Step> {
    // SAFETY: the Calls of the block running, its plan alive for the block.
    let calls = unsafe { &*c.cast::<Calls>() };
    // SAFETY: as above.
    unsafe { &*calls.plan }.steps.get(s as usize)
}
fn calls<'a>(c: *mut c_void) -> &'a Calls<'a> {
    // SAFETY: as `step`.
    unsafe { &*c.cast::<Calls>() }
}
// An in-process plugin as PluginHost's defaults and ClapHost answer for it.
unsafe extern "C-unwind" fn p_sent(c: *mut c_void, s: u32, n: *mut u32) -> *const oscairn_event {
    let events = step(c, s).map_or(&[][..], |st| st.host.output_events());
    // SAFETY: the core's count, writable.
    unsafe { *n = events.len() as u32 };
    events.as_ptr().cast()
}
/// A step's block handed to its worker, to be taken by p_finish; false where it renders in p_render, on this thread.
/// RFC 0045's plugin groups: a step rendered in its sources' round trip, handed its routes with the block's live gain
/// products, as the core's mix takes them.
unsafe extern "C-unwind" fn p_start(c: *mut c_void, s: u32, e: *const oscairn_event, n: u32) -> bool {
    let (Some(st), cx) = (step(c, s), calls(c)) else { return false };
    if st.fused.is_empty() {
        // SAFETY: the step's buffers in the plan's audio, kept until p_finish; the core's events and the block's transport.
        return unsafe { st.host.start_process(st.buffers_in.cast(), st.inputs, st.buffers_out, st.outputs, cx.frames, e.cast(), n, cx.transport) };
    }
    // SAFETY: the block's plan.
    let plan = unsafe { &*cx.plan };
    let mut routes = [GroupRoute::EMPTY; MAX_GROUP_ROUTES];
    let mut count = 0;
    for f in st.fused.iter().take(MAX_GROUP_ROUTES) {
        let Some(source) = plan.steps.get(f.source) else { continue };
        let Some(w) = source.host.as_worker() else { continue };
        let (mut start, mut end) = (1f32, 1f32);
        for &slot in f.live.iter().filter(|&&slot| slot != 0) {
            // SAFETY: the graph's live gains, LIVE_GAINS each; a slot is below that (the plan's).
            unsafe {
                start *= *cx.live_from.add(usize::from(slot));
                end *= *cx.live_to.add(usize::from(slot));
            }
        }
        if let Some(r) = routes.get_mut(count) {
            *r = w.route(source.buffers_out.cast(), source.outputs, f.from, f.to, f.gain, start, end, f.live[0] != 0, f.first);
            count += 1;
        }
    }
    // SAFETY: as above; each route's source a worker the plan holds.
    unsafe { st.host.start_grouped(routes.get(..count).unwrap_or_default(), st.buffers_in.cast(), st.inputs, st.buffers_out, st.outputs, cx.frames, e.cast(), n, cx.transport) }
}
unsafe extern "C-unwind" fn p_finish(c: *mut c_void, s: u32) -> bool {
    step(c, s).is_some_and(|st| st.host.finish_process())
}
unsafe extern "C-unwind" fn p_late(c: *mut c_void, s: u32) -> bool {
    step(c, s).is_some_and(|st| st.host.one_block_late())
}
unsafe extern "C-unwind" fn p_kept(c: *mut c_void, s: u32) -> bool {
    step(c, s).is_some_and(|st| st.host.events_kept())
}
unsafe extern "C-unwind" fn p_render(c: *mut c_void, s: u32, e: *const oscairn_event, n: u32) -> bool {
    let (Some(st), cx) = (step(c, s), calls(c)) else { return false };
    // SAFETY: the step's buffers in the plan's audio, the core's events for the call, the block's transport; this thread
    // is the plugin's audio thread.
    unsafe { st.host.process(st.buffers_in.cast(), st.inputs, st.buffers_out, st.outputs, cx.frames, e.cast(), n, cx.transport) }
}
unsafe extern "C-unwind" fn p_panic(c: *mut c_void, s: u32) {
    if let Some(st) = step(c, s) {
        st.host.panic();
    }
}
unsafe extern "C-unwind" fn p_was_reset(c: *mut c_void, s: u32) -> bool {
    step(c, s).is_some_and(|st| st.host.was_reset())
}
unsafe extern "C-unwind" fn p_asleep(c: *mut c_void, s: u32) -> bool {
    step(c, s).is_some_and(|st| st.host.asleep())
}
unsafe extern "C-unwind" fn p_own_voices(c: *mut c_void, s: u32) -> bool {
    step(c, s).is_some_and(|st| st.host.voice_budget())
}
unsafe extern "C-unwind" fn p_honors_volume(c: *mut c_void, s: u32) -> bool {
    step(c, s).is_some_and(|st| st.host.honors_volume())
}
unsafe extern "C-unwind" fn p_missed(c: *mut c_void, s: u32) -> u64 {
    step(c, s).map_or(0, |st| st.host.missed_blocks())
}
unsafe extern "C-unwind" fn p_took(c: *mut c_void, s: u32) -> f64 {
    step(c, s).map_or(0.0, |st| st.host.block_microseconds())
}
unsafe extern "C-unwind" fn p_voices(c: *mut c_void, s: u32, cost: *mut f64, notes: *mut *const oscairn_voice_budget_note_t, count: *mut u32) -> u32 {
    let Some(st) = step(c, s) else { return 0 };
    let (voices, c_, n, k) = st.host.voice_report();
    // SAFETY: the core's out-parameters, writable.
    unsafe {
        *cost = c_;
        *notes = n.cast();
        *count = k;
    }
    voices
}
unsafe extern "C-unwind" fn p_importance(c: *mut c_void, s: u32, lists: *mut *const oscairn_voice_budget_importance_t) -> u32 {
    let Some(st) = step(c, s) else { return 0 };
    let (l, n) = st.host.importance_report();
    // SAFETY: as p_voices.
    unsafe { *lists = l.cast() };
    n
}
unsafe extern "C-unwind" fn p_set_limits(c: *mut c_void, s: u32, limit: u32, contexts: *const oscairn_voice_budget_context_t, n: u32) {
    if let Some(st) = step(c, s) {
        // SAFETY: the core's `n` contexts, readable during the call.
        st.host.set_voice_limits(limit, unsafe { edit::slice(contexts.cast(), n) });
    }
}
unsafe extern "C-unwind" fn p_sound(c: *mut c_void, s: u32, k: u32) -> u32 {
    step(c, s)
        .and_then(|st| st.contexts.get(k as usize))
        .and_then(|cx| cx.host.context_ref())
        .map_or(0, |context| context.sound())
}
unsafe extern "C-unwind" fn p_parameters(c: *mut c_void, s: u32, k: u32, emit: oscairn_emit, event_context: *mut c_void) {
    let (Some(st), Some(emit)) = (step(c, s), emit) else { return };
    let Some(cx) = st.contexts.get(k as usize) else { return };
    let Some(context) = cx.host.context_ref() else { return };
    context.take_parameters(|event| {
        // SAFETY: `event` is one of the context queue's events and `event_context` is the core's callback context.
        unsafe { emit(event_context, event as *const Event as *const oscairn_event) }
    });
}
unsafe extern "C-unwind" fn p_listen(c: *mut c_void, node: u32, events: *const oscairn_event, count: u32, sent: bool) {
    if count == 0 || events.is_null() {
        return;
    }
    // SAFETY: `c` is `&mut Calls` from `process_with_listener` with `parallel: false`, so callbacks
    // run sequentially on the audio thread and no other reference to `Calls` is live during this call.
    let cx = unsafe { &mut *c.cast::<Calls<'_>>() };
    if let Some(listener) = cx.listener.as_deref_mut() {
        // SAFETY: `events` points to `count` initialized `oscairn_event`s (same layout as `Event`) for this call.
        let slice = unsafe { std::slice::from_raw_parts(events.cast::<Event>(), count as usize) };
        listener.events(node, slice, sent);
    }
}
unsafe extern "C-unwind" fn p_now(_: *mut c_void) -> i64 {
    now()
}
/// realtime.h's workerDeadline for this wave's workers, on the calling audio thread.
unsafe extern "C-unwind" fn p_deadline(_: *mut c_void, at: i64, only: bool) {
    crate::worker_host::face::set_worker_deadline(at, only);
}
unsafe extern "C-unwind" fn p_helpers(_: *mut c_void, count: u32, job: oscairn_job, context: *mut c_void) {
    if let Some(job) = job {
        for k in 0..count {
            // SAFETY: the core's job and its context, for each of its `count` steps.
            unsafe { job(context, k) };
        }
    }
}
/// PluginHost::rest (an in-process plugin is never rested); never while a source was handed this block: its input in
/// the engine is not that block's yet.
unsafe extern "C-unwind" fn p_rest(c: *mut c_void, s: u32, frames: u32) -> bool {
    let Some(st) = step(c, s) else { return false };
    // SAFETY: the block's plan.
    let plan = unsafe { &*calls(c).plan };
    let handed = st.fused.iter().any(|f| plan.steps.get(f.source).is_some_and(|x| x.host.handed()));
    !handed && st.host.rest(frames)
}
unsafe extern "C-unwind" fn p_waited(c: *mut c_void, s: u32, cpu: *mut f32) -> f32 {
    let (c_, wait) = step(c, s).map_or((-1.0, -1.0), |st| st.host.block_times());
    // SAFETY: the core's out-parameter.
    unsafe { *cpu = c_ };
    wait
}
/// The table for one block's calls.
fn plugins(context: *mut c_void) -> oscairn_plugins {
    oscairn_plugins {
        context,
        sent: Some(p_sent),
        start: Some(p_start),
        render: Some(p_render),
        finish: Some(p_finish),
        late: Some(p_late),
        panic: Some(p_panic),
        kept: Some(p_kept),
        was_reset: Some(p_was_reset),
        asleep: Some(p_asleep),
        own_voices: Some(p_own_voices),
        honors_volume: Some(p_honors_volume),
        missed: Some(p_missed),
        took: Some(p_took),
        voices: Some(p_voices),
        importance: Some(p_importance),
        set_limits: Some(p_set_limits),
        sound: Some(p_sound),
        parameters: Some(p_parameters),
        listen: Some(p_listen),
        now: Some(p_now),
        deadline: Some(p_deadline),
        helpers: Some(p_helpers),
        rest: Some(p_rest),
        waited: Some(p_waited),
    }
}

impl GraphAudio {
    /// realtime.h's callbackDeadline for the blocks of this callback: steady_clock nanoseconds (0: none, as a host without a
    /// device leaves it), its start plus the period less the engine's own reserve. The host's device callback.
    pub fn set_callback_deadline(&mut self, at: i64) {
        self.callback_deadline = at;
    }
    /// Graph::setParallel (RFC 0034): from the next block, a wave's workers started together (the default) or one after another.
    pub fn set_parallel(&mut self, parallel: bool) {
        self.parallel = parallel;
    }
    /// Graph::beginBlock: the newest plan adopted, if there is room to hand the playing one back. True: it is a
    /// replacement (publish_replacement's, a new Performance; the transport starts again).
    pub fn begin_block(&mut self) -> bool {
        let x = &*self.exchange;
        let rate = f64::from_bits(x.rate.load(Acquire));
        if rate != self.rate {
            self.rate = rate;
        }
        let (head, tail) = (x.head.load(Relaxed), x.tail.load(Acquire));
        if !self.current.is_null() && head - tail == RETIRED {
            return false;
        }
        let plan = x.pending.swap(null_mut(), AcqRel);
        if plan.is_null() {
            return false;
        }
        // SAFETY: plans this thread holds (Exchange's contract).
        let replacement = unsafe {
            if self.current.is_null() {
                (*plan).replacement != 0
            } else {
                (*self.current).replacement != (*plan).replacement
            }
        };
        let mut adopted = Ok(());
        if !self.current.is_null() {
            // SAFETY: two live plans, this thread's (Exchange's contract).
            adopted = catch_unwind(AssertUnwindSafe(|| unsafe {
                crate::rust_core_run_adopt(
                    (*plan).run,
                    (*self.current).run,
                    (*plan).ramp_gains,
                    ((self.rate * 0.005) as u32).max(1),
                    self.midi.as_mut_ptr(),
                    &mut self.midi_count,
                    x.drops.as_ptr(),
                );
            }));
            if let Some(slot) = x.retired.get(head % RETIRED) {
                slot.store(self.current, Relaxed);
            }
            x.head.store(head + 1, Release);
        }
        if replacement && !self.current.is_null() {
            // Its input routes begin at nothing; the last one's go on from where they were.
            let (into, out) = (usize::from(INPUT_IN), usize::from(INPUT_OUT));
            self.live_to[out] = self.live_to[into];
            self.live_to[into] = 0.0;
            self.live_remaining[out] = ((self.rate * 0.005) as u32).max(1);
            self.live_remaining[into] = self.live_remaining[out];
        }
        self.current = plan;
        if let Err(panic) = adopted {
            resume_unwind(panic); // with the new plan playing and the old one handed back: neither is lost
        }
        replacement
    }

    /// Whether the plan playing routes the graph input's audio port `port` anywhere, whatever the route's gain (audio thread).
    pub fn hears_input(&self, port: u32) -> bool {
        // SAFETY: null, or the plan playing, this thread's until the next `begin_block`.
        unsafe { self.current.as_ref() }.is_some_and(|plan| plan.heard.contains(&port))
    }

    /// The layout input ports compiled into the currently playing plan, in channel-offset order (audio thread).
    pub fn input_ports(&self) -> &[Port] {
        // SAFETY: null, or the plan playing, this thread's until the next `begin_block`.
        unsafe { self.current.as_ref() }.map_or(&[], |plan| plan.input_ports.as_slice())
    }

    /// Graph::panicInput: the next block releases every note the graph input holds (audio thread).
    pub fn panic_input(&mut self) {
        self.panic_input = true;
    }
    /// Inputs that went away, a bit each: the wheels and pedals of theirs that stay where they were left are at rest from the next
    /// block, as nothing will move them back (audio thread).
    pub fn sources_gone(&mut self, sources: u64) {
        self.gone |= sources;
    }
    /// Graph::panicNotes: the next block resets every plugin that takes notes too (audio thread).
    pub fn panic_notes(&mut self) {
        self.panic_notes = true;
    }
    /// Every plugin of the plan playing is reset at its next block, those that take no notes too: an effect's tail
    /// (audio thread).
    pub fn reset_plugins(&self) {
        // SAFETY: null, or the plan playing, this thread's until the next `begin_block`.
        if let Some(plan) = unsafe { self.current.as_ref() } {
            plan.steps.iter().for_each(|s| s.host.panic());
        }
    }

    /// Graph::audioOutput: the last block's output channel `channel` (in port order) for `node`, or `None`.
    /// Audio thread only; allocates nothing and takes no locks.
    pub fn audio_output(&self, node: u32, channel: u32, frames: u32) -> Option<&[f32]> {
        if self.current.is_null() || node == GRAPH_INPUT || node == GRAPH_OUTPUT || frames > self.max_frames {
            return None;
        }
        // SAFETY: `self.current` is owned by `GraphAudio` for the current block; its output buffers
        // stay alive until the next `begin_block` retires the plan.
        let plan = unsafe { &*self.current };
        let (step, channel) = plan.steps.iter().find_map(|s| {
            if let Some(c) = s.contexts.iter().find(|c| c.id == node) {
                let channel = c.offset + channel;
                (channel < s.outputs).then_some((s, channel))
            } else if s.node == node && s.contexts.is_empty() {
                (channel < s.outputs).then_some((s, channel))
            } else {
                None
            }
        })?;
        if step.buffers_out.is_null() {
            return None;
        }
        // SAFETY: `channel < step.outputs` and `buffers_out` has `step.outputs` channel pointers.
        let ptr = unsafe { *step.buffers_out.add(channel as usize) };
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` points to a buffer of `self.max_frames` floats and `frames <= self.max_frames`.
        Some(unsafe { std::slice::from_raw_parts(ptr, frames as usize) })
    }

    /// Graph::liveGainFrom: the live gain slot's value at the start of the current block.
    pub fn live_gain_from(&self, slot: u8) -> f32 {
        self.live_from[slot as usize]
    }

    /// Graph::liveGainCurve: a slot a lane moves, sample by sample over the last block; None: linear from live_gain_from to
    /// live_gain_to.
    pub fn live_gain_curve(&self, slot: u8) -> Option<&[f32]> {
        if self.current.is_null() {
            return None;
        }
        // SAFETY: the plan playing, this thread's, its block done.
        unsafe { &*(*self.current).audio }.lanes.curve(slot)
    }

    /// Graph::liveGainTo: the live gain slot's value at the end of the current block.
    pub fn live_gain_to(&self, slot: u8) -> f32 {
        self.live_to[slot as usize]
    }

    /// Graph::process: `frames` of the plan playing into `outputs` (the graph's output channels, each `frames` long),
    /// `events` entering at the graph input, tagged with their sources. False: invalid arguments, outputs silenced.
    pub fn process(&mut self, outputs: &[*mut f32], frames: u32, transport: Option<&clap_event_transport>, events: &[Event], tags: Option<&[u8]>) -> bool {
        let ok = self.process_with_listener(&[], outputs, frames, transport, events, tags, None, None);
        self.clear_midi_out(); // no one here takes the taps' MIDI
        ok
    }

    /// The layout's output channels, which process needs.
    pub fn output_channels(&self) -> u32 {
        self.output_channels
    }
    /// Current global Main Out folding mode (#1013), read atomically on the audio thread.
    pub fn output_mode(&self) -> OutputMode {
        OutputMode::from_u8(self.exchange.output_mode.load(Relaxed))
    }
    /// Current output mirror bitmask (#1032), read atomically on the audio thread.
    pub fn output_mirrors(&self) -> u64 {
        self.exchange.output_mirrors.load(Relaxed) & !1u64
    }
    /// Copies port 0 (Main, post-master / post-`OutputMode`) into any extra output port `p >= 1` whose bit is set
    /// in `output_mirrors` (#1032). RT-safe: zero allocations, zero locks. Handles stereo→stereo, mono→stereo,
    /// stereo→mono, and general channel counts cleanly.
    pub fn mirror_outputs(&self, outputs: &[*mut f32], frames: u32) {
        let mirrors = self.output_mirrors();
        if mirrors == 0 || frames == 0 || self.output_port_ranges.len() < 2 {
            return;
        }
        let Some(&(src_start, src_ch)) = self.output_port_ranges.first() else { return };
        if src_ch == 0 || src_start.saturating_add(src_ch) > outputs.len() {
            return;
        }
        let n = frames as usize;
        for (port_idx, &(dst_start, dst_ch)) in self.output_port_ranges.iter().enumerate().skip(1).take(63) {
            if (mirrors >> port_idx) & 1 == 0 || dst_ch == 0 || dst_start.saturating_add(dst_ch) > outputs.len() {
                continue;
            }
            if src_ch >= 2 && dst_ch == 1 {
                let (src_l, src_r, dst) = (outputs[src_start], outputs[src_start + 1], outputs[dst_start]);
                if !dst.is_null() && !src_l.is_null() && dst != src_l {
                    if !src_r.is_null() && dst != src_r {
                        // SAFETY: validated non-null, distinct from dst, each `n` frames long.
                        let (l, r, d) = unsafe {
                            (
                                std::slice::from_raw_parts(src_l, n),
                                std::slice::from_raw_parts(src_r, n),
                                std::slice::from_raw_parts_mut(dst, n),
                            )
                        };
                        for i in 0..n {
                            d[i] = 0.5 * (l[i] + r[i]);
                        }
                    } else {
                        // SAFETY: validated non-null, distinct, each `n` frames long.
                        let (l, d) = unsafe { (std::slice::from_raw_parts(src_l, n), std::slice::from_raw_parts_mut(dst, n)) };
                        d.copy_from_slice(l);
                    }
                }
            } else {
                for c in 0..dst_ch {
                    let src_ptr = outputs[src_start + (c % src_ch)];
                    let dst_ptr = outputs[dst_start + c];
                    if !src_ptr.is_null() && !dst_ptr.is_null() && src_ptr != dst_ptr {
                        // SAFETY: validated non-null, distinct, each `n` frames long.
                        let (s, d) = unsafe { (std::slice::from_raw_parts(src_ptr, n), std::slice::from_raw_parts_mut(dst_ptr, n)) };
                        d.copy_from_slice(s);
                    }
                }
            }
        }
    }
    /// Applies the active `OutputMode` to `outputs[0..2]` (`frames` long) when non-Stereo (#1013),
    /// then refreshes any mirrored extra output ports (#1032).
    /// Linearly idempotent on already-folded Main Out, so calling it after direct-to-Main mixing
    /// folds and mirrors the mixed signal without double-attenuation.
    pub fn fold_outputs(&self, outputs: &[*mut f32], frames: u32) {
        if frames == 0 {
            return;
        }
        if self.output_channels >= 2 && outputs.len() >= 2 {
            let mode = self.output_mode();
            if mode != OutputMode::Stereo && !outputs[0].is_null() && !outputs[1].is_null() && outputs[0] != outputs[1] {
                // SAFETY: validated above as non-null, distinct, and `frames` long.
                let (left, right) = unsafe {
                    (
                        std::slice::from_raw_parts_mut(outputs[0], frames as usize),
                        std::slice::from_raw_parts_mut(outputs[1], frames as usize),
                    )
                };
                apply_output_mode(left, right, mode);
            }
        }
        self.mirror_outputs(outputs, frames);
    }
    /// The non-null of `outputs` silenced for `frames` (a refused block's), each at least `frames` long.
    pub fn silence(&self, outputs: &[*mut f32], frames: u32) {
        for &o in outputs.iter().filter(|o| !o.is_null()) {
            // SAFETY: the caller's channel, `frames` long.
            unsafe { std::slice::from_raw_parts_mut(o, frames as usize) }.fill(0.0);
        }
    }

    /// Graph::midiOut (audio thread): the taps' messages since clear_midi_out, each tap's in time order.
    pub fn midi_out(&self) -> &[oscairn_midi] {
        self.midi.get(..self.midi_count as usize).unwrap_or_default()
    }
    /// Graph::clearMidiOut (audio thread).
    pub fn clear_midi_out(&mut self) {
        self.midi_count = 0;
    }

    /// As `process`, with the layout's `inputs` (each `frames` long; fewer than the layout's: the rest silent), per-node
    /// incoming and emitted note events forwarded to `listener` when present, and the taps' MIDI kept for midi_out.
    /// `targets`, beside `events`: the node each is for (0: every connection from the input hears it).
    #[allow(clippy::too_many_arguments)] // Graph::process's own
    pub fn process_with_listener(
        &mut self,
        inputs: &[*const f32],
        outputs: &[*mut f32],
        frames: u32,
        transport: Option<&clap_event_transport>,
        events: &[Event],
        tags: Option<&[u8]>,
        targets: Option<&[u32]>,
        listener: Option<&mut dyn Listener>,
    ) -> bool {
        let _flush = crate::flush::Flush::new();
        let clear = |outputs: &[*mut f32]| {
            for &o in outputs.iter().filter(|o| !o.is_null()) {
                // SAFETY: the caller's channel, `frames` long.
                unsafe { std::slice::from_raw_parts_mut(o, frames as usize) }.fill(0.0);
            }
        };
        if frames == 0
            || frames > self.max_frames
            || outputs.len() as u32 > MAX_AUDIO_CHANNELS
            || inputs.len() as u32 > MAX_AUDIO_CHANNELS
            || (outputs.len() as u32) < self.output_channels
            || events.len() > 512
            || tags.is_some_and(|t| t.len() != events.len())
            || targets.is_some_and(|t| t.len() != events.len())
            || outputs.iter().take(self.output_channels as usize).any(|o| o.is_null())
        {
            clear(outputs);
            return false;
        }
        let x = &*self.exchange;
        x.pause_inside.store(true, SeqCst);
        struct PauseBlock<'a>(&'a Exchange);
        impl Drop for PauseBlock<'_> {
            fn drop(&mut self) {
                self.0.pause_inside.store(false, SeqCst);
            }
        }
        let _block = PauseBlock(x);
        if x.pause_held.load(SeqCst) {
            clear(outputs);
            return true;
        }
        let rate = f64::from_bits(x.rate.load(Acquire));
        if rate != self.rate {
            self.rate = rate;
        }
        x.frames.store(x.frames.load(Relaxed) + u64::from(frames), Relaxed); // this thread's alone
        let (panic_input, panic_notes) = (std::mem::take(&mut self.panic_input), std::mem::take(&mut self.panic_notes));
        // Live gains for this block: each slot ramps from where the last block left it.
        for i in 1..LIVE_GAINS {
            let x = &*self.exchange;
            let (Some(word), Some(start)) = (x.live.get(i), x.live_ramp_from.get(i)) else { continue };
            let (Some(from), Some(at), Some(left)) = (self.live_from.get_mut(i), self.live_to.get_mut(i), self.live_remaining.get_mut(i)) else { continue };
            // A pending request is taken whole (ramp_live_gain): its target, kind and length are one word.
            let mut w = word.load(Relaxed);
            while (w >> 32) as u32 != LIVE_TAKEN {
                match word.compare_exchange_weak(w, live_word(live_target(w), LIVE_TAKEN), Acquire, Relaxed) {
                    Ok(_) => break,
                    Err(now) => w = now,
                }
            }
            let (ramp, to) = ((w >> 32) as u32, live_target(w));
            if let Some(set) = self.live_set.get_mut(i) {
                *set = to;
            }
            let to = if to.is_sign_negative() { 0.0 } else { to };
            if ramp == LIVE_JUMP {
                (*from, *at, *left) = (to, to, 0);
                continue;
            }
            if ramp != LIVE_TAKEN {
                *left = ramp;
                if ramp > 0 {
                    *at = f32::from_bits(start.load(Relaxed));
                }
            }
            *from = *at;
            if *left > frames {
                *at = *from + (to - *from) * (frames as f32 / *left as f32);
                *left -= frames;
            } else {
                (*at, *left) = (to, 0);
            }
        }
        // Parameter values and modulation queued since the last block (queueParameter, queueModulation), for their nodes'
        // steps.
        let x = &*self.exchange;
        let mut param_count = 0;
        let (mut tail, head) = (x.queue_tail.load(Relaxed), x.queue_head.load(Acquire));
        while tail != head {
            if let (Some(q), Some(p)) = (x.queued.get(tail % QUEUED_PARAMETERS), self.params.get_mut(param_count)) {
                let (node, word, value) = (q[0].load(Relaxed) as u32, q[1].load(Relaxed), f64::from_bits(q[2].load(Relaxed)));
                let param = word as u32;
                let modulation = word & QUEUED_MODULATION != 0;
                let moving = if modulation { None } else { self.glides.iter().position(|g| (g.node, g.param) == (node, param)) };
                // shortcut: past QUEUED_PARAMETERS moving at once a glide is a jump; more room if a morph ever needs it
                if word & QUEUED_GLIDE != 0 && (moving.is_some() || self.glides.len() < QUEUED_PARAMETERS) {
                    let left = ((self.rate * GLIDE_SECONDS) as u32).max(1);
                    match moving.and_then(|i| self.glides.get_mut(i)) {
                        Some(g) => (g.to, g.left) = (value, left),
                        None => self.glides.push(Glide { node, param, at: f64::from_bits(q[3].load(Relaxed)), to: value, left }),
                    }
                } else {
                    if let Some(i) = moving {
                        self.glides.swap_remove(i);
                    }
                    *p = param_event(node, param, if modulation { crate::event::PARAM_MOD } else { crate::event::PARAM_VALUE }, value, 0);
                    param_count += 1;
                }
            }
            tail += 1;
            x.queue_tail.store(tail, Release);
        }
        if !self.glides.is_empty() {
            // The room left, shared alike; a glide without any waits where it is.
            let pieces = ((QUEUED_PARAMETERS - param_count) / self.glides.len()).clamp(1, (frames / GLIDE_PIECE).max(1) as usize) as u32;
            let mut out = self.params.iter_mut().skip(param_count);
            self.glides.retain_mut(|g| {
                let (mut start, left, from) = (0, g.left, g.at);
                for k in 1..=pieces {
                    let Some(p) = out.next() else { break };
                    let end = (u64::from(frames) * u64::from(k) / u64::from(pieces)) as u32;
                    g.at = if end >= left { g.to } else { from + (g.to - from) * (f64::from(end) / f64::from(left)) };
                    g.left = left.saturating_sub(end);
                    *p = param_event(g.node, g.param, crate::event::PARAM_VALUE, g.at, start);
                    param_count += 1;
                    start = end;
                    if g.left == 0 {
                        break;
                    }
                }
                g.left > 0
            });
        }
        if self.current.is_null() {
            clear(outputs);
            return true;
        }
        // RFC 0032: the free-running beat, the same for every node this block.
        let tempo =
            transport.filter(|t| t.flags & clap_sys::events::CLAP_TRANSPORT_HAS_TEMPO != 0 && t.tempo.is_finite() && t.tempo > 0.0).map_or(120.0, |t| t.tempo);
        let mut beat = Event::header(32, 0, BEAT_SPACE, 0, 0);
        beat.set_i64(16, (self.free_beats * BEAT_FACTOR).round() as i64);
        beat.set_f64(24, tempo);
        self.free_beats += f64::from(frames) / self.rate * tempo / 60.0;
        let listening = listener.is_some();
        let mut calls = Calls {
            plan: self.current,
            frames,
            transport: transport.map_or(std::ptr::null(), std::ptr::from_ref),
            listener,
            live_from: self.live_from.as_ptr(),
            live_to: self.live_to.as_ptr(),
        };
        let plugins = plugins(std::ptr::from_mut(&mut calls).cast());
        let period = (f64::from(frames) / self.rate * 1e6) as f32;
        let deadline = period * (1.0 - MIXING_RESERVE);
        let changed = self.watch.changed(transport, frames, self.rate);
        let block = oscairn_run_block {
            inputs: inputs.as_ptr(),
            ni: inputs.len() as u32,
            outputs: outputs.as_ptr(),
            no: outputs.len() as u32,
            frames,
            fade: ((self.rate * 0.001) as u32).max(1),
            events: events.as_ptr(),
            count: events.len() as u32,
            tags: tags.map_or(std::ptr::null(), <[u8]>::as_ptr),
            targets: targets.map_or(std::ptr::null(), <[u32]>::as_ptr),
            params: self.params.as_ptr(),
            param_count: param_count as u32,
            beat: &beat,
            panic_input,
            panic_notes,
            listening,
            // shortcut: no audio helpers yet: a wave's in-process steps render here in turn (p_helpers), which sounds the
            // same; its workers start together and are finished after, as the C++ graph's.
            parallel: self.parallel,
            deadlines: self.deadlines,
            transport_wake: changed,
            timing: crate::notes::Timing {
                budget: f32::from_bits(self.exchange.voice_budget.load(Relaxed)),
                period,
                deadline,
                allowance: if self.deadlines {
                    deadline
                } else if self.worker_budget_us > 0.0 {
                    self.worker_budget_us
                } else {
                    period / 2.0
                },
                cores: self.audio_cores,
                quiet_after: (NOTE_END_QUIET * self.rate) as u64,
                low_slack: self.low_slack,
            },
            deadline: self.callback_deadline,
            worth: 30.0,
            live_from: self.live_from.as_ptr(),
            live_to: self.live_to.as_ptr(),
            live_set: self.live_set.as_ptr(),
            next_id: &mut self.next_note_id,
            drops: self.exchange.drops.as_ptr(),
            midi: self.midi.as_mut_ptr(),
            midi_count: &mut self.midi_count,
            gone: std::mem::take(&mut self.gone),
        };
        // SAFETY: the plan playing, this thread's; the block's arrays and the calls' context alive for the call.
        let ok = unsafe {
            (*(*self.current).run).note_shift = self.note_shift;
            (*(*self.current).run).unshifted = self.unshifted;
            crate::rust_core_run_block((*self.current).run, &block, &plugins)
        };
        // Global Main Out folding (#1013), right after Main Out mix and before mirroring / metering / device write.
        if self.output_channels >= 2 && frames > 0 {
            let mode = OutputMode::from_u8(self.exchange.output_mode.load(Relaxed));
            if mode != OutputMode::Stereo && !outputs[0].is_null() && !outputs[1].is_null() && outputs[0] != outputs[1] {
                // SAFETY: validated above as non-null, distinct, and `frames` long.
                let (left, right) = unsafe {
                    (
                        std::slice::from_raw_parts_mut(outputs[0], frames as usize),
                        std::slice::from_raw_parts_mut(outputs[1], frames as usize),
                    )
                };
                apply_output_mode(left, right, mode);
            }
        }
        // Mirror post-output_mode Main Out into any extra output ports with mirrorMain enabled (#1032).
        self.mirror_outputs(outputs, frames);
        // Output peaks: each channel's largest finite magnitude this block, for the master meter.
        for (i, &o) in outputs.iter().enumerate().take(self.output_channels as usize) {
            if let Some(p) = self.exchange.output_peaks.get(i) {
                if !o.is_null() && frames > 0 {
                    // SAFETY: the caller's non-null output channel, `frames` long.
                    let samples = unsafe { std::slice::from_raw_parts(o, frames as usize) };
                    p.fetch_max(peak_bits(samples), Relaxed);
                }
            }
        }
        // Each gain a lane moves, where it left it: the next block starts there, and a route edit freezes it.
        let (mut index, mut gain) = (0, 0f32);
        loop {
            // SAFETY: the plan playing, its block done; a local to write.
            let slot = unsafe { crate::rust_core_audio_lane_gain((*self.current).audio, index, &mut gain) } as usize;
            let (true, Some(to), Some(playing)) = (slot != 0, self.live_to.get_mut(slot), self.exchange.live_playing.get(slot)) else { break };
            *to = gain;
            playing.store(gain.to_bits(), Relaxed);
            index += 1;
        }
        ok
    }
}

/// Largest finite magnitude in `samples` as IEEE-754 non-negative f32 bits, ignoring NaN and Inf.
fn peak_bits(samples: &[f32]) -> u32 {
    samples.iter().fold(0u32, |m, x| {
        let b = x.to_bits() & 0x7fff_ffff;
        if b < 0x7f80_0000 { m.max(b) } else { m }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use oscairn_clap_host::{Descriptor, Instance, StandInPlugin};

    #[test]
    fn seeded_note_costs_are_used_until_live_measurements() -> Result<(), String> {
        let (mut graph, _audio) = Graph::new(48000.0, 512).map_err(|e| e.0)?;
        let host = Host::direct(Instance::stand_in(StandInPlugin {
            descriptor: Descriptor::default(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            note_inputs: 1,
            note_outputs: 0,
            parameters: Vec::new(),
            reason: String::new(),
        }));
        let node = graph.add_host(Arc::new(host))?;
        let block_us = 512.0 / 48000.0 * 1e6;
        graph.seed_note_cost(node, 0.01 * block_us, 0.02 * block_us);
        let activity = &graph.hosts.get(&node).unwrap().activity;
        assert_eq!(activity.rest.get(), -1.0);
        assert_eq!(activity.per_note.get(), -1.0);
        assert!((activity.rest_now() - 0.01 * block_us as f32).abs() < 1e-3);
        assert!((activity.note_now() - 0.02 * block_us as f32).abs() < 1e-3);
        activity.observe(100.0, 0);
        assert!(activity.rest.get() >= 0.0, "a live rest measurement replaces the seed");
        assert!((activity.note_now() - 0.02 * block_us as f32).abs() < 1e-3);
        activity.observe(100.0, 1);
        assert!(activity.per_note.get() >= 0.0, "a live per-note measurement replaces the seed");
        assert_eq!(activity.note_now(), activity.per_note.get());
        Ok(())
    }

    // PluginHost::mainAudioPorts refuses a bus it cannot tell; connecting nothing would play silence.
    #[test]
    fn nodes_connect_by_their_main_ports_or_not_at_all() -> Result<(), String> {
        let (mut graph, _audio) = Graph::new(48000.0, 512).map_err(|e| e.0)?;
        let mut node = |flags: &[u32]| {
            let outputs = flags.iter().zip(1..).map(|(&flags, id)| oscairn_clap_host::Port { id, name: Default::default(), channels: 2, flags }).collect();
            let plugin = StandInPlugin {
                descriptor: Descriptor::default(),
                inputs: Vec::new(),
                outputs,
                note_inputs: 0,
                note_outputs: 0,
                parameters: Vec::new(),
                reason: String::new(),
            };
            graph.add_host(Arc::new(Host::direct(Instance::stand_in(plugin))))
        };
        let (main, unclear) = (node(&[0, clap_sys::ext::audio_ports::CLAP_AUDIO_PORT_IS_MAIN])?, node(&[0, 0])?);
        graph.connect_nodes(main, GRAPH_OUTPUT).map_err(|e| e.0)?;
        assert!(graph.audio_routes().iter().all(|c| c.from.1 == 2) && graph.audio_routes().len() == 2);
        assert_eq!(graph.connect_nodes(unclear, GRAPH_OUTPUT), Err(Refused("No unambiguous main audio bus; specify port/channel routes")));
        graph.disconnect_nodes(main, GRAPH_OUTPUT);
        assert!(graph.audio_routes().is_empty());
        Ok(())
    }

    #[test]
    fn effect_source_excludes_the_requested_nodes() -> Result<(), String> {
        let (mut graph, _audio) = Graph::new(48000.0, 256).map_err(|e| e.0)?;
        let host = Arc::new(Host::direct(Instance::stand_in(StandInPlugin {
            descriptor: Descriptor::default(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            note_inputs: 0,
            note_outputs: 0,
            parameters: Vec::new(),
            reason: String::new(),
        })));
        let a = graph.add_host(host.clone())?;
        let b = graph.add_host(host)?;
        let group = Arc::new(1u8);
        graph.hosts.get_mut(&a).unwrap().group = group.clone();
        graph.hosts.get_mut(&b).unwrap().group = group;
        assert_eq!(graph.effect_source(a, &[]), a);
        assert_eq!(graph.effect_source(a, &[a]), b);
        assert_eq!(graph.effect_source(b, &[b]), a);
        Ok(())
    }

    #[test]
    fn contexts_of_one_engine_are_one_effect_group() -> Result<(), String> {
        use crate::context::{Engine, SoundContext};
        let (mut graph, _audio) = Graph::new(48000.0, 256).map_err(|e| e.0)?;
        let port = |id, flags| oscairn_clap_host::Port { id, name: Default::default(), channels: 2, flags };
        let host = Arc::new(Host::direct(Instance::stand_in(StandInPlugin {
            descriptor: Descriptor::default(),
            inputs: Vec::new(),
            outputs: vec![port(1, 1), port(2, 0)],
            note_inputs: 1,
            note_outputs: 0,
            parameters: Vec::new(),
            reason: String::new(),
        })));
        let engine = Engine::new(host.clone(), 99);
        let a = graph.add_host(host)?;
        graph.share(a, Arc::new(Host::Context(SoundContext::new(engine.clone(), 0, 0, Some(1), true)?)))?;
        let b = graph.add_host(Arc::new(Host::Context(SoundContext::new(engine, 1, 1, Some(2), true)?)))?;
        assert_eq!(graph.effect_source(b, &[]), a, "a context added is in its engine's group");
        assert_eq!(graph.effect_source(a, &[a]), b, "so is a node shared in place");
        Ok(())
    }

    // live_gain_ramp.cpp: a slot's gain at each block's start and end, which routes ramp between (audio.rs's mix).
    struct Rig {
        graph: Graph,
        audio: GraphAudio,
        out: [Vec<f32>; 2],
    }
    impl Rig {
        fn new() -> Result<Rig, String> {
            let (graph, audio) = Graph::new(48000.0, 128).map_err(|e| e.0)?;
            Ok(Rig { graph, audio, out: [vec![0.0; 128], vec![0.0; 128]] })
        }
        /// One block of 128, allocating nothing: slot 1's gain at its start and end.
        fn run(&mut self) -> (f32, f32) {
            use crate::tests::{ALLOCATIONS, COUNTING};
            let [l, r] = &mut self.out;
            let outputs = [l.as_mut_ptr(), r.as_mut_ptr()];
            let before = ALLOCATIONS.load(Relaxed);
            COUNTING.with(|c| c.set(true));
            let ok = self.audio.process(&outputs, 128, None, &[], None);
            COUNTING.with(|c| c.set(false));
            assert!(ok);
            assert_eq!(ALLOCATIONS.load(Relaxed), before, "a block allocates nothing");
            (self.audio.live_gain_from(1), self.audio.live_gain_to(1))
        }
    }
    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-6
    }

    /// A document's level may be any number: 1e308 is infinite as an f32, and must not reach the mix.
    #[test]
    fn a_live_gain_stays_within_a_routes() -> Result<(), String> {
        for (asked, kept) in [(f32::INFINITY, 16.0), (f32::NEG_INFINITY, 0.0 /* muted */), (f32::NAN, 0.0), (0.5, 0.5), (16.0, 16.0)] {
            let mut r = Rig::new()?;
            r.graph.set_live_gain(1, asked, true);
            assert_eq!(r.graph.live_gains()[1], kept);
            r.graph.ramp_live_gain(1, asked, asked, 256);
            r.run();
            r.run();
            assert_eq!(r.run(), (kept, kept), "{asked}");
        }
        Ok(())
    }

    #[test]
    fn a_live_gain_ramps_over_blocks() -> Result<(), String> {
        // 1 to 0 over 600 samples: four whole blocks and the fifth its last samples fall in, each from where the last ended.
        let mut r = Rig::new()?;
        assert_eq!(r.run(), (1.0, 1.0));
        r.graph.ramp_live_gain(1, 1.0, 0.0, 600);
        let mut last = 1.0;
        for k in 1..=6u16 {
            let (from, to) = r.run();
            assert_eq!(from, last, "no step into block {k}");
            assert!(near(to, (1.0 - f32::from(k) * 128.0 / 600.0).max(0.0)), "block {k} ends at {to}");
            last = to;
        }
        assert_eq!(r.graph.live_gains()[1], 0.0, "the slot's gain is the ramp's target");
        // One asked for while another runs takes over from its own start, over its own length.
        let mut r = Rig::new()?;
        r.graph.ramp_live_gain(1, 1.0, 0.0, 1000);
        r.run();
        let (_, at) = r.run();
        assert!(near(at, 1.0 - 256.0 / 1000.0));
        r.graph.ramp_live_gain(1, at, 0.5, 256);
        let (from, half) = r.run();
        assert!(from == at && near(half, at + (0.5 - at) * 0.5));
        assert!(near(r.run().1, 0.5));
        assert_eq!(r.run(), (0.5, 0.5), "and stays");
        // No length: a one-block ramp from where the slot stands, never a jump.
        let mut r = Rig::new()?;
        r.run();
        r.graph.ramp_live_gain(1, 1.0, 0.0, 0);
        assert_eq!(r.run(), (1.0, 0.0));
        // set_live_gain ends a ramp with a one-block ramp; a jump starts there, and stays a jump if moved before it is heard.
        let mut r = Rig::new()?;
        r.graph.ramp_live_gain(1, 1.0, 0.0, 1024);
        let (_, at) = r.run();
        r.graph.set_live_gain(1, 0.9, true);
        assert_eq!(r.run(), (at, 0.9));
        assert_eq!(r.run(), (0.9, 0.9), "the old ramp does not come back");
        r.graph.set_live_gain(1, 0.2, false);
        r.graph.set_live_gain(1, 0.3, true);
        assert_eq!(r.run(), (0.3, 0.3));
        // A writer stopped before the word that publishes a ramp: the slot stays as it was, then the whole ramp is heard.
        let mut r = Rig::new()?;
        r.graph.exchange.live_ramp_from[1].store(0.25f32.to_bits(), Relaxed);
        for _ in 0..3 {
            assert_eq!(r.run(), (1.0, 1.0));
        }
        r.graph.ramp_live_gain(1, 1.0, 0.0, 512);
        assert_eq!(r.run().0, 1.0);
        Ok(())
    }

    #[test]
    fn output_peaks_retain_the_loudest_across_blocks_and_reset() -> Result<(), String> {
        let mut r = Rig::new()?;
        // A committed plan is needed: without one, process clears outputs and skips the fold.
        r.graph.commit(false).map_err(|e| e.0.to_string())?;
        r.audio.begin_block();
        // A silent block: peaks are zero.
        r.run();
        assert_eq!(r.graph.take_output_peaks()[0], 0.0);
        // Simulate a loud block by storing a peak directly (the audio thread's fetch_max path).
        let loud = 0.5f32.to_bits() & 0x7fff_ffff;
        r.graph.exchange.output_peaks[0].fetch_max(loud, Relaxed);
        // A silent block's fetch_max(0) does not overwrite the louder peak.
        r.run();
        let peaks = r.graph.take_output_peaks();
        assert_eq!(peaks[0], 0.5, "the louder peak survives a quieter block");
        // take_output_peaks resets to zero.
        assert_eq!(r.graph.take_output_peaks()[0], 0.0, "swap clears");
        Ok(())
    }

    #[test]
    fn output_peak_fold_ignores_nan_and_inf() {
        let samples = [1.0f32, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5, -0.75];
        assert_eq!(f32::from_bits(peak_bits(&samples)), 1.0, "NaN and Inf are ignored; 1.0 is the peak");
        let bad = [f32::NAN, f32::INFINITY];
        assert_eq!(peak_bits(&bad), 0, "all non-finite yields zero");
    }

    #[test]
    fn output_mode_math_stereo_mono_sum_and_left_only() {
        assert_eq!(OutputMode::parse("stereo"), Some(OutputMode::Stereo));
        assert_eq!(OutputMode::parse("mono-sum"), Some(OutputMode::MonoSum));
        assert_eq!(OutputMode::parse("left-only"), Some(OutputMode::LeftOnly));
        assert_eq!(OutputMode::parse("unknown"), None);
        assert_eq!(OutputMode::from_u8(0), OutputMode::Stereo);
        assert_eq!(OutputMode::from_u8(1), OutputMode::MonoSum);
        assert_eq!(OutputMode::from_u8(2), OutputMode::LeftOnly);
        assert_eq!(OutputMode::from_u8(99), OutputMode::Stereo);

        // Stereo: L and R unchanged.
        let (mut l, mut r) = ([0.25f32, -0.5, 1.0, 0.0], [0.75f32, 0.5, -0.2, 0.4]);
        let (orig_l, orig_r) = (l, r);
        apply_output_mode(&mut l, &mut r, OutputMode::Stereo);
        assert_eq!(l, orig_l);
        assert_eq!(r, orig_r);

        // MonoSum: 0.5 * (L + R) written to both L and R.
        let (mut l, mut r) = (orig_l, orig_r);
        apply_output_mode(&mut l, &mut r, OutputMode::MonoSum);
        for i in 0..orig_l.len() {
            let expected = 0.5 * (orig_l[i] + orig_r[i]);
            assert!((l[i] - expected).abs() < 1e-6, "mono-sum L[{i}]");
            assert!((r[i] - expected).abs() < 1e-6, "mono-sum R[{i}]");
        }

        // LeftOnly: L mirrored to both L and R.
        let (mut l, mut r) = (orig_l, orig_r);
        apply_output_mode(&mut l, &mut r, OutputMode::LeftOnly);
        assert_eq!(l, orig_l);
        assert_eq!(r, orig_l);
    }

    #[test]
    fn graph_applies_output_mode_atomically_to_main_out() -> Result<(), String> {
        let (mut graph, mut audio) = Graph::with_layout(
            48000.0,
            64,
            vec![Port { id: 0, channels: 2 }],
            vec![Port { id: 0, channels: 4 }],
        )
        .map_err(|e| e.0.to_string())?;
        let route = |from_ch: u32, to_ch: u32| Connection {
            from: (GRAPH_INPUT, 0, from_ch),
            to: (GRAPH_OUTPUT, 0, to_ch),
            channels: 1,
            gain: 1.0,
            live: [0; 4],
        };
        graph.connect_audio(&route(0, 0)).map_err(|e| e.0.to_string())?;
        graph.connect_audio(&route(1, 1)).map_err(|e| e.0.to_string())?;
        graph.connect_audio(&route(0, 2)).map_err(|e| e.0.to_string())?;
        graph.connect_audio(&route(1, 3)).map_err(|e| e.0.to_string())?;
        graph.commit(false).map_err(|e| e.0.to_string())?;
        audio.begin_block();

        let in_l = [0.8f32; 64];
        let in_r = [-0.2f32; 64];
        let mut run_once = |mode: OutputMode| -> [f32; 4] {
            graph.set_output_mode(mode);
            assert_eq!(graph.output_mode(), mode);
            let mut o0 = [0.0f32; 64];
            let mut o1 = [0.0f32; 64];
            let mut o2 = [0.0f32; 64];
            let mut o3 = [0.0f32; 64];
            let ins = [in_l.as_ptr(), in_r.as_ptr()];
            let outs = [o0.as_mut_ptr(), o1.as_mut_ptr(), o2.as_mut_ptr(), o3.as_mut_ptr()];
            assert!(audio.process_with_listener(&ins, &outs, 64, None, &[], None, None, None));
            [o0[63], o1[63], o2[63], o3[63]]
        };

        // Stereo: L=0.8, R=-0.2; Aux 3/4 untouched.
        let s = run_once(OutputMode::Stereo);
        assert!((s[0] - 0.8).abs() < 1e-6 && (s[1] - (-0.2)).abs() < 1e-6);
        assert!((s[2] - 0.8).abs() < 1e-6 && (s[3] - (-0.2)).abs() < 1e-6);

        // MonoSum: Main Out L & R both = 0.5 * (0.8 + -0.2) = 0.3; Aux 3/4 untouched.
        let m = run_once(OutputMode::MonoSum);
        assert!((m[0] - 0.3).abs() < 1e-6 && (m[1] - 0.3).abs() < 1e-6, "got {m:?}");
        assert!((m[2] - 0.8).abs() < 1e-6 && (m[3] - (-0.2)).abs() < 1e-6, "aux untouched");

        // LeftOnly: Main Out L & R both = 0.8; Aux 3/4 untouched.
        let l = run_once(OutputMode::LeftOnly);
        assert!((l[0] - 0.8).abs() < 1e-6 && (l[1] - 0.8).abs() < 1e-6, "got {l:?}");
        assert!((l[2] - 0.8).abs() < 1e-6 && (l[3] - (-0.2)).abs() < 1e-6, "aux untouched");
        Ok(())
    }

    #[test]
    fn graph_mirrors_main_out_to_extra_ports_post_output_mode() -> Result<(), String> {
        let (mut graph, mut audio) = Graph::with_layout(
            48000.0,
            64,
            vec![Port { id: 0, channels: 2 }],
            vec![Port { id: 0, channels: 2 }, Port { id: 1, channels: 2 }, Port { id: 2, channels: 1 }],
        )
        .map_err(|e| e.0.to_string())?;
        // Bit 0 is always cleared since port 0 is Main itself.
        graph.set_output_mirrors(0b111);
        assert_eq!(graph.output_mirrors(), 0b110);
        graph.set_output_mirrors(0);
        assert_eq!(graph.output_mirrors(), 0);

        // Route input L/R to Main (port 0 ch 0/1); leave Sub (port 1) and Mono (port 2) unrouted first.
        let route = |from_ch: u32, to_port: u32, to_ch: u32| Connection {
            from: (GRAPH_INPUT, 0, from_ch),
            to: (GRAPH_OUTPUT, to_port, to_ch),
            channels: 1,
            gain: 1.0,
            live: [0; 4],
        };
        graph.connect_audio(&route(0, 0, 0)).map_err(|e| e.0.to_string())?;
        graph.connect_audio(&route(1, 0, 1)).map_err(|e| e.0.to_string())?;
        graph.commit(false).map_err(|e| e.0.to_string())?;
        audio.begin_block();

        let in_l = [0.8f32; 64];
        let in_r = [-0.2f32; 64];
        let mut run = |graph: &Graph, mode: OutputMode, mirrors: u64| -> [f32; 5] {
            graph.set_output_mode(mode);
            graph.set_output_mirrors(mirrors);
            audio.begin_block();
            let mut o0 = [0.0f32; 64];
            let mut o1 = [0.0f32; 64];
            let mut o2 = [0.0f32; 64];
            let mut o3 = [0.0f32; 64];
            let mut o4 = [0.0f32; 64];
            let ins = [in_l.as_ptr(), in_r.as_ptr()];
            let outs = [o0.as_mut_ptr(), o1.as_mut_ptr(), o2.as_mut_ptr(), o3.as_mut_ptr(), o4.as_mut_ptr()];
            assert!(audio.process_with_listener(&ins, &outs, 64, None, &[], None, None, None));
            [o0[63], o1[63], o2[63], o3[63], o4[63]]
        };

        // Mirrors = 0: Sub (port 1, ch 2/3) and Mono (port 2, ch 4) stay silent.
        let indep = run(&graph, OutputMode::Stereo, 0);
        assert!((indep[0] - 0.8).abs() < 1e-6 && (indep[1] - (-0.2)).abs() < 1e-6);
        assert_eq!(indep[2], 0.0);
        assert_eq!(indep[3], 0.0);
        assert_eq!(indep[4], 0.0);

        // Mirrors = bit 1 + bit 2 in Stereo: Sub mirrors L/R; Mono port 2 receives stereo→mono 0.5*(L+R) = 0.3.
        let st = run(&graph, OutputMode::Stereo, (1 << 1) | (1 << 2));
        assert!((st[2] - 0.8).abs() < 1e-6 && (st[3] - (-0.2)).abs() < 1e-6, "stereo mirror: {st:?}");
        assert!((st[4] - 0.3).abs() < 1e-6, "stereo->mono mirror: {st:?}");

        // Mirrors = bit 1 in MonoSum: Sub mirrors post-MonoSum Main (0.3, 0.3); Mono port 2 unmirrored = 0.0.
        let ms = run(&graph, OutputMode::MonoSum, 1 << 1);
        assert!((ms[0] - 0.3).abs() < 1e-6 && (ms[1] - 0.3).abs() < 1e-6);
        assert!((ms[2] - 0.3).abs() < 1e-6 && (ms[3] - 0.3).abs() < 1e-6, "mono-sum mirror: {ms:?}");
        assert_eq!(ms[4], 0.0);

        // Mirrors = bit 1 in LeftOnly: Sub mirrors post-LeftOnly Main (0.8, 0.8).
        let lo = run(&graph, OutputMode::LeftOnly, 1 << 1);
        assert!((lo[0] - 0.8).abs() < 1e-6 && (lo[1] - 0.8).abs() < 1e-6);
        assert!((lo[2] - 0.8).abs() < 1e-6 && (lo[3] - 0.8).abs() < 1e-6, "left-only mirror: {lo:?}");

        // Independent audio on Sub stays independent when mirrors = 0.
        graph.connect_audio(&Connection { from: (GRAPH_INPUT, 0, 1), to: (GRAPH_OUTPUT, 1, 0), channels: 1, gain: 0.5, live: [0; 4] }).map_err(|e| e.0.to_string())?;
        graph.commit(false).map_err(|e| e.0.to_string())?;
        let own = run(&graph, OutputMode::Stereo, 0);
        assert!((own[2] - (-0.1)).abs() < 1e-6 && own[3] == 0.0, "independent sub audio: {own:?}");

        // Mono Main -> Stereo Sub mirroring.
        let (mut mgraph, mut maudio) = Graph::with_layout(
            48000.0,
            64,
            vec![Port { id: 0, channels: 1 }],
            vec![Port { id: 0, channels: 1 }, Port { id: 1, channels: 2 }],
        )
        .map_err(|e| e.0.to_string())?;
        mgraph.connect_audio(&Connection { from: (GRAPH_INPUT, 0, 0), to: (GRAPH_OUTPUT, 0, 0), channels: 1, gain: 1.0, live: [0; 4] }).map_err(|e| e.0.to_string())?;
        mgraph.commit(false).map_err(|e| e.0.to_string())?;
        mgraph.set_output_mirrors(1 << 1);
        maudio.begin_block();
        let mono_in = [0.6f32; 64];
        let (mut mo0, mut mo1, mut mo2) = ([0.0f32; 64], [0.0f32; 64], [0.0f32; 64]);
        let mins = [mono_in.as_ptr()];
        let mouts = [mo0.as_mut_ptr(), mo1.as_mut_ptr(), mo2.as_mut_ptr()];
        assert!(maudio.process_with_listener(&mins, &mouts, 64, None, &[], None, None, None));
        assert!((mo0[63] - 0.6).abs() < 1e-6 && (mo1[63] - 0.6).abs() < 1e-6 && (mo2[63] - 0.6).abs() < 1e-6);
        Ok(())
    }
}

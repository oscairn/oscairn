// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Session (RFC 0049 step 4), grown section by section from the C++ `Session`
//! it replaced. This file holds the graph (oscairn_engine_core::graph), its nodes, the user
//! wires an engine starts with, the musical transport, the note queue and `process()`.
//!
//! Split by thread as the C++ is by convention: `Session` is the control thread's (one owner: Send, not Sync),
//! `SessionAudio` the audio thread's; they share `Shared`, atomics only, so the audio thread never waits.

use crate::transport::{ClockSource, HostTransport, TempoCurve, Transport};
use clap_sys::events::{
    clap_event_param_gesture, clap_event_param_value, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END,
    CLAP_EVENT_PARAM_VALUE,
};
use clap_sys::ext::params::{CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED};
use oscairn_clap_host::Parameter;
use oscairn_engine_core::graph::{self, Connection, Graph, GraphAudio, MidiMessage};
pub use oscairn_engine_core::graph::{GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::Event;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{fence, AtomicBool, AtomicI8, AtomicU32, AtomicU64, AtomicU8, Ordering::*};
use std::sync::Arc;

/// Oscairn's own CLAP plugin ID: refused everywhere so Oscairn cannot host itself (#1018).
pub(crate) const SELF_PLUGIN_ID: &str = "org.oscairn.oscairn";
pub(crate) const SELF_PLUGIN_ERROR: &str = "Oscairn cannot load itself as a plugin";
pub(crate) fn is_self_plugin(id: &str) -> bool {
    id.eq_ignore_ascii_case(SELF_PLUGIN_ID)
}
mod assets;
mod samples;
pub(crate) use samples::{adopt_pack, install_waveforms};
mod assignments;
mod audition;
mod budget;
mod compat;
mod controller_input;
mod controls;
mod export;
mod hosts;
mod install_undo;
mod item_choice;
mod link;
mod live_input;
mod meters;
mod morph;
pub use meters::{PartMeter, WireMeter};
pub mod timing;
mod library;
mod packages_fetch;
mod packages_choose;
mod packages_install;
mod packages_lookup;
pub use hosts::{
    AudioDevice, AudioDevices, AudioHost, AudioSetting, ControllerHost, ControllerProfile, HostError, Lamp, LampHost, Lamps, MidiPort,
    PlacementMode, PlacementPolicy,
};
mod packages_read;
mod packages_uninstall;
mod part_boxes;
mod parts;
pub(crate) mod performance;
mod plugins;
mod preinstall;
mod recording;
mod repositories;
mod scenes;
mod sharing;
mod setlists;
mod trust;
mod undo;
mod versions;
mod workers;
pub use workers::{EngineTiming, InstanceTiming, Lost, WorkerFailure, WorkerStatus, WorkerTimingReport};
pub(crate) use assets::store as asset_store;
pub use assets::{AssetCollection, AssetFolder, AssetLibrary, ImportedAsset};
pub use item_choice::{ChoiceError, ItemChoice};

/// `fs::equivalent`: exact path or the same file identity (performance.cpp:1907-1908).
pub(crate) fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let id = |path| std::fs::metadata(path).map(|m| (m.dev(), m.ino()));
        matches!((id(a), id(b)), (Ok(a), Ok(b)) if a == b)
    }
    #[cfg(windows)]
    crate::sys::same_file(a, b)
}

/// Native effect-context resource counters (oscairn_effect_resources_t).
pub struct EffectResources {
    pub shared_bytes: u64,
    pub context_bytes: u64,
    pub capacity: u32,
    pub prepared: u32,
    pub tail_active: bool,
}
pub use assignments::{role_name, valid_scene_select, Assignment, AssignmentKind, AssignmentOverride, ControlState, ScreenPage};
pub use audition::{Audition, AuditionError, Compared};
pub use budget::{AppLaunch, AppLetGoCallback, AppMemory, AppRunningCallback, Budget, Cost, Estimate, MemoryState, Released};
pub use compat::{CompatItem, CompatLibrary, CompatPlugin, CompatReport, Pruned, Upgrade, UpgradeStarted};
pub use controller_input::InputKind as ControlInputKind;
pub use controller_input::{
    bank_kind, navigation_key, ControlGroup, ControlInput, ControlView, ControllerMidi, ControllerPort, ControllerState, GroupMidi, GroupRow, Navigation,
    NavigationAction, Waiting, ENCODINGS, GROUP_ROLES, MIDI_MESSAGES,
};
pub use live_input::{LiveNote, LiveRead, NAMES as LIVE_VALUES, NOTES as LIVE_NOTES};
pub use controls::{Curve, LiveValues, Macro, MacroTarget, TargetKind, CURVE_KINDS};
pub use export::ExportSigning;
pub use packages_install::{
    AppConsent, CodeRefused, FindItemError, FoundItem, InstallError, Installed, ModelsFor, PackageJob, PackageJobError, PackageVersion,
    RepositoryPackage,
};
pub use packages_lookup::{Candidate, Found, LookedIn, Lookup, WantedPlugin, MAX_WANTED};
pub use packages_read::{InstalledPackage, PackageDependent, PackagePart, PackagePartInfo, PackageRemoval, Preinstall, PreinstalledPackage};
pub use packages_uninstall::{Archive, ArchiveItem, Signer};
pub use part_boxes::Boxes;
pub use parts::{
    functions_from, nonzero, pedals_from, pedals_json, resolve_devices, ChainPlace, DeviceRule, EndpointKind, InputKind, Lane, MidiEndpoint, MusicalKey, NoteZone, Part, PartInput, PartMidiOut, PartSource, Send,
    Group, Split, SplitKind, DEVICE_MATCHES, DEVICE_RULE_KINDS, PAD_SCALES, SPLIT_MARK,
};
pub(crate) use library::asset_items_of;
pub use library::{AssetItems, LibraryError, LibraryQueryItem, LibraryQueryResult, LibraryType};
pub use performance::{BlockEntry, BlockPlace, ImportedBlock, NewBlock};
pub use performance::{info_span, numeric, sha256_file, Imported, ItemDependency, Loading, LockEntry, Missing, Origin, PartEntry, PerformanceContents, PerformanceInfo, SceneEntry, SoundSaved};
pub use plugins::{InstalledPlugin, KeptBy, UnusedPlugin};
pub use recording::{Overrun, RecordError, RecordFrom, RecordTap, RecordUntil, RecordWhen, Take, TapKind};
pub use repositories::RepoError;
pub use scenes::{
    LaneState, Launch, PartState, PartUntouchedKind, Scene, SceneCurve, UntouchedPart, WireMix, WireRef, SCENE_CURVES, SCENE_KINDS, SCENE_LAUNCHES,
};
pub use trust::{SigningKey, TrustError, TrustedKey};
pub use versions::{MixedVersions, VersionChange, VersionError, VersionItem, VersionJob, VersionModel, VersionMove, VersionScope, VersionUndone, VersionUsed};


/// RFC 0052 slice 8: a saved Performance or Sound named by a removal warning.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemovalWarning {
    pub kind: String,
    pub id: String,
    pub name: String,
}
pub use oscairn_engine_core::graph::OutputMode;
/// Session::sessionStatus (control.h's SessionStatus): host and session telemetry for `session.status`.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionStatus {
    pub audio_ready: bool,
    pub audio_inputs: Vec<DeviceChannel>,
    pub audio_outputs: Vec<DeviceChannel>,
    pub audio_device: String,
    pub output_mode: OutputMode,
    pub midi_inputs: Vec<MidiEndpoint>,
    pub midi_outputs: Vec<MidiEndpoint>,
    pub sample_rate: f64,
    pub buffer_size: u32,
    pub cpu_load: f64,
    pub deadline_misses: u64,
    pub late_blocks: u64,
    pub silent_blocks: u64,
    pub bad_output_blocks: u64,
    pub audio_underruns: u64,
    pub audio_device_list: u64,
    pub midi_port_list: u64,
    pub refused_loads: u64,
    pub ring_out: performance::RingOut,
    pub refusal: String,
    pub mixed_versions: Vec<MixedVersions>,
    /// The Performance being opened (issue #20), if one is.
    pub loading: Option<Loading>,
    pub graph_event_drops: u64,
    pub midi_event_drops: u64,
    pub notices: Vec<String>,
    /// Each source's keys held (source, keys).
    pub held_notes: Vec<(u8, Vec<u8>)>,
    /// Plugins that failed: a worker given up, a stand-in's reason (node, name, why).
    pub failures: Vec<WorkerFailure>,
    /// Each plugin in a worker, by its node.
    pub workers: Vec<WorkerStatus>,
    /// Each oscairn.ui-channel channel (RFC 0048) with its counters: its node, its plugin's name, it.
    pub ui_channels: Vec<(u32, String, oscairn_clap_host::ui_channel::ChannelStatus)>,
}

/// A device channel the host's channel map selects (Control::DeviceChannel).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceChannel {
    pub device_channel: u32,
    pub name: String,
    pub available: bool,
}

/// The host status's audio device (Control::SessionStatus's host fields): ready unless the host says otherwise.
#[derive(Clone, Debug, PartialEq)]
pub struct HostAudio {
    pub ready: bool,
    pub device: String,
    pub inputs: Vec<DeviceChannel>,
    pub outputs: Vec<DeviceChannel>,
    pub sample_rate: f64, // 0: the session's
    pub buffer_size: u32, // 0: the session's
    pub cpu_load: f64,
    pub underruns: u64,
    pub device_list: u64,
    pub port_list: u64,
    pub midi_drops: u64,
    pub notice: String, // empty: none
}
impl Default for HostAudio {
    fn default() -> Self {
        HostAudio {
            ready: true,
            device: String::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            sample_rate: 0.0,
            buffer_size: 0,
            cpu_load: 0.0,
            underruns: 0,
            device_list: 0,
            port_list: 0,
            midi_drops: 0,
            notice: String::new(),
        }
    }
}

impl Session {
    /// Session::sessionStatus: the host's status, then the session's; controller MIDI drops added to the host's.
    pub fn session_status(&self) -> SessionStatus {
        let h = &self.host_audio;
        let mut notices: Vec<String> = (!h.notice.is_empty()).then(|| h.notice.clone()).into_iter().collect(); // the host's first
        notices.extend(self.performance.notices.iter().cloned());
        SessionStatus {
            audio_ready: h.ready,
            audio_inputs: h.inputs.clone(),
            audio_outputs: h.outputs.clone(),
            audio_device: h.device.clone(),
            output_mode: self.performance.output_mode,
            midi_inputs: self.midi_inputs.clone(),
            midi_outputs: self.midi_outputs.clone(),
            sample_rate: if h.sample_rate == 0.0 { self.rate } else { h.sample_rate },
            buffer_size: if h.buffer_size == 0 { self.frames } else { h.buffer_size },
            cpu_load: h.cpu_load,
            deadline_misses: 0,
            late_blocks: 0,
            silent_blocks: 0,
            bad_output_blocks: 0,
            audio_underruns: h.underruns,
            audio_device_list: h.device_list,
            midi_port_list: h.port_list,
            refused_loads: self.performance.refused_loads,
            ring_out: self.performance.ring_out,
            refusal: self.performance.refusal.clone(),
            mixed_versions: self.mixed_versions(),
            loading: self.loading().cloned(),
            graph_event_drops: self.graph.event_drops(),
            midi_event_drops: h.midi_drops + self.midi_event_drops(),
            notices,
            held_notes: self.held_notes(),
            failures: Vec::new(),
            workers: Vec::new(),
            ui_channels: Vec::new(),
        }
        .with_plugins(self)
    }

    /// Session::sessionStatus's heldNotes: each source's keys held now, by the notes that entered the graph.
    pub fn held_notes(&self) -> Vec<(u8, Vec<u8>)> {
        let mut held = Vec::new();
        for (source, words) in self.shared.held_keys.chunks_exact(2).enumerate() {
            let mut keys = Vec::new();
            for (w, word) in words.iter().enumerate() {
                let mut bits = word.load(Relaxed);
                while bits != 0 {
                    keys.push((w * 64) as u8 + bits.trailing_zeros() as u8);
                    bits &= bits - 1;
                }
            }
            if !keys.is_empty() {
                held.push((source as u8, keys));
            }
        }
        held
    }

    /// Session::setHostStatus for its MIDI outputs: the clock outputs resolve against them again, and the parts' MIDI out.
    pub fn set_midi_outputs(&mut self, outputs: Vec<MidiEndpoint>) {
        if outputs == self.midi_outputs {
            return;
        }
        self.midi_outputs = outputs;
        let rules = self.clock_outputs.clone();
        let _ = self.set_clock_outputs(rules); // valid: they were taken before
        if self.parts.iter().any(|p| !p.midi_out.devices.is_empty()) {
            self.resolve_selectors();
        }
    }
}

pub const NOTE_QUEUE: usize = 128; // Session::noteQueueCapacity
const BUILT_IN_SOURCE: u8 = 0; // note_zone.h's builtInSource
const UNTAGGED_SOURCE: u8 = 0xFF; // note_zone.h's untaggedSource
const MAX_SOURCES: usize = 64; // note_zone.h's maxSources
const PEDALS: [u8; 3] = [64, 66, 67]; // sustain, sostenuto, soft: the controllers a route holds by source
pub const MAX_INPUT_EVENTS: usize = 256; // Session::maxInputEvents
pub const MAX_CLOCK_EVENTS: usize = 1024; // Session::maxClockEvents
const MAX_MIDI_OUT: usize = 1024 + 8; // Graph::maxMidiOut and the clock's
// This thread's next block panics once past its argument checks (a_failed_block_is_silent, below).
#[cfg(test)]
thread_local!(static PANIC_IN_BLOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
const MASTER_SLOTS: [u32; 2] = [1, 2]; // Session::masterSlots
pub const COMMAND_CAPACITY: usize = 4096; // Session::commandCapacity
const HISTORY_CAPACITY: usize = 4096; // Session::historyCapacity
const MAX_EVENTS: usize = 2048; // kick::clap::Host::maxEvents
const UNREPORTED_VALUES: u64 = u64::MAX; // PluginHost::unreportedValues

/// What changed (control.h's ChangeKind).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChangeKind {
    Value,
    GestureBegin,
    GestureEnd,
    Resync,
    Graph,
}
/// One change in the sequence clients follow (control.h's Change).
#[derive(Clone, Copy, Debug)]
pub struct Change {
    pub sequence: u64,
    pub kind: ChangeKind,
    pub node: u32,
    pub param: u32,
    pub value: f64,
    pub plugin: bool,
}
/// The changes after a client's cursor: the latest sequence, whether some were lost, and those kept.
pub struct Changes {
    pub latest: u64,
    pub lost: bool,
    pub events: Vec<Change>,
}
/// A parameter as params.list describes it (control.h's ParamInfo).
pub type ParamInfo = Parameter;

/// One sound context reported by `sounds.get`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoundContext {
    pub id: u32,
    pub name: String,
    pub selected_channels: u32,
    pub active_voices: u32,
    pub idle: bool,
}

/// Control::Sounds: a node's sound contexts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sounds {
    pub capacity: u32,
    pub mode: String,
    pub contexts: Vec<SoundContext>,
}

/// An f64 in an atomic, as the C++ std::atomic<double>.
struct AtomicF64(AtomicU64);
impl AtomicF64 {
    fn new(v: f64) -> Self {
        AtomicF64(AtomicU64::new(v.to_bits()))
    }
    fn load(&self, o: std::sync::atomic::Ordering) -> f64 {
        f64::from_bits(self.0.load(o))
    }
    fn store(&self, v: f64, o: std::sync::atomic::Ordering) {
        self.0.store(v.to_bits(), o);
    }
}

/// What the control and audio threads share.
struct Shared {
    rate: AtomicF64,
    playing: AtomicBool,
    stopped: AtomicBool, // set_playing(false), or a followed host's stop, since the last service: note effects to stop
    tempo: AtomicF64,    // written by the control thread only (issue #471)
    // A ramp request (target, length: seconds, or beats when negative, curve) under the seqlock ramp_seq.
    ramp_seq: AtomicU32,
    ramp_target: AtomicF64,
    ramp_length: AtomicF64,
    ramp_curve: AtomicU8,
    clock_source: AtomicU8,
    link: Arc<crate::link::Clock>,
    status_playing: AtomicBool,
    status_tempo: AtomicF64,
    status_beat: AtomicF64,
    status_bar: [AtomicF64; 2], // where a bar starts and how long it is, in beats
    // The note queue: one producer (the control thread), one consumer (the audio thread); each event as its words.
    notes: Box<[[AtomicU64; 8]]>,
    note_sources: Box<[AtomicU8]>,
    note_targets: Box<[AtomicU32]>,
    note_head: AtomicU64,
    note_tail: AtomicU64,
    panic: AtomicBool,
    all_off: AtomicBool,     // all_notes_off, not a queue overflow: plugins behind note effects are reset too
    end_ringing: AtomicBool, // all_notes_off: ring_out ends the last Performance's plugins at once
    dropped_notes: AtomicU64,
    frames_processed: AtomicU64,
    block_frames: AtomicU32, // the audio thread's last block (Session::blockFrames_)
    pause_held: AtomicBool,   // Session::pause_ (AudioPause): control thread wants whole callbacks paused
    pause_inside: AtomicBool, // audio thread is currently inside SessionAudio::process_with
    install_pauses: AtomicU32, // package install pauses held (#986): every block is silent while any is
    // The Performance's input (input.get/set): poly aftertouch (the default) passes key pressure per note, channel (false)
    // folds it (SessionAudio::fold_pressure); controls off, assignable controls play nothing.
    poly_aftertouch: AtomicBool,
    input_controls: AtomicBool,
    clock_ports: AtomicU64,
    ignored_sources: AtomicU64,
    gone_sources: AtomicU64, // inputs that went away, which the next block takes: their wheels go back to rest
    // Keyboard octave/transpose (#982): the combined shift in semitones, written by the control thread.
    note_shift: AtomicI8,
    unshifted: AtomicU64, // apps' own sources (#985), a bit each: Octave/Transpose leaves them alone
    // The keys held on each source (Session::heldKeys_), two words a source: the audio thread's holdKeys writes them.
    held_keys: [AtomicU64; MAX_SOURCES * 2],
    /// Each source's pedals down (CC 64, 66, 67), a bit a channel: what a source that goes away is made to let go.
    held_pedals: [AtomicU64; MAX_SOURCES],
    /// RFC 0048 step 7a: what is played, for the UIs that read it (ui.performance); the audio thread writes it.
    live_input: live_input::LiveInput,
    // engine.timing's callback histograms (block_times, audio thread) and the device start (audio_started).
    timing: Arc<workers::CallbackTiming>,
    meter_state: Arc<meters::MeterShared>,
    app_audio: crate::app_audio::AppAudioShared,
}

// AudioPause from core/engine/include/oscairn/graph.h: the session and graph each have their own pair.
struct PauseHold {
    shared: Arc<Shared>,
}

impl PauseHold {
    fn new(shared: Arc<Shared>) -> Self {
        shared.pause_held.store(true, SeqCst);
        while shared.pause_inside.load(SeqCst) {
            std::thread::yield_now();
        }
        Self { shared }
    }
}

impl Drop for PauseHold {
    fn drop(&mut self) {
        self.shared.pause_held.store(false, SeqCst);
    }
}

/// Audio paused while a package install job runs (#986): held notes are let go, and every block is silent until every
/// one held drops. The job and its thread each hold one, so a thread that ends or panics, or a cancel, lets the audio go.
/// Unlike `PauseHold` it never waits for the audio thread, and a `PauseHold` taken during the install leaves it in place.
pub(super) struct InstallPause {
    shared: Arc<Shared>,
}

impl InstallPause {
    fn new(shared: Arc<Shared>) -> Self {
        if shared.install_pauses.fetch_add(1, SeqCst) == 0 {
            all_notes_off(&shared);
        }
        Self { shared }
    }
}

impl Drop for InstallPause {
    fn drop(&mut self) {
        self.shared.install_pauses.fetch_sub(1, SeqCst);
    }
}

struct PauseBlock {
    shared: Arc<Shared>,
    entered: bool,
}

impl PauseBlock {
    fn new(shared: Arc<Shared>) -> Self {
        shared.pause_inside.store(true, SeqCst);
        let entered = !shared.pause_held.load(SeqCst);
        if !entered {
            shared.pause_inside.store(false, SeqCst);
        }
        Self { shared, entered }
    }
}

impl Drop for PauseBlock {
    fn drop(&mut self) {
        if self.entered {
            self.shared.pause_inside.store(false, SeqCst);
        }
    }
}

fn all_notes_off(s: &Shared) {
    s.all_off.store(true, Relaxed);
    s.panic.store(true, Release);
    s.end_ringing.store(true, Release);
}

/// Atomic flags only: a controller's button plays it at once.
fn set_playing(s: &Shared, playing: bool) {
    s.playing.store(playing, SeqCst);
    if !playing {
        s.stopped.store(true, Release);
    }
}

fn curve_number(c: TempoCurve) -> u8 {
    match c {
        TempoCurve::Linear => 0,
        TempoCurve::Exponential => 1,
        TempoCurve::SCurve => 2,
    }
}
fn curve_of(n: u8) -> TempoCurve {
    match n {
        1 => TempoCurve::Exponential,
        2 => TempoCurve::SCurve,
        _ => TempoCurve::Linear,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum WireKind {
    Audio,
    Notes,
}

/// One channel's route by its ends (node, port, channel each) and its live gain slots, as compileWires keys them.
type RouteKey = ((u32, u32, u32, u32, u32, u32), [u8; 4]);

/// Who made a wire: a part's chain, or the user in Routing (parts.h's WireOwner).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WireOwner {
    Part,
    User,
}

/// A part wire through empty buses: a part's fader (fader wires), then those buses, in order along each way.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WireVia {
    pub bus: u32,
    pub level: f64,
    pub pan: f64,
    pub mute: bool,
    /// As the wire's: its first `faders` faders scale it, and its level and mute with those at unity (and, `unsent`, its send).
    pub faders: usize,
    pub fixed: f64,
    pub unsent: f64,
    pub fixed_mute: bool,
}

/// One audio or note edge (parts.h's Wire).
#[derive(Clone, Debug, PartialEq)]
pub struct Wire {
    pub id: u32,
    pub kind: WireKind,
    pub owner: WireOwner,
    /// The part that made it, for part wires.
    pub part: u32,
    pub from: u32,
    pub to: u32,
    pub from_port: u32,
    pub to_port: u32,
    /// Explicit channel pairs (from, to); none follows the channel rules.
    pub channels: Vec<(u32, u32)>,
    pub level: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
    /// Note wires: the zones notes must pass; none passes all.
    pub zones: Vec<NoteZone>,
    /// Part wires: the bus it sends to, the split lane it joins from, whether it is where the part plays.
    pub send: u32,
    pub split: u32,
    pub lane: u32,
    pub fader: bool,
    /// Fader wires: the pan its lane and buses add to the part's, before the clamp.
    pub share: f64,
    /// Part wires through empty buses: its part's fader (fader wires), then those buses, in order along each way.
    pub via: Vec<WireVia>,
    pub connected: bool,
    pub enabled: bool,
    /// Live gains: the parts whose faders scale it, its level and mute with those at unity, and whether they hold.
    pub faders: Vec<u32>,
    pub fixed: f64,
    pub unsent: f64,
    pub fixed_mute: bool,
    pub live: bool,
}

impl Default for Wire {
    fn default() -> Self {
        Wire {
            id: 0,
            kind: WireKind::Audio,
            owner: WireOwner::User,
            part: 0,
            from: 0,
            to: 0,
            from_port: 0,
            to_port: 0,
            channels: Vec::new(),
            level: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            zones: Vec::new(),
            send: 0,
            split: 0,
            lane: 0,
            fader: false,
            share: 0.0,
            via: Vec::new(),
            connected: true,
            enabled: true,
            faders: Vec::new(),
            fixed: 1.0,
            unsent: 1.0,
            fixed_mute: false,
            live: false,
        }
    }
}

/// One pad's assignment (pads.h's PadAssignment).
#[derive(Clone, Copy, PartialEq)]
pub struct Pad {
    pub note: u8,
    pub channel: i8,   // 0..15, or -1: the player's channel
    pub velocity: f64, // 0: as played; up to 1: every press at this velocity
    pub pressure: u8,  // 0 none, 1 poly aftertouch, 2 channel pressure
}

/// Which note each pad plays: eight banks of 16 (pads.h's PadMap).
#[derive(Clone, Copy, PartialEq)]
pub struct PadMap {
    pub bank: u8,
    pub banks: [[Pad; PADS]; PAD_BANKS],
}
pub const PADS: usize = 16;
pub const PAD_BANKS: usize = 8;

/// One held pad's note and pressure mode, kept until released even if the pad map changes (`Session::HeldPad`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct HeldPad {
    key: i16,
    channel: i8,
    pressure: u8,
}

impl Default for HeldPad {
    fn default() -> Self {
        Self { key: -1, channel: 0, pressure: 0 }
    }
}

/// Errors from `Session::replace` distinguishing invalid arguments (`-32602`) from runtime failures (`-32004`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplaceError {
    Invalid(String),
    Failed(String),
}

impl From<oscairn_clap_host::Failure> for ReplaceError {
    fn from(f: oscairn_clap_host::Failure) -> ReplaceError {
        if f.kind == oscairn_clap_host::INVALID_ARGUMENT {
            ReplaceError::Invalid(f.message)
        } else {
            ReplaceError::Failed(f.message)
        }
    }
}

impl Default for PadMap {
    /// Chromatic from C2 (36), each bank the next 16 notes, wrapping past 127; any channel, as played, poly pressure.
    fn default() -> Self {
        let mut banks = [[Pad { note: 0, channel: -1, velocity: 0.0, pressure: 1 }; PADS]; PAD_BANKS];
        for (b, bank) in banks.iter_mut().enumerate() {
            for (i, pad) in bank.iter_mut().enumerate() {
                pad.note = ((36 + PADS * b + i) % 128) as u8;
            }
        }
        PadMap { bank: 0, banks }
    }
}

impl PadMap {
    /// PadMap::valid.
    pub fn valid(&self) -> bool {
        usize::from(self.bank) < PAD_BANKS
            && self.banks.iter().flatten().all(|a| a.note <= 127 && (-1..=15).contains(&a.channel) && (0.0..=1.0).contains(&a.velocity) && a.pressure <= 2)
    }
}

/// Where the transport stands, as transport.get reads it.
pub struct TransportState {
    pub playing: bool,
    pub tempo: f64,
    pub beat: f64,
    pub clock_outputs: Vec<DeviceRule>,
}

/// The control thread's Session.
pub struct Session {
    pub rate: f64,
    pub frames: u32,
    graph: Graph,
    // The host's AudioLayout port names, kept beside the engine core's nameless ports.
    input_names: Vec<String>,
    output_names: Vec<String>,
    app_audio_ports: Vec<AppAudioEntry>,
    app_audio_pending_clears: Vec<(usize, Arc<crate::app_audio::AppAudioRing>)>,
    app_audio_retired: Vec<(u64, Arc<crate::app_audio::AppAudioRing>)>,
    app_audio_gen: u64,
    audio: Option<SessionAudio>,
    shared: Arc<Shared>,
    nodes: BTreeMap<u32, String>,
    // Edits since the last commit (Session::staged_).
    staged: bool,
    wires: Vec<Wire>,
    next_wire: u32,
    parts: Vec<Part>,
    // A part being loaded from a Sound: its own load is not an edit to mark it modified.
    loading: BTreeSet<u32>,
    next_part: u32,
    // Live gain slots: each part's fader, its pan's left and right, and each send's level.
    fader_slots: BTreeMap<u32, u8>,
    pan_slots: BTreeMap<u32, [u8; 2]>,
    send_slots: BTreeMap<(u32, u32), u8>,
    fresh_slots: BTreeSet<u8>,
    // Faders, pans and sends whose routes had to bake their gains instead of using a slot.
    static_faders: BTreeSet<u32>,
    lane_faders: BTreeSet<(u32, u32)>, // controls::lane_faders as the wires were last compiled
    static_pans: BTreeSet<u32>,
    static_sends: BTreeSet<(u32, u32)>,
    active_outputs: BTreeMap<usize, u64>,
    revision: u64,
    sequence: u64,
    history: VecDeque<Change>,
    // Parameter values and gestures waiting for their plugins, by address, and how many in all.
    pending: BTreeMap<(u32, u32), VecDeque<(ChangeKind, f64)>>,
    command_count: usize,
    glides: morph::Glides,
    observed: BTreeMap<(u32, u32), f64>,
    output_drops: BTreeMap<u32, u64>,
    parameter_revisions: BTreeMap<u32, u64>,
    value_revisions: BTreeMap<u32, u64>,
    values_compared: u64, // Session::parametersCompared
    // Nodes whose worker gave up refusing the state it was given back, already noticed (oscairn#331).
    state_refusal_noticed: BTreeSet<u32>,
    // graph.get's parameterRevision: a node's, kept while its plugin's description stays (Session::graphState).
    info_revisions: BTreeMap<u32, (std::sync::Weak<oscairn_engine_core::pool::Host>, u64, u64)>,
    info_revision: u64,
    info_reserved: u64,
    pads: PadMap,
    held_pads: [HeldPad; PADS],
    ignored_inputs: Vec<String>,
    host_ignored: Vec<String>,
    clock_outputs: Vec<DeviceRule>,
    /// Whether the panel's TEMPO lamp was last set lit; none before the first service.
    tempo_lamp: Option<bool>,
    link: link::State,
    // Each node's stored mode when off (graph.offMode, issue 477); absent: the default where it is placed (off_mode).
    off_modes: BTreeMap<u32, OffMode>,
    // Plugins switched off (graph.enable, scenes), and those of them that have rung out since (Session::disabled_,
    // rungOut_): an off plugin's sound goes on until it has rung out.
    disabled: BTreeSet<u32>,
    rung_out: BTreeSet<u32>,
    // Plugins switched off since the last commit: what their lanes moved settles once the plan without them is in (#918).
    lanes_stopped: BTreeSet<u32>,
    // Undo (undo.rs): the steps either way, the model as the last step left it, and how they are being made.
    undo: Vec<undo::Step>,
    redo: Vec<undo::Step>,
    baseline: Option<Arc<undo::Model>>,
    together: u32,
    together_start: Option<Arc<undo::Model>>,
    together_label: String,
    quiet: u32,
    mergeable: bool,
    grouping: u32,
    grouped: Vec<undo::ParameterChange>,
    group_label: String,
    // Scenes (scenes.rs), the master's level and pan, and edits since the last commit that live gains already play.
    scenes: scenes::Scenes,
    master_level: f64,
    master_pan: f64,
    live_edit: bool,
    live_mute: bool,
    // Until the wires first compile, the master is baked into routes (staticMaster_): moving it compiles them.
    static_master: bool,
    // Controls (controls.rs), and whether the next commit is played (a control moved): its gains ramp.
    controls: controls::Controls,
    ramp_gains: bool,
    // Physical controls (assignments.rs) and the device's control groups (controller_input.rs).
    physical: assignments::Physical,
    /// The system-wide scene select's control (issue #15); empty: none.
    scene_select: String,
    controller: controller_input::ControllerInput,
    // The host's MIDI inputs (the host status's midiInputs).
    midi_inputs: Vec<parts::MidiEndpoint>,
    // The host's MIDI outputs (the host status's midiOutputs), which clock outputs resolve against.
    midi_outputs: Vec<parts::MidiEndpoint>,
    // The rest of the host status: its audio device's state.
    host_audio: HostAudio,
    // RFC 0016's node roles.
    roles: BTreeMap<u32, String>,
    // RFC 0052's item pickers (item_choice.rs): each node's itemChoices; its layout's pickers, read once per instance (by
    // its host's address); what the load rule found for a picker ("changed", "missing"; absent: ok); each filter
    // parameter's value as last sent, with the frames processed then.
    item_choices: BTreeMap<u32, Vec<item_choice::StoredChoice>>,
    pickers: BTreeMap<u32, (usize, Vec<item_choice::LayoutPicker>)>,
    choice_states: BTreeMap<(u32, String), String>,
    modes: BTreeMap<(u32, String), item_choice::ModeSeen>,
    // RFC 0033's key, the Performance's.
    key: parts::MusicalKey,
    // RFC 0020's recording and capture buffer state (recording.rs).
    recording: recording::State,
    // The save state (Session::serial_, floor_, saved_): each step's serial, the state with no step left to undo, and
    // the state last saved (u64::MAX: none, since its info changed).
    serial: u64,
    floor: u64,
    saved: u64,
    saved_graph: undo::SavedGraph,
    performance: performance::State,
    audition: Option<audition::Auditioning>,
    trust: trust::State,
    library: Option<crate::files::library::Library>,
    saved_items: BTreeMap<String, (String, Arc<budget::SavedItem>)>, // by folder: the content hash it was read at, and what library.query reads of it
    // What oscairn.assets draft 5's list answers plugins from (RFC 0052): never freed, since copies of the asset table may
    // outlive the session (a version move's workers); emptied when it drops.
    item_listing: &'static crate::files::library::ItemListing,
    pub(crate) exports: crate::rpc::ExportJobs,
    repositories: repositories::State,
    packages_install: packages_install::State,
    budget: budget::State,
    versions: versions::State,
    hosts: hosts::Hosts,
    workers: workers::State, // plugins in workers: the load guard, engine.timing's counts at its last reset
}

/// What an off plugin does (parts.h's OffMode, issue 477).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffMode {
    BypassTrails,
    BypassNoTrails,
    Silent,
}

impl OffMode {
    pub fn name(self) -> &'static str {
        match self {
            OffMode::BypassTrails => "bypassTrails",
            OffMode::BypassNoTrails => "bypassNoTrails",
            OffMode::Silent => "silent",
        }
    }
    pub fn named(name: &str) -> Option<OffMode> {
        [OffMode::BypassTrails, OffMode::BypassNoTrails, OffMode::Silent].into_iter().find(|m| m.name() == name)
    }
}

/// The audio thread's Session.
pub struct SessionAudio {
    graph: GraphAudio,
    recorder: oscairn_engine_core::recorder::RecorderAudio,
    shared: Arc<Shared>,
    transport: Transport,
    max_frames: u32,
    following: ClockSource,
    following_tempo: f64,
    link: crate::link::Follower,
    heard_at: i64,
    ramp_taken: u32,
    merged: Box<[Event]>,
    merged_sources: Box<[u8]>,
    merged_targets: Box<[u32]>,
    // fold_pressure's: each channel's keys' pressure, and the channel pressure last sent.
    key_pressure: [[u8; 128]; 16],
    pressure_sent: [u8; 16],
    // MIDI for hardware outputs (midi_output): the block's taps' and clock's, in time order.
    midi_out: Box<[MidiMessage]>, // MAX_MIDI_OUT, made with the Session: off the stack of whoever builds or moves it
    midi_out_count: usize,
    // Clock out (Session::clock): the outputs running last block, whether it played, where it ended (beats), the next pulse.
    last_clock_ports: u64,
    clock_playing: bool,
    clock_end: f64,
    next_pulse: i64,
    clock_waiting: u64, // the outputs to start at the next sixteenth
    app_audio: crate::app_audio::AppAudioPlayer,
    silent: Box<[f32]>,
}

/// Control-thread record for one registered virtual App audio input port (#985 Slice 2).
pub(crate) struct AppAudioEntry {
    pub info: crate::app_audio::AppAudioInfo,
    pub slot: usize,
    pub ring: Arc<crate::app_audio::AppAudioRing>,
}

/// Session::MidiClockEvent: a MIDI clock message from the preceding interval, at its absolute sample.
#[repr(C)] // the C++'s, across the C seam
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MidiClockEvent {
    pub status: u8,
    pub sample_time: i64,
    pub song_position: u16,
}

/// The ports' channels, by ID, of a node or the graph's own ends.
fn channels_of(graph: &Graph, node: u32, port: u32, input: bool) -> Option<u32> {
    if node == GRAPH_INPUT || node == GRAPH_OUTPUT {
        // The graph's own input sends the layout's inputs; its output receives the layout's outputs.
        return layout_ports(graph, node, input).and_then(|l| l.iter().find(|p| p.id == port)).map(|p| p.channels);
    }
    graph.node(node)?.host.ports(input, |p| p.iter().find(|p| p.id == port).map(|p| p.channels))
}
/// parts.cpp's portsOf for the graph's own ends.
fn layout_ports(graph: &Graph, node: u32, input: bool) -> Option<&[oscairn_engine_core::graph::Port]> {
    match (node, input) {
        (GRAPH_INPUT, false) => Some(graph.input_ports()),
        (GRAPH_OUTPUT, true) => Some(graph.output_ports()),
        _ => None,
    }
}
fn sends_audio(graph: &Graph, node: u32) -> bool {
    if node == GRAPH_INPUT {
        return !graph.input_ports().is_empty();
    }
    node != GRAPH_OUTPUT && graph.node(node).is_some_and(|n| n.host.ports(false, |p| !p.is_empty()))
}
fn takes_audio(graph: &Graph, node: u32) -> bool {
    if node == GRAPH_OUTPUT {
        return !graph.output_ports().is_empty();
    }
    node != GRAPH_INPUT && graph.node(node).is_some_and(|n| n.host.ports(true, |p| !p.is_empty()))
}
fn sends_notes(graph: &Graph, node: u32) -> bool {
    node == GRAPH_INPUT || graph.node(node).is_some_and(|n| n.host.note_output_ports() > 0)
}
fn takes_notes(graph: &Graph, node: u32) -> bool {
    node != GRAPH_INPUT && node != GRAPH_OUTPUT && graph.node(node).is_some_and(|n| n.host.note_input_ports() > 0)
}
/// A plugin with lanes alone (an LFO): in a part's chain what reaches it goes on past it.
fn sends_only_lanes(graph: &Graph, node: u32) -> bool {
    graph.contains(node) && !sends_audio(graph, node) && !sends_notes(graph, node)
}
fn main_port(graph: &Graph, node: u32, input: bool) -> Result<u32, String> {
    if node == GRAPH_INPUT || node == GRAPH_OUTPUT {
        let first = layout_ports(graph, node, input).and_then(<[_]>::first);
        return first.map(|p| p.id).ok_or_else(|| "the graph has no such audio port".to_owned());
    }
    let main = graph.node(node).ok_or("no main audio port")?.host.main_ports(input)?;
    main.first().copied().ok_or_else(|| "no main audio port".to_owned())
}
/// An audio wire's channel pairs and gains at `gain` (parts.cpp's pairs), or none when the ports do not fit.
fn pairs(graph: &Graph, w: &Wire, gain: f64) -> Option<Vec<(u32, u32, f64)>> {
    let (n, m) = (channels_of(graph, w.from, w.from_port, false)?, channels_of(graph, w.to, w.to_port, true)?);
    let mut result = if !w.channels.is_empty() {
        let mut list = Vec::with_capacity(w.channels.len());
        for &(a, b) in &w.channels {
            if a >= n || b >= m {
                return None;
            }
            list.push((a, b, gain));
        }
        list
    } else if n == m {
        (0..n).map(|c| (c, c, gain)).collect()
    } else if n == 1 && m == 2 {
        vec![(0, 0, gain), (0, 1, gain)]
    } else if n == 2 && m == 1 {
        vec![(0, 0, gain * std::f64::consts::FRAC_1_SQRT_2), (1, 0, gain * std::f64::consts::FRAC_1_SQRT_2)]
    } else {
        return None;
    };
    if m == 2 {
        for p in &mut result {
            p.2 *= if p.1 != 0 { (1.0 + w.pan).min(1.0) } else { (1.0 - w.pan).min(1.0) };
        }
    }
    Some(result)
}

impl Session {
    pub fn new(rate: f64, frames: u32) -> Result<Session, String> {
        Session::with_layout(rate, frames, Vec::new(), vec![oscairn_engine_core::graph::Port { id: 0, channels: 2 }])
    }

    /// Session::Session with an AudioLayout: the hardware's input ports (sent from GRAPH_INPUT) and output ports.
    pub fn with_layout(rate: f64, frames: u32, inputs: Vec<oscairn_engine_core::graph::Port>, outputs: Vec<oscairn_engine_core::graph::Port>) -> Result<Session, String> {
        Self::with_layout_named(rate, frames, inputs, outputs, Vec::new(), Vec::new())
    }

    /// The same layout with the host's port names ("Input" and "Main" where it gives none), as ChannelMap::layout supplies them to the C++ Session.
    pub(crate) fn with_layout_named(
        rate: f64,
        frames: u32,
        inputs: Vec<oscairn_engine_core::graph::Port>,
        outputs: Vec<oscairn_engine_core::graph::Port>,
        input_names: Vec<String>,
        output_names: Vec<String>,
    ) -> Result<Session, String> {
        if !rate.is_finite() || rate <= 0.0 || frames == 0 {
            return Err("session needs a positive sample rate and block size".into());
        }
        let _ = timing::now(); // initialize the monotonic origin before the audio thread starts
        if let Ok(home) = crate::files::data_home() {
            install_undo::recover_installs(&home); // before anything here reads a package
        }
        let names = |given: Vec<String>, count: usize, unnamed: &str| (0..count).map(|i| given.get(i).cloned().unwrap_or_else(|| unnamed.to_owned())).collect();
        let input_names = names(input_names, inputs.len(), "Input");
        let output_names = names(output_names, outputs.len(), "Main");
        let (graph, graph_audio) = Graph::with_layout(rate, frames, inputs, outputs).map_err(|r| r.0.to_owned())?;
        let shared = Arc::new(Shared {
            rate: AtomicF64::new(rate),
            playing: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            tempo: AtomicF64::new(120.0),
            ramp_seq: AtomicU32::new(0),
            ramp_target: AtomicF64::new(0.0),
            ramp_length: AtomicF64::new(0.0),
            ramp_curve: AtomicU8::new(0),
            clock_source: AtomicU8::new(0),
            link: Arc::default(),
            status_playing: AtomicBool::new(false),
            status_tempo: AtomicF64::new(120.0),
            status_beat: AtomicF64::new(0.0),
            status_bar: [AtomicF64::new(0.0), AtomicF64::new(4.0)],
            notes: (0..NOTE_QUEUE).map(|_| Default::default()).collect(),
            note_sources: (0..NOTE_QUEUE).map(|_| AtomicU8::new(0)).collect(),
            note_targets: (0..NOTE_QUEUE).map(|_| AtomicU32::new(0)).collect(),
            note_head: AtomicU64::new(0),
            note_tail: AtomicU64::new(0),
            panic: AtomicBool::new(false),
            all_off: AtomicBool::new(false),
            end_ringing: AtomicBool::new(false),
            dropped_notes: AtomicU64::new(0),
            frames_processed: AtomicU64::new(0),
            block_frames: AtomicU32::new(0),
            pause_held: AtomicBool::new(false),
            pause_inside: AtomicBool::new(false),
            install_pauses: AtomicU32::new(0),
            poly_aftertouch: AtomicBool::new(true),
            input_controls: AtomicBool::new(true),
            clock_ports: AtomicU64::new(0),
            ignored_sources: AtomicU64::new(0),
            gone_sources: AtomicU64::new(0),
            note_shift: AtomicI8::new(0),
            unshifted: AtomicU64::new(0),
            held_keys: std::array::from_fn(|_| AtomicU64::new(0)),
            held_pedals: std::array::from_fn(|_| AtomicU64::new(0)),
            live_input: live_input::LiveInput::new(),
            timing: Arc::new(workers::CallbackTiming::default()),
            meter_state: Arc::new(meters::MeterShared::default()),
            app_audio: crate::app_audio::AppAudioShared::new(),
        });
        let mut transport = Transport::new(rate, 120.0);
        transport.set_playing(false);
        let capacity = NOTE_QUEUE + 256 + 1; // the queue, maxInputEvents and one
        let (recording_state, recorder_audio) = recording::State::new(rate, frames);
        let audio = SessionAudio {
            graph: graph_audio,
            recorder: recorder_audio,
            shared: shared.clone(),
            transport,
            max_frames: frames,
            following: ClockSource::Internal,
            following_tempo: 120.0,
            link: crate::link::Follower::new(shared.link.clone()),
            heard_at: 0,
            ramp_taken: 0,
            merged: vec![Event::default(); capacity].into_boxed_slice(),
            merged_sources: vec![0; capacity].into_boxed_slice(),
            merged_targets: vec![0; capacity].into_boxed_slice(),
            key_pressure: [[0; 128]; 16],
            pressure_sent: [0; 16],
            midi_out: vec![MidiMessage { time: 0, ports: 0, size: 0, bytes: [0; 3] }; MAX_MIDI_OUT].into_boxed_slice(),
            midi_out_count: 0,
            last_clock_ports: 0,
            clock_playing: false,
            clock_end: 0.0,
            next_pulse: 0,
            clock_waiting: 0,
            app_audio: crate::app_audio::AppAudioPlayer::new(frames),
            silent: vec![0.0f32; frames as usize].into_boxed_slice(),
        };
        let mut session = Session {
            rate,
            frames,
            graph,
            input_names,
            output_names,
            app_audio_ports: Vec::new(),
            app_audio_pending_clears: Vec::new(),
            app_audio_retired: Vec::new(),
            app_audio_gen: 0,
            audio: Some(audio),
            shared,
            nodes: BTreeMap::new(),
            staged: false,
            wires: Vec::new(),
            next_wire: 1,
            parts: Vec::new(),
            loading: BTreeSet::new(),
            next_part: 1,
            fader_slots: BTreeMap::new(),
            pan_slots: BTreeMap::new(),
            send_slots: BTreeMap::new(),
            fresh_slots: BTreeSet::new(),
            static_faders: BTreeSet::new(),
            lane_faders: BTreeSet::new(),
            static_pans: BTreeSet::new(),
            static_sends: BTreeSet::new(),
            active_outputs: BTreeMap::new(),
            revision: 0,
            sequence: 0,
            history: VecDeque::new(),
            pending: BTreeMap::new(),
            glides: morph::Glides::default(),
            command_count: 0,
            observed: BTreeMap::new(),
            output_drops: BTreeMap::new(),
            parameter_revisions: BTreeMap::new(),
            value_revisions: BTreeMap::new(),
            values_compared: 0,
            state_refusal_noticed: BTreeSet::new(),
            info_revisions: BTreeMap::new(),
            info_revision: 0,
            info_reserved: 0,
            pads: PadMap::default(),
            held_pads: [HeldPad::default(); PADS],
            ignored_inputs: Vec::new(),
            host_ignored: Vec::new(),
            clock_outputs: Vec::new(),
            tempo_lamp: None,
            link: link::State::default(),
            off_modes: BTreeMap::new(),
            disabled: BTreeSet::new(),
            lanes_stopped: BTreeSet::new(),
            rung_out: BTreeSet::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            baseline: None,
            together: 0,
            together_start: None,
            together_label: String::new(),
            quiet: 0,
            mergeable: false,
            grouping: 0,
            grouped: Vec::new(),
            group_label: String::new(),
            static_master: true,
            controls: controls::Controls::default(),
            ramp_gains: false,
            physical: assignments::Physical::default(),
            scene_select: String::new(),
            controller: controller_input::ControllerInput::default(),
            midi_inputs: Vec::new(),
            midi_outputs: Vec::new(),
            host_audio: HostAudio::default(),
            roles: BTreeMap::new(),
            item_choices: BTreeMap::new(),
            pickers: BTreeMap::new(),
            choice_states: BTreeMap::new(),
            modes: BTreeMap::new(),
            key: parts::MusicalKey::default(),
            scenes: scenes::Scenes::default(),
            master_level: 1.0,
            master_pan: 0.0,
            live_edit: false,
            live_mute: false,
            serial: 0,
            floor: 0,
            saved: 0,
            saved_graph: undo::SavedGraph::default(),
            performance: performance::State::default(),
            audition: None,
            recording: recording_state,
            trust: trust::State::default(),
            library: None,
            saved_items: BTreeMap::new(),
            item_listing: Box::leak(Box::default()),
            exports: Default::default(),
            repositories: repositories::State::default(),
            packages_install: packages_install::State::default(),
            budget: budget::State::default(),
            versions: versions::State::default(),
            hosts: hosts::Hosts::default(),
            workers: workers::State::new(),
        };
        session.performance.keep_tempo = performance::saved_keep_tempo();
        session.performance.usb_level = performance::saved_usb_level();
        session.performance.usb_output = performance::saved_usb_output();
        session.performance.output_mode = performance::saved_output_mode();
        session.graph.set_output_mode(session.performance.output_mode);
        session.performance.output_mirrors = performance::saved_output_mirrors();
        session.graph.set_output_mirrors(session.performance.output_mirrors);
        session.scene_select = assignments::saved_scene_select();
        session.recording.capture_buffer = recording::saved_capture_buffer();
        session.baseline = Some(Arc::new(session.model()));
        session.set_assets(None); // the list's items, with no store until the host lends one
        session.recover_version_moves();
        crate::files::versions::settle_installs();
        Ok(session)
    }

    /// The library of saved items, opened on first use (`Session::library`).
    pub(in crate::session) fn library(&mut self) -> Result<&mut crate::files::library::Library, String> {
        if self.library.is_none() {
            let mut library = match self.item_listing.take_opened() {
                Some(library) => library,
                None => crate::files::library::Library::new(std::path::Path::new(""), crate::files::item_types::built_in(), "")?,
            };
            library.publish_to(self.item_listing);
            self.library = Some(library);
        }
        self.library.as_mut().ok_or_else(|| "library not opened".to_owned())
    }

    /// Session::setHostStatus's audio device: what the host says of it, shown in session.status.
    pub fn set_host_audio(&mut self, audio: HostAudio) {
        self.host_audio = audio;
    }
    /// Session::setHostControllers' ignored inputs: a host profile's, beside midi.ignore's.
    pub fn set_host_ignored(&mut self, names: Vec<String>) {
        self.host_ignored = names;
        self.apply_ignored();
    }

    /// The audio thread's half, once.
    pub fn take_audio(&mut self) -> Option<SessionAudio> {
        let audio = self.audio.take()?;
        self.shared.timing.audio_started(); // AudioEngine::prepare's first stream start (AudioEngine.cpp:818)
        Some(audio)
    }
    /// Whether a path is in the library's own storage (`Session::inLibrary`).
    pub fn in_library(&self, path: &str) -> bool {
        if path.is_empty() {
            return false;
        }
        let Some(at) = performance::weakly_canonical(std::path::Path::new(path)) else { return false; };
        let Some(home) = self.library.as_ref().map(|l| l.home().to_path_buf()).or_else(|| crate::files::data_home().ok()) else { return false; };
        for root in [home.join("Performances"), home.join("Sounds"), home.join("Libraries")] {
            let Some(root) = performance::weakly_canonical(&root) else { continue; };
            if at != root && at.strip_prefix(&root).is_ok() {
                return true;
            }
        }
        false
    }

    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The host's name for an audio layout input port, as graph.get reports it.
    pub(crate) fn input_port_name(&self, port: u32) -> Option<&str> {
        let index = self.graph.input_ports().iter().position(|p| p.id == port)?;
        self.input_names.get(index).map(String::as_str)
    }
    /// The host's name for an audio layout output port, as graph.get and recording report it.
    pub(crate) fn output_port_name(&self, port: u32) -> Option<&str> {
        let index = self.graph.output_ports().iter().position(|p| p.id == port)?;
        self.output_names.get(index).map(String::as_str)
    }
    /// The last Performance's nodes still ringing out in the graph, which are not this one's (RFC 0021).
    pub fn leaving(&self) -> &BTreeSet<u32> {
        &self.performance.leaving
    }
    pub fn wires(&self) -> &[Wire] {
        &self.wires
    }
    pub fn node_name(&self, node: u32) -> Option<&str> {
        self.nodes.get(&node).map(String::as_str)
    }
    /// A node by its name (Session::nodeId).
    pub fn node_id(&self, name: &str) -> Option<u32> {
        self.nodes.iter().find(|(_, n)| n.as_str() == name).map(|(id, _)| *id)
    }

    /// Session::add: share an eligible instance when OSCAIRN_SHARING requests it, else add a new one.
    pub fn add(&mut self, name: &str, path: &str, plugin_id: &str) -> Result<u32, String> {
        if is_self_plugin(plugin_id) {
            return Err(SELF_PLUGIN_ERROR.into());
        }
        Self::added_build(path);
        if let Some(source) = self.sharing_source(path, plugin_id) {
            return self.share_instrument(name, source);
        }
        self.add_instance(name, path, plugin_id)
    }

    /// Session::addEffectContext: a native effect context created from `source` as a node of its own.
    pub fn add_effect_context(&mut self, name: &str, source: u32) -> Result<u32, String> {
        if !name.is_empty() && self.nodes.values().any(|n| n == name) {
            return Err(format!("duplicate node name: {name}"));
        }
        // A context declaring more than the budget leaves is refused before it activates (RFC 0025).
        let room = self.open_memory_room();
        let id = match self.graph.node(source).map(|n| n.host.clone()) {
            Some(host) => performance::in_room(&host, room, || self.graph.add_effect_context(source))?,
            None => self.graph.add_effect_context(source)?, // its refusal names the node
        };
        self.nodes.insert(id, name.to_owned());
        self.within_budget(id, name)?;
        if let Some(node) = self.graph.node(id) {
            let values: Vec<_> = node.host.parameters(|ps| ps.iter().map(|p| ((id, p.id), node.host.parameter_value(p.id))).collect());
            self.observed.extend(values);
        }
        self.staged = true;
        Ok(id)
    }

    /// Session::effectResources: a node's native effect-context resource counters, or `None`.
    pub fn effect_resources(&self, node: u32) -> Result<Option<EffectResources>, String> {
        let n = self.graph.node(node).ok_or_else(|| format!("no node {node}"))?;
        Ok(n.host.effect_resources().map(|r| EffectResources {
            shared_bytes: r.shared_bytes,
            context_bytes: r.context_bytes,
            capacity: r.capacity,
            prepared: r.prepared,
            tail_active: r.tail_active,
        }))
    }

    /// Session::supportsState: whether a node supports saving/restoring plugin state.
    pub fn supports_state(&self, node: u32) -> Result<bool, String> {
        let n = self.graph.node(node).ok_or_else(|| format!("no node {node}"))?;
        Ok(n.host.supports_state())
    }

    /// Session::saveState: save a node's state bundle to `directory`.
    pub fn save_state(&mut self, node: u32, directory: &str) -> Result<(), oscairn_clap_host::Failure> {
        if self.graph.node(node).is_none() {
            return Err(oscairn_clap_host::Failure::invalid(format!("no node {node}")));
        }
        self.end_glides();
        let _ = self.service();
        if self.pending.iter().any(|((n, _), q)| *n == node && !q.is_empty()) {
            return Err(oscairn_clap_host::Failure::runtime("Parameter edits are still pending; retry state export after processing"));
        }
        let host = self.graph.node(node).ok_or_else(|| oscairn_clap_host::Failure::invalid(format!("no node {node}")))?.host.clone();
        // Saved in a folder beside it, on the drive before it takes its name.
        let bundle = oscairn_clap_host::state::Bundle::new(directory)?;
        let whole = bundle.temporary.join("whole");
        host.save_state(&whole.to_string_lossy())?;
        crate::files::versions::sync_tree(&whole);
        bundle.publish_folder(&whole)?;
        crate::files::versions::sync_path(std::path::Path::new(directory).parent().unwrap_or(std::path::Path::new("")));
        Ok(())
    }

    /// Session::hasPluginWindow: whether a node exposes a native plugin window.
    pub fn has_window(&self, node: u32) -> Result<bool, String> {
        let n = self.graph.node(node).ok_or_else(|| format!("no node {node}"))?;
        Ok(n.host.has_window())
    }

    /// The UI a node's plugin declares, as its install kept it beside the plugin (RFC 0048 step 3): None for a plugin
    /// with none, or not installed from a package.
    pub fn plugin_ui(&self, node: u32) -> Result<Option<oscairn_package::ui::Ui>, String> {
        let n = self.graph.node(node).ok_or_else(|| format!("no node {node}"))?;
        let (id, version) = n.host.descriptor(|d| (d.id.to_string_lossy().into_owned(), d.version.to_string_lossy().into_owned()));
        Ok(packages_install::read_plugin_ui("clap", &id, &version))
    }

    /// Session::showPluginWindow: show or hide a node's native plugin window.
    pub fn show_window(&self, node: u32, show: bool, title: &str) -> Result<(), oscairn_clap_host::Failure> {
        let n = self.graph.node(node).ok_or_else(|| oscairn_clap_host::Failure::invalid(format!("no node {node}")))?;
        n.host.show_window(show, title)
    }

    /// Session::presets: a node's presets as `(uri, name)` pairs.
    pub fn presets(&self, node: u32) -> Result<Vec<(String, String)>, oscairn_clap_host::Failure> {
        let n = self.graph.node(node).ok_or_else(|| oscairn_clap_host::Failure::invalid(format!("no node {node}")))?;
        n.host.presets()
    }

    /// The node's LV2 host, for the properties only LV2 plugins have; none for any other plugin.
    #[cfg(feature = "lv2")]
    pub fn lv2(&self, node: u32) -> Option<&oscairn_engine_core::lv2::Lv2Plugin> {
        self.graph.node(node)?.host.lv2()
    }
    /// Session::setProperty: false when the plugin's host refuses it.
    #[cfg(feature = "lv2")]
    pub fn set_property(&mut self, node: u32, uri: &str, value: &oscairn_engine_core::lv2::PropertyValue) -> bool {
        self.performance.edited.insert(node);
        self.lv2(node).is_some_and(|h| h.set_property(uri, value))
    }

    /// Session::dropNode: the node out of the graph and everything kept of it.
    fn drop_node(&mut self, node: u32) {
        self.graph.remove(node);
        self.budget.loaded_bytes.remove(&node);
        self.forget_node(node);
    }
    /// Everything kept of a node but its place in the graph and its memory, which one ringing out still has.
    fn forget_node(&mut self, node: u32) {
        self.nodes.remove(&node);
        self.roles.remove(&node);
        self.off_modes.remove(&node);
        self.item_choices.remove(&node);
        self.pickers.remove(&node);
        self.choice_states.retain(|(n, _), _| *n != node);
        self.modes.retain(|(n, _), _| *n != node);
        self.disabled.remove(&node);
        self.rung_out.remove(&node);
        self.output_drops.remove(&node);
        self.parameter_revisions.remove(&node);
        self.value_revisions.remove(&node);
        let gone: usize = self.pending.iter().filter(|((n, _), _)| *n == node).map(|(_, q)| q.len()).sum();
        self.command_count -= gone;
        self.pending.retain(|(n, _), _| *n != node);
        self.forget_glides(node);
        self.observed.retain(|(n, _), _| *n != node);
        self.scenes.untouched.retain(|at| at.0 != node);
        self.physical.play.pages.retain(|(n, _)| *n != node);
    }

    /// Session::editWires: an edit of the parts and wires compiled into the graph; one that fails leaves them as they were.
    fn edit_wires<T>(&mut self, edit: impl FnOnce(&mut Session) -> Result<T, String>) -> Result<T, String> {
        let (parts, wires) = (self.parts.clone(), self.wires.clone());
        let edited = edit(self).and_then(|t| {
            parts::fit_groups(&mut self.parts, &self.controls.list);
            self.sync_wires().map(|()| t)
        });
        match edited {
            Ok(t) => Ok(t),
            Err(e) => {
                (self.parts, self.wires) = (parts, wires);
                let _ = self.sync_wires();
                Err(e)
            }
        }
    }

    /// Session::checkZones: a wire's zones, or its part input's, in the C++ order.
    fn check_zones(zones: &[NoteZone]) -> Result<(), String> {
        if zones.len() > parts::ZONE_CAPACITY || zones.iter().any(|z| !z.valid()) {
            return Err("invalid or too many note zones".into());
        }
        Ok(())
    }

    /// Session::connectPorts: a user wire, its ID allocated only after the edit succeeds.
    pub fn connect_ports(&mut self, wire: Wire) -> Result<u32, String> {
        self.connect_wire(wire)
    }

    fn connect_wire(&mut self, mut wire: Wire) -> Result<u32, String> {
        wire.owner = WireOwner::User;
        wire.part = 0;
        wire.id = self.next_wire;
        if !wire.level.is_finite() || wire.level < 0.0 || !wire.pan.is_finite() || !(-1.0..=1.0).contains(&wire.pan) {
            return Err("invalid level or pan".into());
        }
        Self::check_zones(&wire.zones)?;
        if wire.kind == WireKind::Audio && !wire.zones.is_empty() {
            return Err("audio wires have no note zones".into());
        }
        match wire.kind {
            WireKind::Notes => {
                if !sends_notes(&self.graph, wire.from) {
                    return Err("the source has no note outputs".into());
                }
                if !takes_notes(&self.graph, wire.to) {
                    return Err("the destination has no note inputs".into());
                }
            }
            WireKind::Audio => {
                if pairs(&self.graph, &wire, 1.0).is_none() {
                    let known =
                        channels_of(&self.graph, wire.from, wire.from_port, false).is_some() && channels_of(&self.graph, wire.to, wire.to_port, true).is_some();
                    return Err(if known { "these ports' channels need an explicit channel choice" } else { "no such audio port" }.into());
                }
            }
        }
        self.edit_wires(|s| {
            s.wires.push(wire);
            Ok(())
        })?;
        self.next_wire += 1;
        Ok(self.next_wire - 1)
    }

    #[cfg(test)]
    pub(crate) fn add_stand_in(&mut self, plugin: oscairn_clap_host::StandInPlugin) -> Result<u32, String> {
        let host = Arc::new(graph::Host::direct(oscairn_clap_host::Instance::stand_in(plugin)));
        self.graph.add_host(host)
    }

    /// Session::disconnectWire: one user or part wire by its ID.
    pub fn disconnect_wire(&mut self, id: u32) -> Result<(), String> {
        if !self.wires.iter().any(|w| w.id == id) {
            return Err("unknown wire".into());
        }
        self.edit_wires(|s| {
            s.wires.retain(|w| w.id != id);
            Ok(())
        })
    }

    /// Atomically splice `node` into user wire `id`, replacing it with `from -> node` and `node -> to`.
    /// Uses `main_port()` for `node`'s input/output ports (handles non-zero CLAP port IDs such as JUCE plugins)
    /// and preserves mix/enable/mute/solo/zones/channels cleanly; rolls back completely on any error.
    pub fn splice_wire(&mut self, id: u32, node: u32) -> Result<(u32, u32), String> {
        let Some(orig) = self.wires.iter().find(|w| w.id == id).cloned() else {
            return Err("unknown wire".into());
        };
        if orig.owner != WireOwner::User {
            return Err("only user wires can be spliced".into());
        }
        if !self.graph.contains(node) {
            return Err("unknown node".into());
        }
        if node == orig.from || node == orig.to {
            return Err("cannot splice a node into its own wire".into());
        }
        let next_wire = self.next_wire.checked_add(2).ok_or("too many wires")?;
        let (first_id, second_id) = (self.next_wire, self.next_wire + 1);
        let (first, second) = match orig.kind {
            WireKind::Notes => {
                if !takes_notes(&self.graph, node) {
                    return Err("the destination has no note inputs".into());
                }
                if !sends_notes(&self.graph, node) {
                    return Err("the source has no note outputs".into());
                }
                let first = Wire {
                    id: first_id,
                    owner: WireOwner::User,
                    part: 0,
                    kind: WireKind::Notes,
                    from: orig.from,
                    to: node,
                    zones: orig.zones.clone(),
                    enabled: orig.enabled,
                    ..Wire::default()
                };
                let second = Wire {
                    id: second_id,
                    owner: WireOwner::User,
                    part: 0,
                    kind: WireKind::Notes,
                    from: node,
                    to: orig.to,
                    enabled: true,
                    ..Wire::default()
                };
                (first, second)
            }
            WireKind::Audio => {
                let main_in = main_port(&self.graph, node, true)?;
                let main_out = main_port(&self.graph, node, false)?;
                let first = Wire {
                    id: first_id,
                    owner: WireOwner::User,
                    part: 0,
                    kind: WireKind::Audio,
                    from: orig.from,
                    from_port: orig.from_port,
                    to: node,
                    to_port: main_in,
                    channels: orig.channels.clone(),
                    enabled: true,
                    ..Wire::default()
                };
                let second = Wire {
                    id: second_id,
                    owner: WireOwner::User,
                    part: 0,
                    kind: WireKind::Audio,
                    from: node,
                    from_port: main_out,
                    to: orig.to,
                    to_port: orig.to_port,
                    level: orig.level,
                    pan: orig.pan,
                    mute: orig.mute,
                    solo: orig.solo,
                    enabled: orig.enabled,
                    ..Wire::default()
                };
                if pairs(&self.graph, &first, 1.0).is_none() || pairs(&self.graph, &second, 1.0).is_none() {
                    return Err("these ports' channels do not fit".into());
                }
                (first, second)
            }
        };
        self.edit_wires(|s| {
            s.wires.retain(|w| w.id != id);
            s.wires.push(first);
            s.wires.push(second);
            Ok(())
        })?;
        self.next_wire = next_wire;
        Ok((first_id, second_id))
    }

    /// Update an audio user wire's channel mapping in place, preserving its ID, mix, pan, mute, solo and enabled.
    /// Rejects invalid or incompatible mappings without deleting or modifying the wire.
    pub fn set_wire_channels(&mut self, id: u32, channels: Vec<(u32, u32)>) -> Result<(), String> {
        if channels.len() > graph::MAX_AUDIO_CHANNELS as usize {
            return Err("too many channel pairs".into());
        }
        let Some(orig) = self.wires.iter().find(|w| w.id == id && w.kind == WireKind::Audio) else {
            return Err("unknown audio wire".into());
        };
        if orig.owner != WireOwner::User {
            return Err("only user wires can set channels".into());
        }
        let mut candidate = orig.clone();
        candidate.channels = channels;
        if pairs(&self.graph, &candidate, 1.0).is_none() {
            return Err("these ports' channels do not fit".into());
        }
        let next = candidate.channels;
        self.edit_wires(|s| {
            let w = s.wires.iter_mut().find(|w| w.id == id && w.kind == WireKind::Audio).ok_or("unknown audio wire")?;
            w.channels = next;
            Ok(())
        })
    }

    /// Session::setZones: a note wire's zones.
    pub fn set_zones(&mut self, id: u32, zones: Vec<NoteZone>) -> Result<(), String> {
        Self::check_zones(&zones)?;
        if !self.wires.iter().any(|w| w.id == id && w.kind == WireKind::Notes) {
            return Err("unknown note wire".into());
        }
        self.edit_wires(|s| {
            let w = s.wires.iter_mut().find(|w| w.id == id).ok_or("unknown note wire")?;
            w.zones = zones;
            Ok(())
        })
    }

    /// Session::setMix: a user wire's Mix, or the part/send a part wire carries.
    pub fn set_mix(&mut self, id: u32, level: f64, pan: f64, mute: bool, solo: bool) -> Result<(), String> {
        if !level.is_finite() || level < 0.0 || !pan.is_finite() || !(-1.0..=1.0).contains(&pan) {
            return Err("invalid level or pan".into());
        }
        let Some(w) = self.wires.iter().find(|w| w.id == id) else {
            return Err("unknown audio wire".into());
        };
        if w.kind != WireKind::Audio {
            return Err("unknown audio wire".into());
        }
        if w.split != 0 {
            return Err("this wire joins a split's lane: set the lane's Mix".into());
        }
        self.edit_wires(|s| {
            let at = s.wires.iter().position(|w| w.id == id).ok_or("unknown audio wire")?;
            let was = s.wires.get(at).ok_or("unknown audio wire")?.clone();
            {
                let w = s.wires.get_mut(at).ok_or("unknown audio wire")?;
                (w.level, w.pan, w.mute, w.solo) = (level, pan, mute, solo);
            }
            if was.owner == WireOwner::Part && (was.fader || was.send != 0) {
                let part = s.parts.iter_mut().find(|p| p.id == was.part).ok_or("unknown part")?;
                if was.send != 0 {
                    let part_level = part.level;
                    if let Some(send) = part.sends.iter_mut().find(|send| send.bus == was.send) {
                        send.level = if was.level > 0.0 { level * send.level / was.level } else if part_level > 0.0 { level / part_level } else { level };
                    }
                } else {
                    let part_level = part.level;
                    part.level = if was.level > 0.0 { level * part_level / was.level } else { level };
                    if mute != was.mute {
                        part.mute = mute;
                    }
                    part.pan = (pan - was.share).clamp(-1.0, 1.0);
                }
                s.build_parts()?;
            }
            Ok(())
        })
    }

    /// Session::connectNotes: a user note wire, once.
    pub fn connect_notes(&mut self, from: u32, to: u32) -> Result<(), String> {
        if self.wires.iter().any(|w| w.kind == WireKind::Notes && w.from == from && w.to == to) {
            return Ok(());
        }
        self.connect_wire(Wire { kind: WireKind::Notes, from, to, ..Wire::default() }).map(|_| ())
    }

    /// Session::connectAudio(from, to): a user audio wire from the source's main output to the destination's main input.
    pub fn connect_audio(&mut self, from: u32, to: u32) -> Result<(), String> {
        let exists = |n: u32, end: u32| n == end || self.graph.contains(n);
        if !sends_audio(&self.graph, from) {
            return Err(if exists(from, GRAPH_INPUT) { "the source has no audio outputs" } else { "no such source node" }.into());
        }
        if !takes_audio(&self.graph, to) {
            return Err(if exists(to, GRAPH_OUTPUT) { "the destination has no audio inputs" } else { "no such destination node" }.into());
        }
        let (from_port, to_port) = (main_port(&self.graph, from, false)?, main_port(&self.graph, to, true)?);
        self.connect_wire(Wire { from, to, from_port, to_port, ..Wire::default() }).map(|_| ())
    }

    /// Session::removePairs: the channel pairs of `c` taken out of every wire carrying them; a wire on the channel rules
    /// becomes explicit first, and one left with none goes.
    fn remove_pairs(&mut self, c: &Connection) {
        let gone = |p: &(u32, u32)| p.0.wrapping_sub(c.from.2) < c.channels && p.1.wrapping_sub(c.to.2) == p.0.wrapping_sub(c.from.2);
        for i in 0..self.wires.len() {
            let Some(w) = self.wires.get(i) else { break };
            if w.kind != WireKind::Audio || (w.from, w.from_port) != (c.from.0, c.from.1) || (w.to, w.to_port) != (c.to.0, c.to.1) {
                continue;
            }
            let explicit = if w.channels.is_empty() { pairs(&self.graph, w, 1.0).map(|l| l.iter().map(|p| (p.0, p.1)).collect()) } else { None };
            if let Some(w) = self.wires.get_mut(i) {
                if let Some(list) = explicit {
                    w.channels = list;
                }
                w.channels.retain(|p| !gone(p));
                if w.channels.is_empty() {
                    w.id = 0; // emptied
                }
            }
        }
        self.wires.retain(|w| w.kind != WireKind::Audio || w.id != 0);
    }

    /// Session::connectAudio(AudioConnection): a user wire on explicit channel pairs; reconnecting pairs replaces their gain.
    pub fn connect_route(&mut self, c: &Connection) -> Result<(), String> {
        if c.channels == 0 || c.channels > graph::MAX_AUDIO_CHANNELS || !c.gain.is_finite() {
            return Err("invalid audio connection".into());
        }
        let channels = (0..c.channels).map(|i| (c.from.2.wrapping_add(i), c.to.2.wrapping_add(i))).collect();
        let mut w = Wire { from: c.from.0, to: c.to.0, from_port: c.from.1, to_port: c.to.1, channels, level: c.gain, ..Wire::default() };
        if pairs(&self.graph, &w, 1.0).is_none() {
            return Err("no such audio port or channel range".into());
        }
        self.edit_wires(|s| {
            s.remove_pairs(c);
            w.id = s.next_wire;
            s.next_wire += 1;
            s.wires.push(w);
            Ok(())
        })
    }
    /// Session::disconnectAudio(AudioConnection).
    pub fn disconnect_route(&mut self, c: &Connection) -> Result<(), String> {
        self.edit_wires(|s| {
            s.remove_pairs(c);
            Ok(())
        })
    }
    /// Session::disconnectAudio(from, to) and disconnectNotes: every wire of the kind between the two.
    pub fn disconnect(&mut self, kind: WireKind, from: u32, to: u32) -> Result<(), String> {
        self.edit_wires(|s| {
            s.wires.retain(|w| !(w.kind == kind && w.from == from && w.to == to));
            Ok(())
        })
    }

    /// Session::remove: a node and its wires, and out of every part's chain; with `reconnect`, each user wire into it
    /// joined to each user wire of the same kind out.
    pub fn remove(&mut self, node: u32, reconnect: bool) -> Result<(), String> {
        if !self.graph.contains(node) {
            return Err("unknown node".into());
        }
        if self.split_node(node, false) {
            return Err("the node belongs to a split: remove the split instead".into());
        }
        self.edit_wires(|s| {
            if reconnect {
                let mut joined = Vec::new();
                let user = |w: &&Wire| w.owner == WireOwner::User;
                for i in s.wires.iter().filter(user).filter(|w| w.to == node) {
                    for o in s.wires.iter().filter(user).filter(|w| w.from == node && w.kind == i.kind) {
                        joined.push(Wire { id: 0, to: o.to, to_port: o.to_port, channels: Vec::new(), ..i.clone() });
                    }
                }
                for mut w in joined {
                    w.id = s.next_wire;
                    s.next_wire += 1;
                    s.wires.push(w);
                }
            }
            s.wires.retain(|w| w.from != node && w.to != node);
            s.drop_node(node);
            for p in &mut s.parts {
                p.chain.retain(|&n| n != node);
                for split in &mut p.splits {
                    for lane in &mut split.lanes {
                        lane.chain.retain(|&n| n != node);
                    }
                }
            }
            s.build_parts()?;
            s.forget_node_controls(node)?;
            s.scenes.forget_node(node);
            Ok(())
        })
    }

    /// Session::offMode: the mode a node is off with, its own or the default where it is placed (issue 477): Silent in
    /// no part (a user wire branch), in a split lane, or in a part other parts play into or send to (a bus); BypassTrails
    /// in a series chain.
    pub fn off_mode(&self, node: u32) -> OffMode {
        if let Some(&mode) = self.off_modes.get(&node) {
            return mode;
        }
        for part in &self.parts {
            let lane = part.splits.iter().any(|s| s.lanes.iter().any(|l| l.chain.contains(&node)));
            if lane || part.chain.contains(&node) {
                if lane {
                    return OffMode::Silent;
                }
                for other in &self.parts {
                    if other.id != part.id && (other.bus == part.id || other.sends.iter().any(|s| s.bus == part.id)) {
                        return OffMode::Silent;
                    }
                }
                return OffMode::BypassTrails;
            }
        }
        OffMode::Silent // in no part: a user wire branch
    }

    /// Session::setNodeOffMode: an edit, staged; scenes leave it alone.
    pub fn set_node_off_mode(&mut self, node: u32, mode: OffMode) -> Result<(), String> {
        if !self.graph.contains(node) {
            return Err("unknown node".into());
        }
        if self.off_modes.contains_key(&node) && self.off_mode(node) == mode {
            return Ok(());
        }
        let prior = self.off_modes.get(&node).copied();
        let restore = |s: &mut Self| match prior {
            Some(m) => {
                s.off_modes.insert(node, m);
            }
            None => {
                s.off_modes.remove(&node);
            }
        };
        let result = self.edit_wires(|s| {
            s.off_modes.insert(node, mode);
            if let Err(e) = s.build_parts() {
                restore(s);
                return Err(e);
            }
            Ok(())
        });
        if let Err(e) = result {
            restore(self);
            return Err(e);
        }
        self.ramp_gains = true; // as set_node_enabled
        Ok(())
    }

    /// Session::allNotesOff: every note released at the next block, every plugin taking notes reset, and the last
    /// Performance's plugins still ringing out ended. Atomic flags only: a controller's panic button plays it at once.
    pub fn all_notes_off(&self) {
        all_notes_off(&self.shared);
    }

    /// Whether a plugin is switched off, and whether it still rings out (graph.get's enabled and ringing).
    pub fn enabled(&self, node: u32) -> bool {
        !self.disabled.contains(&node)
    }
    pub fn ringing(&self, node: u32) -> bool {
        self.disabled.contains(&node) && !self.rung_out.contains(&node)
    }

    /// Session::enable: on, or off (counting the notes it holds, for ring-out).
    pub(super) fn enable(&mut self, node: u32, enabled: bool) {
        if enabled {
            self.disabled.remove(&node);
            self.rung_out.remove(&node);
            self.lanes_stopped.remove(&node);
        } else {
            self.disabled.insert(node);
            self.lanes_stopped.insert(node);
        }
        self.graph.set_retiring(node, !enabled);
    }

    /// Session::setNodeEnabled: a plugin switched on or off, staged; played, so what goes or comes fades over the
    /// engine's ramp, no click (issue 477).
    pub fn set_node_enabled(&mut self, node: u32, enabled: bool) -> Result<(), String> {
        if !self.graph.contains(node) {
            return Err("unknown node".into());
        }
        if enabled != self.disabled.contains(&node) {
            return Ok(());
        }
        self.enable(node, enabled);
        if let Err(e) = self.edit_wires(|s| s.build_parts()) {
            self.enable(node, !enabled);
            return Err(e);
        }
        self.ramp_gains = true;
        Ok(())
    }

    /// Session::setWireEnabled: a wire on or off, staged.
    pub fn set_wire_enabled(&mut self, id: u32, enabled: bool) -> Result<(), String> {
        self.edit_wires(|s| {
            let w = s.wires.iter_mut().find(|w| w.id == id).ok_or("unknown wire")?;
            w.enabled = enabled;
            Ok(())
        })
    }

    /// Session::syncWires: the wires compiled into the graph, with the parts' MIDI out and harmonies, staged.
    fn sync_wires(&mut self) -> Result<(), String> {
        self.compile_wires()?;
        self.graph.set_midi_taps(&self.midi_taps()).map_err(|r| r.0.to_owned())?;
        let harmonies = self.harmonies(&self.parts, self.key);
        self.graph.set_harmonies(&harmonies).map_err(|r| r.0.to_owned())?;
        self.staged = true;
        Ok(())
    }

    /// Session::tellActiveOutputs: each plugin with several outputs told which it plays (its main ports and any other a
    /// route leaves), once, then at each change.
    fn tell_active_outputs(&mut self) -> Result<(), String> {
        let routes = self.graph.audio_routes();
        let mut told = BTreeMap::new();
        let mut hosts = BTreeMap::new();
        for (id, node) in self.graph.nodes() {
            let shared = node.host.context();
            if shared.is_none() && self.performance.leaving.contains(&id) {
                continue;
            }
            let host = shared.as_ref().map_or_else(|| node.host.clone(), |c| c.engine.host.clone());
            let bus = shared.as_ref().map(|c| c.bus);
            let ports = host.ports(false, |ps| ps.to_vec());
            if ports.len() < 2 {
                continue;
            }
            let clap_bus = (host.context_bus_count() == 0).then_some(bus).flatten();
            let main = host.main_ports(false)?;
            let key = Arc::as_ptr(&host) as usize;
            hosts.insert(key, host);
            let mask = told.entry(key).or_insert(0u64);
            for (i, port) in ports.iter().take(64).enumerate() {
                let routed = bus.is_none() && routes.iter().any(|r| r.from.0 == id && r.from.1 == port.id);
                if main.contains(&port.id) || clap_bus == Some(i as u32) || routed {
                    *mask |= 1 << i;
                }
            }
        }
        for (&key, &mask) in &told {
            if self.active_outputs.get(&key) != Some(&mask) {
                if let Some(host) = hosts.get(&key) {
                    host.set_active_outputs(mask);
                }
            }
        }
        self.active_outputs = told;
        Ok(())
    }

    /// Session::commit: the staged graph compiled and handed to the audio thread; clients read the graph again.
    /// Only levels and mutes changed since the last commit: their live gains have them already.
    /// A control driven by a lane follows the tree as it is now (RFC 0011's flattening).
    pub fn commit(&mut self) -> Result<(), String> {
        self.compile_lane_faders()?;
        let controls = self.stage_controls();
        let live = std::mem::take(&mut self.live_edit) && !self.staged && !controls;
        let mute = std::mem::take(&mut self.live_mute);
        if !live {
            self.graph.commit(std::mem::take(&mut self.ramp_gains)).map_err(|r| r.0.to_owned())?;
        }
        self.staged = false;
        let stopped = std::mem::take(&mut self.lanes_stopped);
        self.settle_stopped_lanes(&stopped)?;
        self.sync_modulation(); // after the plan, so a new plugin has it from its first block
                                // Levels moved live reach clients as values, with no graph to read again; a mute changes what the views show.
        if !live || mute {
            self.revision += 1;
            self.publish(ChangeKind::Graph, 0, 0, 0.0, false);
        }
        self.record(); // the edits up to a commit are one step
        Ok(())
    }
    /// Whether there are edits since the last commit.
    pub fn staged(&self) -> bool {
        self.staged
    }
    /// The graph's revision, which each commit moves on.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Session::stopNoteEffects: a stop ends what note effects hold (a latched arpeggio), all notes off to each plugin
    /// whose notes feed another, and to no other part's.
    fn stop_note_effects(&self) {
        // shortcut: released, never cut (setStopNoteEffects): no host sets the cut.
        let effects: BTreeSet<u32> = self.wires.iter().filter(|w| w.kind == WireKind::Notes && w.from != GRAPH_INPUT).map(|w| w.from).collect();
        for host in effects.iter().filter_map(|&node| self.graph.node(node)).map(|n| &n.host) {
            for channel in 0..16 {
                host.send_event(&Event::midi(0xb0 | channel, 123, 0, 0));
            }
        }
    }

    /// Session::service, the control tick: plans let go freed, each plugin's main-thread work, what the plugins said of
    /// their parameters published, and the values waiting sent.
    /// A scene that fails to apply ends the tick there, as the C++ throws out of service(); the engine's loop says so
    /// once and goes on (AudioEngine::contained), and the next tick starts again.
    // Controllers, recorder, residents, fades, retiring sounds, meters, measurements and worker failures come with their sections.
    pub fn service(&mut self) -> Result<(), String> {
        // First: what the controls played reaches the model before anything reads it.
        self.take_controller_midi();
        self.service_controllers();
        if self.shared.stopped.swap(false, Acquire) {
            self.stop_note_effects();
        }
        self.service_record_button();
        self.graph.service();
        self.service_recording();
        self.service_tempo_lamp();
        self.tend_link();
        self.tend_performance(); // instances kept warm, the last Performance ringing out, its sounds beside
        self.tend_residents();
        self.guard_load();
        self.reap_package_work();
        self.reap_app_audio();
        if !self.staged {
            self.record(); // changes that need no commit (scenes, pads) are steps too
        }
        self.advance_scenes()?;
        let nodes: Vec<u32> = self.nodes.keys().copied().collect();
        for node in nodes {
            let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { continue };
            self.open_modes(node);
            // A plugin whose worker restarted and refused the state it was given back is left a silent failed part (it gives up
            // after a few restarts): said once, as the engine says it at an open (oscairn#331).
            let fail = host.failure();
            if fail.contains("refused the saved state it was given back on restart") && self.state_refusal_noticed.insert(node) {
                let (name, id) = (self.nodes.get(&node).cloned().unwrap_or_default(), host.descriptor(|d| d.id.to_string_lossy().into_owned()));
                let notice = format!("{name} ({id}) refused the saved state it was given back after its worker restarted, so it is silent and its state is kept as saved: {fail}");
                eprintln!("oscairn: {notice}");
                self.performance.notices.push(notice);
            }
            let drops = host.output_event_drops();
            let lost = self.output_drops.get(&node).copied().unwrap_or(0) != drops; // values whose events were dropped
            if lost {
                self.output_drops.insert(node, drops);
                self.publish(ChangeKind::Resync, node, 0, 0.0, true);
            }
            // New parameter info (a mode showing other controls): clients read the graph again.
            let revision = host.revision();
            if self.parameter_revisions.insert(node, revision).is_some_and(|seen| seen != revision) {
                self.revision += 1;
                self.publish(ChangeKind::Graph, 0, 0, 0.0, false);
            }
            // Bounded even if a plugin emits on and on.
            for _ in 0..MAX_EVENTS {
                let Some(event) = host.pop_output() else { break };
                let h = *event.header();
                if h.space_id != CLAP_CORE_EVENT_SPACE_ID {
                    continue;
                }
                if h.type_ == CLAP_EVENT_PARAM_VALUE {
                    let p: clap_event_param_value = event.get();
                    if p.note_id == -1 && p.port_index == -1 && p.channel == -1 && p.key == -1 && self.has_parameter(node, p.param_id) {
                        self.publish(ChangeKind::Value, node, p.param_id, p.value, true);
                        let before = self.observed.insert((node, p.param_id), p.value);
                        if self.glides.held.contains(&(node, p.param_id)) {
                            self.edited_in_window(node, p.param_id, before.unwrap_or(p.value), p.value)?;
                        }
                    }
                } else if h.type_ == CLAP_EVENT_PARAM_GESTURE_BEGIN || h.type_ == CLAP_EVENT_PARAM_GESTURE_END {
                    let p: clap_event_param_gesture = event.get();
                    let kind = if h.type_ == CLAP_EVENT_PARAM_GESTURE_BEGIN { ChangeKind::GestureBegin } else { ChangeKind::GestureEnd };
                    if kind == ChangeKind::GestureBegin {
                        self.performance.edited.insert(node); // edited in its own editor: not the state it opened with
                        self.glides.held.insert((node, p.param_id));
                    } else {
                        self.glides.held.remove(&(node, p.param_id));
                    }
                    self.publish(kind, node, p.param_id, 0.0, true);
                }
            }
            // Values that changed with no event and not by a set of this Session's, compared when the host says they
            // may have, at a node's first tick and after lost events.
            let values = host.value_rescans();
            let known = self.value_revisions.insert(node, values);
            if known.is_some() && !lost && values != UNREPORTED_VALUES && known == Some(values) {
                continue;
            }
            let current: Vec<(u32, f64)> = host.parameters(|ps| ps.iter().map(|p| (p.id, host.parameter_value(p.id))).collect());
            self.values_compared += current.len() as u64;
            for (param, value) in current {
                if self.gliding_to(node, param).is_some() {
                    continue; // on its way
                }
                if self.observed.insert((node, param), value) != Some(value) {
                    self.publish(ChangeKind::Value, node, param, value, true);
                }
            }
        }
        self.send_parameters();
        self.watch_modes(); // RFC 0052: a picker's filter value sent at an earlier tick, once a block has played it
        self.meter();
        self.measure();
        self.poll_pressure();
        self.order_memory();
        self.advance_preinstall() // RFC 0031: the packages that come with the release, one job at a time
    }

    /// The parameter values and gestures waiting, to their plugins: what each takes now (Session::sendParameters).
    fn send_parameters(&mut self) {
        self.tend_glides();
        let addresses: Vec<(u32, u32)> = self.pending.keys().copied().collect();
        for (node, param) in addresses {
            let writable = self.find_parameter(node, param).is_ok_and(|p| p.flags & CLAP_PARAM_IS_READONLY == 0);
            if !writable {
                if let Some(commands) = self.pending.remove(&(node, param)) {
                    self.command_count -= commands.len();
                }
                self.publish(ChangeKind::Resync, node, param, 0.0, false);
                continue;
            }
            let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { continue };
            let mut sent_value = false;
            while let Some(&(kind, value)) = self.pending.get(&(node, param)).and_then(VecDeque::front) {
                if kind == ChangeKind::Value {
                    if sent_value {
                        break;
                    }
                    if !host.set_parameter(param, value) {
                        // A shared node's bus is its place in the engine, not a value to set (Session::keepsBus).
                        if !host.context().is_some_and(|c| c.keeps_bus(param)) {
                            break;
                        }
                        self.publish(ChangeKind::Resync, node, param, 0.0, false);
                        if let Some(commands) = self.pending.get_mut(&(node, param)) {
                            commands.pop_front();
                        }
                        self.command_count -= 1;
                        continue;
                    }
                    sent_value = true;
                    // The value the plugin took (clamped, stepped) where it differs from the one asked.
                    let taken = host.parameter_value(param);
                    if taken != value {
                        self.publish(ChangeKind::Value, node, param, taken, true);
                    }
                    self.observed.insert((node, param), taken);
                } else if !host.parameter_gesture(param, kind == ChangeKind::GestureBegin) {
                    break;
                }
                if let Some(commands) = self.pending.get_mut(&(node, param)) {
                    commands.pop_front();
                }
                self.command_count -= 1;
            }
            if self.pending.get(&(node, param)).is_some_and(VecDeque::is_empty) {
                self.pending.remove(&(node, param));
            }
        }
        self.resend_controllers();
    }

    /// Session::publish: a change in the sequence, the oldest let go past the history's room.
    fn publish(&mut self, kind: ChangeKind, node: u32, param: u32, value: f64, plugin: bool) {
        if self.history.len() == HISTORY_CAPACITY {
            self.history.pop_front();
        }
        self.sequence += 1;
        self.history.push_back(Change { sequence: self.sequence, kind, node, param, value, plugin });
    }

    /// The parameter values service() compared so far (Session::parametersCompared).
    pub fn parameters_compared(&self) -> u64 {
        self.values_compared
    }
    /// The latest change's sequence number.
    pub fn change_sequence(&self) -> u64 {
        self.sequence
    }
    /// Session::changesAfter: the changes after `sequence`, and whether some were let go (or the cursor is ahead).
    pub fn changes_after(&self, sequence: u64) -> Changes {
        let lost = sequence > self.sequence || self.history.front().is_some_and(|c| sequence < c.sequence - 1);
        Changes { latest: self.sequence, lost, events: self.history.iter().filter(|c| c.sequence > sequence).copied().collect() }
    }

    /// Session::hasParameter.
    pub fn has_parameter(&self, node: u32, param: u32) -> bool {
        self.graph.node(node).is_some_and(|n| n.host.parameters(|ps| ps.iter().any(|p| p.id == param)))
    }
    /// Session::findParameter: the parameter's description.
    pub fn find_parameter(&self, node: u32, param: u32) -> Result<ParamInfo, String> {
        let n = self.graph.node(node).ok_or_else(|| format!("no node {node}"))?;
        n.host.parameters(|ps| ps.iter().find(|p| p.id == param).cloned()).ok_or_else(|| format!("no parameter {param} on node {node}"))
    }
    /// Session::parameters: a node's parameters, in its plugin's order.
    pub fn parameters(&self, node: u32) -> Result<Vec<ParamInfo>, String> {
        let n = self.graph.node(node).ok_or_else(|| format!("no node {node}"))?;
        Ok(n.host.parameters(<[Parameter]>::to_vec))
    }
    /// Session::parameter: the value last asked for, or the plugin's.
    pub fn parameter(&self, node: u32, param: u32) -> Result<f64, String> {
        self.find_parameter(node, param)?;
        if let Some(value) = self.pending.get(&(node, param)).and_then(|c| c.iter().rev().find(|c| c.0 == ChangeKind::Value)) {
            return Ok(value.1);
        }
        if let Some(to) = self.gliding_to(node, param) {
            return Ok(to);
        }
        Ok(self.graph.node(node).map_or(0.0, |n| n.host.parameter_value(param)))
    }
    /// Session::parameterText: a value as the plugin writes it.
    pub fn parameter_text(&self, node: u32, param: u32, value: f64) -> Result<String, String> {
        self.find_parameter(node, param)?;
        if !value.is_finite() {
            return Err("parameter value must be finite".into());
        }
        Ok(self.graph.node(node).map(|n| String::from_utf8_lossy(&n.host.parameter_text(param, value)).into_owned()).unwrap_or_default())
    }
    /// Session::widgetFeed: a feed of oscairn.widget-data, its numbers left out when `known` is their revision. None: no such
    /// feed, or its worker did not answer in time.
    pub fn widget_feed(&self, node: u32, name: &str, known: Option<u32>) -> Option<oscairn_clap_host::FeedValues> {
        self.graph.node(node)?.host.widget_feed(name, known)
    }
    /// oscairn.ui-channel (RFC 0048): a plugin's channels with their counters.
    pub fn ui_channels(&self, node: u32) -> Vec<oscairn_clap_host::ui_channel::ChannelStatus> {
        self.graph.node(node).map(|n| n.host.ui_channels()).unwrap_or_default()
    }
    /// What a UI is given from a channel to it now. None: no such channel, or its worker did not answer in time.
    pub fn ui_read(&self, node: u32, name: &str) -> Option<oscairn_clap_host::ui_channel::Messages> {
        self.graph.node(node)?.host.ui_read(name)
    }
    /// A UI's message to a plugin on a channel to it, checked and within its rate.
    pub fn ui_send(&self, node: u32, name: &str, data: &[u8]) -> Result<(), String> {
        self.graph.node(node).ok_or("Unknown node")?.host.ui_send(name, data)
    }
    /// Session::sounds: a node's sound context capacity, mode and current contexts.
    #[allow(clippy::unnecessary_cast)]
    pub fn sounds(&self, node: u32) -> Result<Sounds, String> {
        let n = self.graph.node(node).ok_or_else(|| format!("no node {node}"))?;
        let contexts = n
            .host
            .sound_contexts()
            .into_iter()
            .map(|c| {
                let len = c.name.iter().position(|&b| b == 0).unwrap_or(c.name.len());
                let bytes: Vec<u8> = c.name.iter().take(len).map(|&b| b as u8).collect();
                SoundContext {
                    id: c.id,
                    name: String::from_utf8_lossy(&bytes).into_owned(),
                    selected_channels: c.selected_channels,
                    active_voices: c.active_voices,
                    idle: c.idle,
                }
            })
            .collect();
        Ok(Sounds { capacity: n.host.sound_context_capacity(), mode: n.host.sound_context_mode().to_owned(), contexts })
    }
    /// Session::prepareSound: prepare a sound on a node (marks the node edited).
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_sound(
        &mut self,
        node: u32,
        name: &str,
        parameters: &[(u32, f64)],
        state: &str,
        preset: &str,
        sfz: &str,
        library: &str,
        directory: &str,
    ) -> Result<u32, oscairn_clap_host::Failure> {
        let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else {
            return Err(oscairn_clap_host::Failure::invalid(format!("no node {node}")));
        };
        self.performance.edited.insert(node);
        let patch: Vec<oscairn_engine_core::pool::SoundParameter> =
            parameters.iter().map(|&(id, value)| oscairn_engine_core::pool::SoundParameter { id, value }).collect();
        host.prepare_sound(name, &patch, state, preset, sfz, library, directory)
    }
    /// Session::selectSound: select a prepared sound on a channel (-1 for all).
    pub fn select_sound(&mut self, node: u32, id: u32, channel: i16) -> Result<bool, oscairn_clap_host::Failure> {
        let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else {
            return Err(oscairn_clap_host::Failure::invalid(format!("no node {node}")));
        };
        self.performance.edited.insert(node);
        host.select_sound(id, channel)
    }
    /// Session::discardSound: discard an idle prepared sound.
    pub fn discard_sound(&mut self, node: u32, id: u32, cut_tail: bool) -> Result<bool, oscairn_clap_host::Failure> {
        let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else {
            return Err(oscairn_clap_host::Failure::invalid(format!("no node {node}")));
        };
        self.performance.edited.insert(node);
        host.discard_sound(id, cut_tail)
    }
    /// Session::applyParameter: clamped to its range and stepped, then queued; not an edit. False: the queue is full.
    /// Also the value applied.
    pub fn apply_parameter(&mut self, node: u32, param: u32, value: f64) -> Result<(bool, f64), String> {
        self.apply_value(node, param, value, true)
    }
    /// applyParameter with `bounded`: false takes a value past the pending commands' limit.
    fn apply_value(&mut self, node: u32, param: u32, value: f64, bounded: bool) -> Result<(bool, f64), String> {
        let p = self.find_parameter(node, param)?;
        if !value.is_finite() || p.flags & CLAP_PARAM_IS_READONLY != 0 {
            return Err("parameter value must be finite and parameter writable".into());
        }
        let mut value = value.clamp(p.minimum, p.maximum);
        if p.flags & CLAP_PARAM_IS_STEPPED != 0 {
            value = value.trunc();
        }
        if self.glides_on(node, param, value) {
            return Ok((true, value));
        }
        Ok((self.queue(node, param, ChangeKind::Value, value, bounded), value))
    }
    /// Session::parameterGesture: a gesture's start or end, queued with the values.
    pub fn parameter_gesture(&mut self, node: u32, param: u32, begin: bool) -> Result<bool, String> {
        if self.find_parameter(node, param)?.flags & CLAP_PARAM_IS_READONLY != 0 {
            return Err("parameter is read-only".into());
        }
        Ok(self.queue(node, param, if begin { ChangeKind::GestureBegin } else { ChangeKind::GestureEnd }, 0.0, true))
    }
    /// The end of a gesture whose client is gone: queued past the pending commands' limit, as no one asks again.
    pub fn close_gesture(&mut self, node: u32, param: u32) {
        if self.find_parameter(node, param).is_ok() {
            self.queue(node, param, ChangeKind::GestureEnd, 0.0, false);
        }
    }
    /// Session::queue: a value replaces the one waiting last for its address; anything else waits after it.
    fn queue(&mut self, node: u32, param: u32, kind: ChangeKind, value: f64, bounded: bool) -> bool {
        let commands = self.pending.entry((node, param)).or_default();
        match commands.back_mut() {
            Some(last) if kind == ChangeKind::Value && last.0 == kind => last.1 = value,
            _ => {
                if bounded && self.command_count >= COMMAND_CAPACITY {
                    if commands.is_empty() {
                        self.pending.remove(&(node, param));
                    }
                    return false;
                }
                commands.push_back((kind, value));
                self.command_count += 1;
            }
        }
        self.publish(kind, node, param, value, false);
        true
    }

    /// graph.get's parameterRevision for each node (Session::graphState): new whenever its plugin's description is.
    pub fn parameter_revisions(&mut self) -> BTreeMap<u32, u64> {
        let mut revisions = BTreeMap::new();
        let leaving = &self.performance.leaving;
        let nodes: Vec<_> = self.graph.nodes().filter(|(id, _)| !leaving.contains(id)).map(|(id, n)| (id, Arc::downgrade(&n.host), n.host.revision())).collect();
        for (id, host, seen) in nodes {
            let revision = match self.info_revisions.get(&id) {
                Some((of, known, revision)) if of.ptr_eq(&host) && *known == seen => *revision,
                _ => {
                    let revision = self.next_info_revision();
                    self.info_revisions.insert(id, (host, seen, revision));
                    revision
                }
            };
            revisions.insert(id, revision);
        }
        self.info_revisions.retain(|id, _| revisions.contains_key(id));
        revisions
    }
    /// Session::nextInfoRevision: from the clock, past any this data folder gave out before, reserved in blocks there.
    fn next_info_revision(&mut self) -> u64 {
        if self.info_revision >= self.info_reserved {
            let file = crate::files::data_home().map(|home| home.join("parameter-revision"));
            let saved = file.as_ref().ok().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| t.split_whitespace().next()?.parse().ok()).unwrap_or(0);
            let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64);
            self.info_revision = self.info_revision.max(saved).max(clock);
            self.info_reserved = self.info_revision + (1 << 24);
            let written = file.and_then(|f| crate::files::write_atomically(&f, &format!("{}\n", self.info_reserved)));
            if let Err(e) = written {
                eprintln!("oscairn: parameter revisions counted from the clock alone: {e}");
            }
        }
        self.info_revision += 1;
        self.info_revision
    }

    /// Session::setTempo: at once, no ramp waiting for it.
    pub fn set_tempo(&mut self, bpm: f64) -> Result<(), String> {
        if !bpm.is_finite() || !(1.0..=1000.0).contains(&bpm) {
            return Err("tempo must be between 1 and 1000 BPM".into());
        }
        self.publish_ramp(0.0, 0.0, TempoCurve::Linear);
        self.shared.tempo.store(bpm, SeqCst);
        Ok(())
    }
    /// The panel's TEMPO lamp (#471): lit for the first quarter of each beat while the transport plays; set off once on
    /// startup, as the record lamp is, and sent only when it changes.
    fn service_tempo_lamp(&mut self) {
        let t = &self.shared;
        let lit = t.status_playing.load(SeqCst) && t.status_beat.load(SeqCst).rem_euclid(1.0) < 0.25;
        if self.tempo_lamp.replace(lit) != Some(lit) {
            if let Err(e) = self.set_lamps(&[Lamp { control: "tempo".into(), on: lit, ..Lamp::default() }]) {
                eprintln!("oscairn: the tempo lamp: {e}");
            }
        }
    }
    /// Session::rampTempo: a glide over `length` seconds, or beats when negative.
    pub fn ramp_tempo(&mut self, bpm: f64, length: f64, curve: TempoCurve) -> Result<(), String> {
        if !bpm.is_finite() || !(1.0..=1000.0).contains(&bpm) {
            return Err("tempo must be between 1 and 1000 BPM".into());
        }
        if !length.is_finite() || length == 0.0 {
            return Err("a tempo ramp needs a length of seconds or beats".into());
        }
        self.publish_ramp(bpm, length, curve); // whole before the tempo it is for
        self.shared.tempo.store(bpm, SeqCst);
        Ok(())
    }
    /// A seqlock with one writer: odd while the fields change.
    fn publish_ramp(&self, target: f64, length: f64, curve: TempoCurve) {
        let s = &self.shared;
        let seq = s.ramp_seq.load(Relaxed);
        s.ramp_seq.store(seq.wrapping_add(1), Relaxed);
        fence(Release);
        s.ramp_target.store(target, Relaxed);
        s.ramp_length.store(length, Relaxed);
        s.ramp_curve.store(curve_number(curve), Relaxed);
        s.ramp_seq.store(seq.wrapping_add(2), Release);
    }
    /// A stop also ends what note effects hold (stop_note_effects), whether or not the transport was playing.
    pub fn set_playing(&mut self, playing: bool) {
        set_playing(&self.shared, playing);
        self.tell_link(playing);
    }
    /// A package install job holds the audio paused (#986).
    pub fn install_audio_paused(&self) -> bool {
        self.shared.install_pauses.load(SeqCst) > 0
    }
    pub fn set_clock_source(&mut self, source: ClockSource) {
        self.shared.clock_source.store(u8::from(source == ClockSource::MidiClock), SeqCst);
    }
    pub fn clock_source(&self) -> ClockSource {
        if self.shared.clock_source.load(SeqCst) == 1 {
            ClockSource::MidiClock
        } else {
            ClockSource::Internal
        }
    }
    /// Session::setClockOutputs (`transport.set` `clockOutputs`).
    pub fn set_clock_outputs(&mut self, devices: Vec<DeviceRule>) -> Result<(), String> {
        if devices.len() > 16 || devices.iter().any(|r| !r.valid()) {
            return Err("invalid or too many device rules".into());
        }
        let mask = if devices.is_empty() { 0 } else { parts::resolve_devices(&devices, &self.midi_outputs) & !1 };
        self.clock_outputs = devices;
        self.shared.clock_ports.store(mask, Release);
        Ok(())
    }
    pub fn clock_outputs(&self) -> &[DeviceRule] {
        &self.clock_outputs
    }
    pub fn pad_map(&self) -> &PadMap {
        &self.pads
    }
    /// Session::setPadMap: held pads keep the notes they started.
    pub fn set_pad_map(&mut self, map: PadMap) -> Result<(), String> {
        if !map.valid() {
            return Err("invalid pad map".into());
        }
        self.pads = map;
        Ok(())
    }
    /// Session::pad (`pads.play`).
    pub fn pad(&mut self, index: u32, on: bool, velocity: f64, channel: i32) -> Result<bool, String> {
        if index >= PADS as u32 || !(0..=15).contains(&channel) || !velocity.is_finite() || !(0.0..=1.0).contains(&velocity) {
            return Err("invalid pad, channel or velocity".into());
        }
        let idx = index as usize;
        let prev = self.held_pads.get(idx).copied().unwrap_or_default();
        let mut ok = true;
        if prev.key >= 0 {
            ok = self.note(false, i32::from(prev.key), 0.0, i32::from(prev.channel))?;
            if let Some(slot) = self.held_pads.get_mut(idx) {
                slot.key = -1;
            }
        }
        if !on {
            return Ok(ok);
        }
        let Some(&a) = self.pads.banks.get(usize::from(self.pads.bank)).and_then(|b| b.get(idx)) else {
            return Err("invalid pad, channel or velocity".into());
        };
        let held = HeldPad { key: i16::from(a.note), channel: if a.channel >= 0 { a.channel } else { channel as i8 }, pressure: a.pressure };
        if let Some(slot) = self.held_pads.get_mut(idx) {
            *slot = held;
        }
        let vel = if a.velocity > 0.0 { a.velocity } else { velocity };
        Ok(self.note(true, i32::from(a.note), vel, i32::from(held.channel))? && ok)
    }
    /// Session::padPressure (`pads.pressure`).
    pub fn pad_pressure(&mut self, index: u32, pressure: f64) -> Result<bool, String> {
        if index >= PADS as u32 || !pressure.is_finite() || !(0.0..=1.0).contains(&pressure) {
            return Err("invalid pad or pressure".into());
        }
        let held = self.held_pads.get(index as usize).copied().unwrap_or_default();
        if held.key < 0 || held.pressure == 0 {
            return Ok(true);
        }
        let value = (pressure * 127.0).round() as u8;
        let event = if held.pressure == 1 {
            Event::midi(0xa0 | held.channel as u8, held.key as u8, value, 0)
        } else {
            Event::midi(0xd0 | held.channel as u8, value, 0, 0)
        };
        Ok(self.enqueue(&event, BUILT_IN_SOURCE))
    }
    /// Session::ignoreMidiInputs (`midi.ignore`).
    pub fn ignore_midi_inputs(&mut self, names: Vec<String>) {
        self.ignored_inputs = names;
        self.apply_ignored();
    }
    pub(super) fn apply_ignored(&self) {
        let mut mask = 0u64;
        for input in &self.midi_inputs {
            if input.source < 64 && (self.ignored_inputs.iter().any(|n| n == &input.name) || self.host_ignored.iter().any(|n| n == &input.name)) {
                mask |= 1u64 << input.source;
            }
        }
        self.shared.ignored_sources.store(mask, Release);
    }
    /// Bitmask of ignored MIDI input source indices.
    pub fn ignored_sources(&self) -> u64 {
        self.shared.ignored_sources.load(Acquire)
    }
    /// Session::transportState: as the audio thread last saw it.
    pub fn transport_state(&self) -> TransportState {
        let s = &self.shared;
        TransportState {
            playing: s.status_playing.load(SeqCst),
            tempo: s.status_tempo.load(SeqCst),
            beat: s.status_beat.load(SeqCst),
            clock_outputs: self.clock_outputs.clone(),
        }
    }

    /// Session::controller: a MIDI control change from the built-in source, queued for the audio thread.
    pub fn controller(&mut self, controller: i32, value: i32, channel: i32) -> Result<bool, String> {
        self.controller_from(controller, value, channel, "")
    }
    /// Session::controller with an optional named MIDI input (`notes.controller`).
    pub fn controller_from(&mut self, controller: i32, value: i32, channel: i32, input: &str) -> Result<bool, String> {
        if !(0..=119).contains(&controller) || !(0..=127).contains(&value) || !(0..=15).contains(&channel) {
            return Err("invalid controller, value or channel".into());
        }
        let source = if input.is_empty() {
            BUILT_IN_SOURCE
        } else {
            self.midi_inputs.iter().find(|e| e.name == input).map(|e| e.source).ok_or_else(|| format!("no MIDI input named {input}"))?
        };
        Ok(self.enqueue(&Event::midi(0xb0 | channel as u8, controller as u8, value as u8, 0), source))
    }

    /// Session::pitchBend: a 14-bit pitch bend from the built-in source.
    pub fn pitch_bend(&mut self, value: i32, channel: i32) -> Result<bool, String> {
        if !(0..=16383).contains(&value) || !(0..=15).contains(&channel) {
            return Err("invalid pitch bend or channel".into());
        }
        Ok(self.enqueue(&Event::midi(0xe0 | channel as u8, (value & 0x7f) as u8, (value >> 7) as u8, 0), BUILT_IN_SOURCE))
    }
    /// Session::channelPressure: channel pressure from the built-in source.
    pub fn channel_pressure(&mut self, value: i32, channel: i32) -> Result<bool, String> {
        if !(0..=127).contains(&value) || !(0..=15).contains(&channel) {
            return Err("invalid pressure or channel".into());
        }
        Ok(self.enqueue(&Event::midi(0xd0 | channel as u8, value as u8, 0, 0), BUILT_IN_SOURCE))
    }

    /// RFC 0016's node roles (parts.h's nodeRoles): one or none per node; the converter sets it, the musician may
    /// change it.
    pub const NODE_ROLES: [&'static str; 8] = ["insertion-a", "insertion-b", "part-eq", "reverb", "variation", "master-effect", "master-eq", "arpeggiator"];
    /// A node's role, if it has one.
    pub fn node_role(&self, node: u32) -> Option<&str> {
        self.roles.get(&node).map(String::as_str)
    }
    /// Session::setNodeRole: empty clears it.
    pub fn set_node_role(&mut self, node: u32, role: &str) -> Result<(), String> {
        if !self.nodes.contains_key(&node) {
            return Err("unknown node".to_owned());
        }
        if !role.is_empty() && !Self::NODE_ROLES.contains(&role) {
            return Err("a node's role is insertion-a, insertion-b, part-eq, reverb, variation, master-effect, master-eq or arpeggiator".to_owned());
        }
        if role.is_empty() {
            self.roles.remove(&node);
        } else {
            self.roles.insert(node, role.to_owned());
        }
        Ok(())
    }

    /// Session::polyAftertouch: the Performance's input.aftertouch, poly (true) or channel.
    pub fn poly_aftertouch(&self) -> bool {
        self.shared.poly_aftertouch.load(Relaxed)
    }
    pub fn set_poly_aftertouch(&mut self, poly: bool) {
        self.shared.poly_aftertouch.store(poly, Relaxed);
    }
    /// Session::controls: the Performance's input.controls, whether assignable controls reach the parts.
    pub fn input_controls(&self) -> bool {
        self.shared.input_controls.load(Relaxed)
    }
    pub fn set_input_controls(&mut self, on: bool) {
        self.shared.input_controls.store(on, Relaxed);
    }

    /// Session::note: a note from the built-in keys into the queue. False: the queue was full, and an emergency release
    /// is on its way.
    // shortcut: no named MIDI inputs yet (input); they come with controller input (PR 9).
    pub fn note(&mut self, on: bool, key: i32, velocity: f64, channel: i32) -> Result<bool, String> {
        self.note_from(on, key, velocity, channel, "")
    }
    /// Session::note with an optional named MIDI input (session.cpp).
    pub fn note_from(&mut self, on: bool, key: i32, velocity: f64, channel: i32, input: &str) -> Result<bool, String> {
        self.note_from_targeted(on, key, velocity, channel, input, 0)
    }
    /// As `note_from`, for one part only (`notes.send`'s `part`, #985; 0: every part and wire that hears the input): one
    /// event, which only that part's connections, harmony and MIDI out from the input hear.
    pub fn note_to_part(&mut self, on: bool, key: i32, velocity: f64, channel: i32, input: &str, part: u32) -> Result<bool, String> {
        if part != 0 && !self.wires.iter().any(|w| w.owner == WireOwner::Part && w.part == part && w.from == GRAPH_INPUT && w.kind == WireKind::Notes) {
            return Err("that part takes no notes from the input".into());
        }
        self.note_from_targeted(on, key, velocity, channel, input, part)
    }
    /// As `note_from`, the note for one part's connections from the input only (0: all of them).
    fn note_from_targeted(&mut self, on: bool, key: i32, velocity: f64, channel: i32, input: &str, target: u32) -> Result<bool, String> {
        if !(0..=127).contains(&key) || !(0..=15).contains(&channel) || !velocity.is_finite() || !(0.0..=1.0).contains(&velocity) {
            return Err("invalid note key, channel or velocity".into());
        }
        let on = on && velocity > 0.0;
        let source = if input.is_empty() {
            BUILT_IN_SOURCE
        } else if let Some(ep) = self.midi_inputs.iter().find(|e| e.name == input) {
            ep.source
        } else if on {
            return Err(format!("no MIDI input named {input}"));
        } else {
            UNTAGGED_SOURCE // gone since its note on: the release reaches every zone
        };
        Ok(self.enqueue_targeted(&Event::note(on, key as i16, velocity, 0, channel as i16, 0), source, target))
    }
    /// MIDI inputs that went away (a controller unplugged mid-song) let go of the keys and pedals they held: their own
    /// releases will never come. A queue too full for them panics the input, which releases as well.
    pub(super) fn release_sources(&mut self, gone: &[u8]) {
        let held = self.held_notes();
        for &source in gone {
            for &key in held.iter().filter(|(s, _)| *s == source).flat_map(|(_, keys)| keys) {
                self.enqueue(&Event::note(false, i16::from(key), 0.0, 0, -1, 0), source);
            }
            let down = self.shared.held_pedals.get(source as usize).map_or(0, |word| word.load(Relaxed));
            for bit in (0..48u8).filter(|bit| down >> bit & 1 != 0) {
                if let Some(&pedal) = PEDALS.get(usize::from(bit / 16)) {
                    self.enqueue(&Event::midi(0xb0 | (bit % 16), pedal, 0, 0), source);
                }
            }
        }
    }
    /// An app's named virtual MIDI source (`apps.registerSource`, #985): a source number of its own, counted down from 63
    /// so the host's inputs, numbered up from 1, keep theirs. Listed with the MIDI inputs, so parts' rules can choose it.
    pub fn register_app_source(&mut self, name: &str) -> Result<u8, String> {
        parts::check_name("an app's MIDI source", name)?;
        if name.is_empty() {
            return Err("an app's MIDI source needs a name".into());
        }
        if name.chars().any(char::is_control) {
            return Err("an app's MIDI source's name has no control characters".into());
        }
        if self.midi_inputs.iter().any(|e| e.name == name) {
            return Err(format!("a MIDI input named {name} is already there"));
        }
        let used = self.midi_inputs.iter().filter(|e| usize::from(e.source) < MAX_SOURCES).fold(0u64, |m, e| m | 1 << e.source);
        let id = (1..MAX_SOURCES as u8).rev().find(|&i| used >> i & 1 == 0).ok_or("no MIDI source number is free")?;
        let mut inputs = self.midi_inputs.clone();
        inputs.push(parts::MidiEndpoint { kind: parts::EndpointKind::App, source: id, name: name.into(), port: 0 });
        self.replace_midi_inputs(inputs);
        Ok(id)
    }
    /// Whether a MIDI input of that name is an app's own source (#985).
    pub fn is_app_source(&self, name: &str) -> bool {
        self.midi_inputs.iter().any(|e| e.kind == parts::EndpointKind::App && e.name == name)
    }
    /// An app's sources gone (it disconnected or crashed): the keys and pedals they held let go, as an input unplugged.
    pub fn unregister_app_sources(&mut self, names: &[String]) {
        let inputs = self.midi_inputs.iter().filter(|e| !(e.kind == parts::EndpointKind::App && names.contains(&e.name))).cloned().collect();
        self.replace_midi_inputs(inputs);
    }

    /// Retry any un-enqueued slot clears, then reclaim retired app audio shared-memory rings
    /// once the audio thread has acknowledged the slot update (never dropping the last Arc on RT).
    fn reap_app_audio(&mut self) {
        use crate::app_audio::SlotCommand;
        while let Some((slot, _)) = self.app_audio_pending_clears.first() {
            let slot = *slot;
            let next_gen = self.app_audio_gen.wrapping_add(1);
            if self.shared.app_audio.commands.push(SlotCommand { slot, ring: None, generation: next_gen }).is_ok() {
                self.app_audio_gen = next_gen;
                let (_, ring) = self.app_audio_pending_clears.remove(0);
                self.app_audio_retired.push((next_gen, ring));
            } else {
                break;
            }
        }
        let ack = self.shared.app_audio.ack.load(Acquire);
        self.app_audio_retired.retain(|(g, _)| *g > ack);
    }

    /// Register a named virtual App audio input port backed by a shared-memory lock-free ring buffer (#985 Slice 2).
    pub fn register_app_audio(&mut self, name: &str, channels: u32, capacity_frames: u32) -> Result<crate::app_audio::AppAudioInfo, String> {
        use crate::app_audio::{next_shm_seq, AppAudioInfo, AppAudioRing, SlotCommand, APP_AUDIO_PORT_BASE, MAX_APP_AUDIO_SLOTS};
        parts::check_name("an app's audio input", name)?;
        if name.is_empty() {
            return Err("an app's audio input needs a name".into());
        }
        if name.chars().any(char::is_control) {
            return Err("an app's audio input's name has no control characters".into());
        }
        if self.input_names.iter().any(|n| n == name) {
            return Err(format!("an audio input named {name} is already there"));
        }
        self.reap_app_audio();
        // Refuse to reuse any slot that is still active or still awaiting an un-enqueued clear command.
        let slot = (0..MAX_APP_AUDIO_SLOTS)
            .find(|&s| !self.app_audio_ports.iter().any(|e| e.slot == s) && !self.app_audio_pending_clears.iter().any(|(ps, _)| *ps == s))
            .ok_or("no app audio port slot is free")?;
        let port = APP_AUDIO_PORT_BASE + slot as u32;
        if self.graph.input_channels().saturating_add(channels) > oscairn_engine_core::graph::MAX_AUDIO_CHANNELS {
            return Err("audio input channel limit reached".into());
        }
        let dir = crate::files::data_home().unwrap_or_else(|_| std::env::temp_dir()).join("runtime");
        let _ = std::fs::create_dir_all(&dir);
        let seq = next_shm_seq();
        let shm_path = dir.join(format!("app-audio-{}-{seq}-{slot}.shm", std::process::id()));
        let sample_rate = self.rate.round().clamp(1.0, u32::MAX as f64) as u32;
        let ring = Arc::new(AppAudioRing::create(shm_path.clone(), channels, capacity_frames, sample_rate)?);
        self.graph.add_input_port(oscairn_engine_core::graph::Port { id: port, channels }).map_err(|r| r.0.to_owned())?;
        self.input_names.push(name.to_owned());
        if let Some(l) = self.shared.app_audio.levels.get(slot) {
            l.store(1.0f32.to_bits(), Relaxed);
        }
        if let Some(m) = self.shared.app_audio.mutes.get(slot) {
            m.store(false, Relaxed);
        }
        let next_gen = self.app_audio_gen.wrapping_add(1);
        let cmd = SlotCommand { slot, ring: Some(ring.clone()), generation: next_gen };
        if self.shared.app_audio.commands.push(cmd).is_err() {
            if let Some(idx) = self.graph.input_ports().iter().position(|p| p.id == port) {
                if idx < self.input_names.len() {
                    self.input_names.remove(idx);
                }
            }
            self.graph.remove_input_port(port);
            return Err("app audio command queue is full".into());
        }
        self.app_audio_gen = next_gen;
        let info = AppAudioInfo {
            port,
            seq,
            name: name.to_owned(),
            channels,
            capacity_frames,
            sample_rate,
            shm_path,
            level: 1.0,
            mute: false,
        };
        self.app_audio_ports.push(AppAudioEntry { info: info.clone(), slot, ring });
        self.revision += 1;
        self.publish(ChangeKind::Graph, 0, 0, 0.0, false);
        Ok(info)
    }

    /// Unregister a virtual App audio input port, resetting any Part using it as audio input,
    /// removing any wires from it, and retiring its shared memory cleanly.
    pub fn unregister_app_audio(&mut self, port: u32) -> Result<(), String> {
        use crate::app_audio::SlotCommand;
        let Some(pos) = self.app_audio_ports.iter().position(|e| e.info.port == port) else {
            return Err(format!("no app audio port {port}"));
        };
        let entry = self.app_audio_ports.remove(pos);
        // Reset any Part whose audio input pointed at this port so future edits never fail with UNKNOWN_PORT.
        let mut part_reset = false;
        for part in &mut self.parts {
            if part.input.kind == parts::InputKind::Audio && part.input.port == port {
                part.input.kind = parts::InputKind::None;
                part.input.port = 0;
                part_reset = true;
            }
        }
        self.wires.retain(|w| !(w.kind == WireKind::Audio && w.from == GRAPH_INPUT && w.from_port == port));
        if let Some(idx) = self.graph.input_ports().iter().position(|p| p.id == port) {
            if idx < self.input_names.len() {
                self.input_names.remove(idx);
            }
        }
        self.graph.remove_input_port(port);
        if part_reset {
            let _ = self.build_parts();
        }
        let _ = self.graph.commit(false);
        let next_gen = self.app_audio_gen.wrapping_add(1);
        if self.shared.app_audio.commands.push(SlotCommand { slot: entry.slot, ring: None, generation: next_gen }).is_ok() {
            self.app_audio_gen = next_gen;
            // Keep the Arc alive on the control thread until the audio thread acknowledges the slot clear.
            self.app_audio_retired.push((next_gen, entry.ring));
        } else {
            // Queue is full: hold the ring and retry the clear command on future service/register calls.
            self.app_audio_pending_clears.push((entry.slot, entry.ring));
        }
        self.reap_app_audio();
        self.revision += 1;
        self.publish(ChangeKind::Graph, 0, 0, 0.0, false);
        Ok(())
    }

    /// Unregister all virtual App audio input ports owned by a disconnecting client,
    /// matching each `(port, seq)` token so a stale handle can never unregister a reused port.
    pub fn unregister_app_audio_ports(&mut self, ports: &[(u32, u64)]) {
        for &(port, seq) in ports {
            if self.app_audio_ports.iter().any(|e| e.info.port == port && e.info.seq == seq) {
                let _ = self.unregister_app_audio(port);
            }
        }
    }

    /// Enable, resize, or disable the hardware audio input port (port 0) dynamically on a live Session (#1017).
    /// Preserves USB audio (port 1) and virtual App audio ports (>= APP_AUDIO_PORT_BASE).
    pub fn set_hardware_audio_input(&mut self, channels: u32) -> Result<(), String> {
        let existing = self.graph.input_ports().iter().find(|p| p.id == 0).map(|p| p.channels);
        if existing.unwrap_or(0) == channels {
            return Ok(());
        }
        let mut part_reset = false;
        let mut wires_changed = false;
        if existing.is_some() {
            if channels == 0 {
                for part in &mut self.parts {
                    if part.input.kind == parts::InputKind::Audio && part.input.port == 0 {
                        part.input.kind = parts::InputKind::None;
                        part.input.port = 0;
                        part_reset = true;
                    }
                }
            }
            let before = self.wires.len();
            self.wires.retain(|w| !(w.kind == WireKind::Audio && w.from == GRAPH_INPUT && w.from_port == 0));
            wires_changed = self.wires.len() != before;
            if let Some(idx) = self.graph.input_ports().iter().position(|p| p.id == 0) {
                if idx < self.input_names.len() {
                    self.input_names.remove(idx);
                }
            }
            self.graph.remove_input_port(0);
        }
        if channels > 0 {
            self.graph
                .add_input_port_front(oscairn_engine_core::graph::Port { id: 0, channels })
                .map_err(|r| r.0.to_owned())?;
            self.input_names.insert(0, "Device inputs".to_owned());
            if self.parts.iter().any(|p| p.input.kind == parts::InputKind::Audio && p.input.port == 0) {
                part_reset = true;
            }
        }
        if part_reset {
            let _ = self.build_parts();
        } else if wires_changed {
            let _ = self.sync_wires();
        }
        let _ = self.graph.commit(false);
        self.revision += 1;
        self.publish(ChangeKind::Graph, 0, 0, 0.0, false);
        Ok(())
    }

    /// Current registration sequence token for an active App audio port, if registered.
    pub(crate) fn app_audio_seq(&self, port: u32) -> Option<u64> {
        self.app_audio_ports.iter().find(|e| e.info.port == port).map(|e| e.info.seq)
    }

    /// Update per-app direct-to-Main level (0.0..=1.0) and/or mute for a registered App audio input port.
    pub fn set_app_audio(&mut self, port: u32, level: Option<f32>, mute: Option<bool>) -> Result<(f32, bool), String> {
        let Some(entry) = self.app_audio_ports.iter_mut().find(|e| e.info.port == port) else {
            return Err(format!("no app audio port {port}"));
        };
        if let Some(lvl) = level {
            if !lvl.is_finite() || !(0.0..=1.0).contains(&lvl) {
                return Err("level must be between 0 and 1".into());
            }
            entry.info.level = lvl;
            if let Some(atom) = self.shared.app_audio.levels.get(entry.slot) {
                atom.store(lvl.to_bits(), Relaxed);
            }
        }
        if let Some(m) = mute {
            entry.info.mute = m;
            if let Some(atom) = self.shared.app_audio.mutes.get(entry.slot) {
                atom.store(m, Relaxed);
            }
        }
        Ok((entry.info.level, entry.info.mute))
    }

    /// All currently registered virtual App audio input ports.
    pub(crate) fn app_audio_entries(&self) -> &[AppAudioEntry] {
        &self.app_audio_ports
    }

    /// Whether `port` is a registered virtual App audio input port.
    pub fn is_app_audio_port(&self, port: u32) -> bool {
        self.app_audio_ports.iter().any(|e| e.info.port == port)
    }

    /// Whether the current graph routes audio input port `port` anywhere.
    pub fn is_input_port_routed(&self, port: u32) -> bool {
        self.graph.audio_routes().iter().any(|r| r.from.0 == GRAPH_INPUT && r.from.1 == port)
    }
    fn enqueue(&mut self, event: &Event, source: u8) -> bool {
        self.enqueue_targeted(event, source, 0)
    }
    fn enqueue_targeted(&mut self, event: &Event, source: u8, target: u32) -> bool {
        let s = &self.shared;
        let head = s.note_head.load(Relaxed);
        if head - s.note_tail.load(Acquire) == NOTE_QUEUE as u64 {
            s.dropped_notes.fetch_add(1, Relaxed);
            s.panic.store(true, Release);
            return false;
        }
        let at = (head % NOTE_QUEUE as u64) as usize;
        if let (Some(slot), Some(src), Some(tgt)) = (s.notes.get(at), s.note_sources.get(at), s.note_targets.get(at)) {
            for (word, bytes) in slot.iter().zip(event.0.chunks_exact(8)) {
                word.store(u64::from_ne_bytes(bytes.try_into().unwrap_or_default()), Relaxed);
            }
            src.store(source, Relaxed);
            tgt.store(target, Relaxed);
        }
        s.note_head.store(head + 1, Release);
        true
    }

    /// Session::remapPorts (`parts.cpp`): move audio wires on a replaced node to the matching port role.
    fn remap_ports(&mut self, node: u32, same_plugin: bool, old_inputs: &[u32], old_outputs: &[u32], old_main_in: &[u32], old_main_out: &[u32]) -> Result<(), String> {
        const UNMAPPED_MAIN_PORT: u32 = 0xFFFF_FFFE;
        const UNMAPPED_PORT: u32 = 0xFFFF_FFFF;
        let Some(hosted) = self.graph.node(node) else { return Ok(()) };
        let new_inputs: Vec<u32> = hosted.host.ports(true, |ps| ps.iter().map(|p| p.id).collect());
        let new_outputs: Vec<u32> = hosted.host.ports(false, |ps| ps.iter().map(|p| p.id).collect());
        let new_main_in = hosted.host.main_ports(true).unwrap_or_default();
        let new_main_out = hosted.host.main_ports(false).unwrap_or_default();
        let counterpart = |port: u32, before: &[u32], after: &[u32], old_main: &[u32], new_main: &[u32]| -> u32 {
            if port == UNMAPPED_MAIN_PORT || old_main.contains(&port) {
                return new_main.first().copied().unwrap_or(UNMAPPED_MAIN_PORT);
            }
            let others: Vec<u32> = before.iter().copied().filter(|id| !old_main.contains(id)).collect();
            let new_others: Vec<u32> = after.iter().copied().filter(|id| !new_main.contains(id)).collect();
            if same_plugin && new_others.contains(&port) {
                return port;
            }
            others.iter().position(|&id| id == port).and_then(|i| new_others.get(i).copied()).unwrap_or(UNMAPPED_PORT)
        };
        for w in &mut self.wires {
            if w.kind != WireKind::Audio {
                continue;
            }
            if w.from == node {
                w.from_port = counterpart(w.from_port, old_outputs, &new_outputs, old_main_out, &new_main_out);
            }
            if w.to == node {
                w.to_port = counterpart(w.to_port, old_inputs, &new_inputs, old_main_in, &new_main_in);
            }
        }
        self.build_parts()
    }

    /// Session::replace (`graph.replace`): swap a node's plugin in place, remapping its wires and committing.
    pub fn replace(&mut self, node: u32, path: &str, plugin_id: &str, preset: &str) -> Result<(), ReplaceError> {
        if self.staged {
            return Err(ReplaceError::Invalid("Finish pending graph edits before replacing a plugin".into()));
        }
        if !self.graph.contains(node) {
            return Err(ReplaceError::Invalid("Unknown node".into()));
        }
        if path.is_empty() || plugin_id.is_empty() {
            return Err(ReplaceError::Invalid("Plugin replacement requires an installation path and stable plugin ID".into()));
        }
        if is_self_plugin(plugin_id) {
            return Err(ReplaceError::Invalid(SELF_PLUGIN_ERROR.into()));
        }
        if self.graph.mappings().iter().any(|m| m.source == node || m.target == node) {
            return Err(ReplaceError::Invalid("Remove parameter mappings on this node before replacing its plugin".into()));
        }
        Self::added_build(path);
        let Some(old_hosted) = self.graph.node(node) else {
            return Err(ReplaceError::Invalid("Unknown node".into()));
        };
        let old_host = old_hosted.host.clone();
        let same_plugin = old_host.descriptor(|d| d.id.to_bytes() == plugin_id.as_bytes());
        let old_inputs: Vec<u32> = old_host.ports(true, |ps| ps.iter().map(|p| p.id).collect());
        let old_outputs: Vec<u32> = old_host.ports(false, |ps| ps.iter().map(|p| p.id).collect());
        let old_main_in = old_host.main_ports(true).unwrap_or_default();
        let old_main_out = old_host.main_ports(false).unwrap_or_default();

        let instance = oscairn_engine_core::plugin::Plugin::load(path, plugin_id, self.rate, self.frames, false, 0, self.graph.assets()).map_err(ReplaceError::from)?;
        instance.set_assets(self.graph.assets());
        if !preset.is_empty() {
            instance.load_preset(preset).map_err(ReplaceError::from)?; // before the pool: its first instance has it
        }
        let next_host = Arc::new(oscairn_engine_core::pool::Host::wrap(instance, self.rate, self.frames));
        next_host.set_assets(self.graph.assets());

        let old_routes = self.graph.audio_routes();
        let old_notes: Vec<_> = self.graph.note_connections().into_iter().map(|(f, t)| (f, t, self.graph.note_zones(f, t))).collect();
        let old_parts = self.parts.clone();
        let old_wires = self.wires.clone();

        for r in &old_routes {
            if r.from.0 == node || r.to.0 == node {
                let _ = self.graph.disconnect_route(r);
            }
        }
        for (f, t, _) in &old_notes {
            if *f == node || *t == node {
                self.graph.disconnect_notes(*f, *t);
            }
        }
        let restore_edges = |g: &mut Graph| {
            for r in g.audio_routes() {
                if r.from.0 == node || r.to.0 == node {
                    let _ = g.disconnect_route(&r);
                }
            }
            for (f, t) in g.note_connections() {
                if f == node || t == node {
                    g.disconnect_notes(f, t);
                }
            }
            for r in &old_routes {
                let _ = g.connect_audio(r);
            }
            for (f, t, zones) in &old_notes {
                let _ = g.connect_notes(*f, *t, zones);
            }
        };
        if let Err(e) = self.graph.set_host(node, next_host) {
            restore_edges(&mut self.graph);
            return Err(ReplaceError::Failed(e));
        }
        let apply = (|| -> Result<(), String> {
            self.remap_ports(node, same_plugin, &old_inputs, &old_outputs, &old_main_in, &old_main_out)?;
            self.compile_wires()?;
            self.graph.set_midi_taps(&self.midi_taps()).map_err(|r| r.0.to_owned())?;
            let harmonies = self.harmonies(&self.parts, self.key);
            self.graph.set_harmonies(&harmonies).map_err(|r| r.0.to_owned())?;
            self.graph.commit(false).map_err(|r| r.0.to_owned())?;
            Ok(())
        })();
        if let Err(e) = apply {
            let _ = self.graph.set_host(node, old_host);
            restore_edges(&mut self.graph);
            self.parts = old_parts;
            self.wires = old_wires;
            let _ = self.graph.set_midi_taps(&self.midi_taps()); // staged above for the refused ones
            let _ = self.graph.set_harmonies(&self.harmonies(&self.parts, self.key));
            return Err(ReplaceError::Failed(e));
        }
        if self.disabled.contains(&node) {
            self.graph.set_retiring(node, true);
        }
        self.pending.retain(|(n, _), q| {
            if *n == node {
                self.command_count = self.command_count.saturating_sub(q.len());
                false
            } else {
                true
            }
        });
        self.forget_glides(node);
        // The same plugin's other build has the two versions; another plugin, or a preset, is both.
        let morph = self.take_morph(node);
        if same_plugin && preset.is_empty() {
            self.put_morph(node, morph);
        }
        self.observed.retain(|(n, _), _| *n != node);
        self.output_drops.remove(&node);
        self.parameter_revisions.remove(&node);
        self.value_revisions.remove(&node);
        self.revision += 1;
        self.publish(ChangeKind::Graph, 0, 0, 0.0, false);
        Ok(())
    }
}

/// A key let go or choked, or the sustain pedal lifted.
fn lets_go(event: &Event) -> bool {
    use clap_sys::events::{CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_OFF};
    if event.space() != CLAP_CORE_EVENT_SPACE_ID {
        return false;
    }
    let kind = event.kind();
    if kind == CLAP_EVENT_NOTE_OFF || kind == CLAP_EVENT_NOTE_CHOKE {
        return true;
    }
    if kind != CLAP_EVENT_MIDI || event.size() != std::mem::size_of::<clap_sys::events::clap_event_midi>() as u32 {
        return false;
    }
    let (_, [status, a, b]) = event.midi_bytes();
    matches!((status & 0xf0, a, b), (0x80, _, _) | (0x90, _, 0) | (0xb0, 64 | 66 | 67, 0..=63))
}
/// Session::holdKeys (audio thread): a note entering the graph from a source, on or off in that source's keys; an
/// untagged release (its input gone) lets go of the key on every source.
fn hold_keys(held: &[AtomicU64; MAX_SOURCES * 2], pedals: &[AtomicU64; MAX_SOURCES], event: &Event, source: u8) {
    use clap_sys::events::{CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON};
    const NOTE_SIZE: u32 = std::mem::size_of::<clap_sys::events::clap_event_note>() as u32;
    const MIDI_SIZE: u32 = std::mem::size_of::<clap_sys::events::clap_event_midi>() as u32;
    if (source as usize >= MAX_SOURCES && source != UNTAGGED_SOURCE) || event.space() != CLAP_CORE_EVENT_SPACE_ID {
        return;
    }
    let kind = event.kind();
    let (key, on) = if (kind == CLAP_EVENT_NOTE_ON || kind == CLAP_EVENT_NOTE_OFF || kind == CLAP_EVENT_NOTE_CHOKE) && event.size() == NOTE_SIZE {
        (i32::from(event.address(16).3), kind == CLAP_EVENT_NOTE_ON)
    } else if kind == CLAP_EVENT_MIDI && event.size() == MIDI_SIZE {
        let (_, [status, a, b]) = event.midi_bytes();
        match status & 0xf0 {
            0x90 => (i32::from(a), b > 0),
            0x80 => (i32::from(a), false),
            0xb0 => {
                if let (Some(pedal), Some(word)) = (PEDALS.iter().position(|&p| p == a), pedals.get(source as usize)) {
                    let bit = 1u64 << (pedal * 16 + usize::from(status & 15));
                    if b >= 64 {
                        word.fetch_or(bit, Relaxed);
                    } else {
                        word.fetch_and(!bit, Relaxed);
                    }
                }
                return;
            }
            _ => return,
        }
    } else {
        return;
    };
    if !(0..128).contains(&key) {
        return;
    }
    let (word, bit) = ((key >> 6) as usize, 1u64 << (key & 63));
    if source == UNTAGGED_SOURCE {
        if !on {
            for w in held.iter().skip(word).step_by(2) {
                w.fetch_and(!bit, Relaxed);
            }
        }
        return;
    }
    if let Some(w) = held.get(source as usize * 2 + word) {
        if on {
            w.fetch_or(bit, Relaxed);
        } else {
            w.fetch_and(!bit, Relaxed);
        }
    }
}

impl SessionAudio {
    /// Session::foldPressure: channel aftertouch made of key pressure (a source's 0xA0, or the pressure expression made of
    /// it): a key's pressure becomes its channel's, the highest of that channel's keys', sent only when that changes. A
    /// note's end clears its key. False: nothing to send.
    // shortcut: one table across sources and ports, and a key released while pressed leaves the channel's value until
    // the next pressure; per source if two poly keyboards share a channel.
    fn fold_pressure(key_pressure: &mut [[u8; 128]; 16], pressure_sent: &mut [u8; 16], event: &mut Event) -> bool {
        use clap_sys::events::{
            CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_MIDI, CLAP_EVENT_NOTE_CHOKE, CLAP_EVENT_NOTE_EXPRESSION, CLAP_EVENT_NOTE_OFF, CLAP_NOTE_EXPRESSION_PRESSURE,
        };
        // Offsets in clap_event_note_t and clap_event_note_expression_t (the engine core's event.rs).
        const NOTE_ID: usize = 16;
        const EXPR_ID: usize = 16;
        const EXPR_NOTE: usize = 20;
        const EXPR_VALUE: usize = 32;
        const NOTE_EXPRESSION: u16 = CLAP_EVENT_NOTE_EXPRESSION;
        const MIDI: u16 = CLAP_EVENT_MIDI;
        const NOTE_OFF: u16 = CLAP_EVENT_NOTE_OFF;
        const NOTE_CHOKE: u16 = CLAP_EVENT_NOTE_CHOKE;
        if event.space() != CLAP_CORE_EVENT_SPACE_ID {
            return true;
        }
        let (port, channel, key, value) = match event.kind() {
            NOTE_EXPRESSION => {
                let (_, port, channel, key) = event.address(EXPR_NOTE);
                if event.i32_at(EXPR_ID) != CLAP_NOTE_EXPRESSION_PRESSURE || key < 0 {
                    return true;
                }
                (port, i32::from(channel), i32::from(key), (event.f64_at(EXPR_VALUE).clamp(0.0, 1.0) * 127.0).round() as u8)
            }
            MIDI => {
                let (port, [status, a, b]) = event.midi_bytes();
                let kind = status & 0xf0;
                if kind == 0x80 || (kind == 0x90 && b == 0) {
                    if let Some(k) = key_pressure.get_mut(usize::from(status & 15)).and_then(|c| c.get_mut(usize::from(a & 127))) {
                        *k = 0;
                    }
                    return true;
                }
                if kind != 0xa0 {
                    return true;
                }
                (port as i16, i32::from(status & 15), i32::from(a & 127), b & 127)
            }
            NOTE_OFF | NOTE_CHOKE => {
                let (_, _, channel, key) = event.address(NOTE_ID);
                if let Some(k) = usize::try_from(channel).ok().filter(|&c| c < 16).zip(usize::try_from(key).ok().filter(|&k| k < 128)) {
                    if let Some(p) = key_pressure.get_mut(k.0).and_then(|c| c.get_mut(k.1)) {
                        *p = 0;
                    }
                }
                return true;
            }
            _ => return true,
        };
        let (Ok(c), Ok(k)) = (usize::try_from(channel), usize::try_from(key)) else { return true };
        let (Some(keys), Some(sent)) = (key_pressure.get_mut(c), pressure_sent.get_mut(c)) else { return true };
        let Some(at) = keys.get_mut(k) else { return true };
        *at = value;
        let top = keys.iter().copied().max().unwrap_or(0);
        if top == *sent {
            return false;
        }
        *sent = top;
        *event = Event::pressure(event.time(), port, channel as i16, -1, top);
        true
    }

    /// The DAW's transport at the next block's first frame, over the clock source; none: it has none (Transport::follow_host).
    /// Its stop ends what note effects hold, as the panel's does; playing again before the control tick took the stop
    /// takes it back, so that it does not end the new notes. Allocates nothing, takes no lock.
    pub fn follow_host(&mut self, host: Option<HostTransport>) {
        let played = self.transport.host_playing();
        self.transport.follow_host(host);
        if played != self.transport.host_playing() {
            self.shared.stopped.store(played, Release);
        }
    }

    /// Whether the MIDI input numbered `source` is ignored: its clock is the host's to leave out, as clocks name no source.
    pub fn ignores(&self, source: u8) -> bool {
        source < 64 && self.shared.ignored_sources.load(Acquire) >> source & 1 != 0
    }

    /// Session::process for the graph's outputs alone, with no audio inputs, events from outside or MIDI clock.
    pub fn process(&mut self, outputs: &[*mut f32], frames: u32) -> bool {
        let start = timing::now();
        let rate = self.shared.rate.load(Acquire);
        let period = if rate > 0.0 { (frames as f64 / rate * 1e9) as i64 } else { 0 };
        let ok = self.process_with(&[], outputs, frames, &[], &[], &[]);
        let end = timing::now();
        self.shared.timing.block_times(start, end, period);
        ok
    }

    /// Session::process: the control tick's requests taken (a new plan, the tempo, the queued notes), then the block of
    /// `frames` from the layout's `inputs` into `outputs`. `events`, sorted with offsets in this block (at most
    /// MAX_INPUT_EVENTS), enter after the queued notes, each from its source in `sources` (empty: untagged) unless that
    /// source is ignored. `clocks` (at most MAX_CLOCK_EVENTS) describe the preceding interval, for MIDI clock in. Then
    /// the block's MIDI for hardware outputs (midi_output). False: invalid arguments, outputs silenced. Allocates
    /// nothing, takes no lock.
    pub fn process_with(&mut self, inputs: &[*const f32], outputs: &[*mut f32], frames: u32, events: &[Event], clocks: &[MidiClockEvent], sources: &[u8]) -> bool {
        let needed = self.graph.output_channels() as usize;
        if frames == 0
            || frames > self.max_frames
            || events.len() > MAX_INPUT_EVENTS
            || clocks.len() > MAX_CLOCK_EVENTS
            || (!sources.is_empty() && sources.len() != events.len())
            || inputs.len() > 256
            || outputs.len() > 256
            || inputs.iter().any(|i| i.is_null())
            || outputs.len() < needed
            || outputs.iter().take(needed).any(|o| o.is_null())
        {
            self.graph.silence(outputs, frames);
            return false;
        }
        let _pause = PauseBlock::new(self.shared.clone());
        if !_pause.entered {
            self.graph.silence(outputs, frames);
            return true; // Session::setSampleRate is reactivating the plugins.
        }
        if self.shared.install_pauses.load(Relaxed) > 0 {
            self.graph.silence(outputs, frames);
            return true;
        }
        #[cfg(test)]
        #[allow(clippy::panic)]
        if PANIC_IN_BLOCK.replace(false) {
            panic!("a block's panic, for a_failed_block_is_silent");
        }
        // A new Performance: the transport starts again, and the clock messages of the last block were the last one's.
        let mut clocks = clocks;
        if self.graph.begin_block() {
            self.transport.rewind();
            self.key_pressure = [[0; 128]; 16];
            self.pressure_sent = [0; 16];
            clocks = &[];
        }
        self.app_audio.drain_commands(&self.shared.app_audio);
        self.app_audio.read_all(frames as usize);
        let s = &*self.shared;
        let rate = s.rate.load(Acquire);
        if rate != self.transport.sample_rate() {
            self.transport.set_sample_rate(rate);
        }
        let source = if s.clock_source.load(Relaxed) == 1 { ClockSource::MidiClock } else { ClockSource::Internal };
        if source != self.following {
            self.transport.set_clock_source(source);
            self.following = source;
        }
        if source == ClockSource::MidiClock {
            for e in clocks {
                self.transport.midi_clock(e.status, e.sample_time, e.song_position);
                if matches!(e.status, 0xFA..=0xFC) {
                    s.stopped.store(e.status == 0xFC, Release); // as a followed host's (follow_host)
                }
            }
            // The ramp is off under MIDI clock: its tempo applies at once on the way back.
            let seq = s.ramp_seq.load(Acquire);
            if seq & 1 == 0 {
                self.ramp_taken = seq;
            }
        } else {
            // A new tempo (issue #471): a ramp when the request published with it is for it and not yet taken, else at once.
            let tempo = s.tempo.load(Acquire);
            if tempo != self.following_tempo {
                let seq = s.ramp_seq.load(Acquire);
                let (target, length, curve) = (s.ramp_target.load(Relaxed), s.ramp_length.load(Relaxed), curve_of(s.ramp_curve.load(Relaxed)));
                fence(Acquire);
                if seq & 1 == 0 && seq == s.ramp_seq.load(Relaxed) {
                    if seq != self.ramp_taken && target == tempo {
                        if length < 0.0 {
                            self.transport.ramp_tempo_beats(target, -length, curve);
                        } else {
                            self.transport.ramp_tempo(target, length, curve);
                        }
                    } else {
                        self.transport.set_tempo(tempo);
                    }
                    self.ramp_taken = seq;
                    self.following_tempo = tempo;
                }
            }
            self.transport.set_playing(s.playing.load(Relaxed));
        }
        // A Link session's tempo and bars, over the internal tempo (a ramp's target applies at once).
        self.link.block(&mut self.transport, source == ClockSource::Internal, std::mem::take(&mut self.heard_at), frames);
        // The queued notes. The overflow flag is taken before the queue's head, so the burst dropped holds every note
        // published before it. After a lost one, or a panic: the burst is dropped and the graph input's destinations
        // released (Graph::panicInput); a panic resets every plugin that takes notes too (Graph::panicNotes).
        let mut count = 0usize;
        let mut tail = s.note_tail.load(Relaxed);
        let panic = s.panic.swap(false, Acquire);
        let head = s.note_head.load(Acquire);
        if panic {
            self.graph.panic_input();
            if s.all_off.swap(false, Acquire) {
                self.graph.panic_notes();
            }
            tail = head;
            for word in &s.held_keys {
                word.store(0, Relaxed);
            }
            for word in &s.held_pedals {
                word.store(0, Relaxed);
            }
            self.key_pressure = [[0; 128]; 16];
            self.pressure_sent = [0; 16];
        } else {
            while tail != head {
                let at = (tail % NOTE_QUEUE as u64) as usize;
                if let (Some(slot), Some(src), Some(tgt), Some(to), Some(to_src), Some(to_tgt)) =
                    (s.notes.get(at), s.note_sources.get(at), s.note_targets.get(at), self.merged.get_mut(count), self.merged_sources.get_mut(count), self.merged_targets.get_mut(count))
                {
                    for (bytes, word) in to.0.chunks_exact_mut(8).zip(slot) {
                        bytes.copy_from_slice(&word.load(Relaxed).to_ne_bytes());
                    }
                    *to_src = src.load(Relaxed);
                    *to_tgt = tgt.load(Relaxed);
                    count += 1;
                }
                tail += 1;
            }
        }
        s.note_tail.store(tail, Release);
        let gone = s.gone_sources.swap(0, AcqRel);
        let from = |mask: u64, source: u8| (source as usize) < MAX_SOURCES && mask >> source & 1 != 0;
        if gone != 0 {
            // A source gone in the tick it played (#985): what it still had queued may not start a note nothing will release.
            let mut kept = 0;
            for i in 0..count {
                let (Some(&e), Some(&source), Some(&target)) = (self.merged.get(i), self.merged_sources.get(i), self.merged_targets.get(i)) else { break };
                if from(gone, source) && !lets_go(&e) {
                    continue;
                }
                if let (Some(to), Some(to_source), Some(to_tgt)) = (self.merged.get_mut(kept), self.merged_sources.get_mut(kept), self.merged_targets.get_mut(kept)) {
                    (*to, *to_source, *to_tgt) = (e, source, target);
                }
                kept += 1;
            }
            count = kept;
        }
        self.graph.sources_gone(gone);
        let ignored = s.ignored_sources.load(Acquire);
        for (i, event) in events.iter().enumerate() {
            let source = sources.get(i).copied().unwrap_or(UNTAGGED_SOURCE);
            // A duplicate input's (RFC 0024). What lets go still passes: a key or pedal held when its
            // input came to be ignored would never be released.
            if from(ignored, source) && !lets_go(event) {
                continue;
            }
            if let (Some(to), Some(to_source), Some(to_tgt)) = (self.merged.get_mut(count), self.merged_sources.get_mut(count), self.merged_targets.get_mut(count)) {
                (*to, *to_source, *to_tgt) = (*event, source, 0);
                count += 1;
            }
        }
        // Octave/transpose (#982): the combined semitone shift, applied in the route layer after
        // zone acceptance so split boundaries stay on the physical keybed.
        self.graph.note_shift = i16::from(s.note_shift.load(Acquire));
        self.graph.unshifted = s.unshifted.load(Acquire);
        if !s.poly_aftertouch.load(Relaxed) {
            // input.aftertouch channel, only where the Performance says so (poly is the default)
            let mut kept = 0;
            for i in 0..count {
                let (Some(mut e), Some(&source), Some(&target)) = (self.merged.get(i).copied(), self.merged_sources.get(i), self.merged_targets.get(i)) else { break };
                if Self::fold_pressure(&mut self.key_pressure, &mut self.pressure_sent, &mut e) {
                    if let (Some(to), Some(to_source), Some(to_tgt)) = (self.merged.get_mut(kept), self.merged_sources.get_mut(kept), self.merged_targets.get_mut(kept)) {
                        (*to, *to_source, *to_tgt) = (e, source, target);
                    }
                    kept += 1;
                }
            }
            count = kept;
        }
        for (event, &source) in self.merged.iter().zip(self.merged_sources.iter()).take(count) {
            hold_keys(&s.held_keys, &s.held_pedals, event, source);
            s.live_input.take(event, source);
        }
        let t = self.transport.current();
        s.status_playing.store(t.flags & clap_sys::events::CLAP_TRANSPORT_IS_PLAYING != 0, Relaxed);
        s.status_tempo.store(t.tempo, Relaxed);
        s.status_beat.store(t.song_pos_beats as f64 / clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR as f64, Relaxed);
        let [bar_start, bar_beats] = &s.status_bar;
        bar_start.store(t.bar_start as f64 / clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR as f64, Relaxed);
        bar_beats.store(f64::from(t.tsig_num) * 4.0 / f64::from(t.tsig_denom), Relaxed);
        let (events, tags) = (self.merged.get(..count).unwrap_or_default(), self.merged_sources.get(..count));
        let frames_before = s.frames_processed.load(Relaxed);
        self.recorder.begin(frames_before, &t);
        self.recorder.graph_events(events);
        let targets = self.merged_targets.get(..count);
        // Assemble the combined input channel pointers on the stack (zero RT allocations):
        // first the host's hardware/USB inputs (ports < APP_AUDIO_PORT_BASE) compiled into the
        // currently playing plan, then any App audio ports in their exact channel-offset order.
        let mut all_inputs = [std::ptr::null::<f32>(); 256];
        let plan_ports = self.graph.input_ports();
        let base = plan_ports
            .iter()
            .filter(|p| p.id < crate::app_audio::APP_AUDIO_PORT_BASE)
            .fold(0usize, |n, p| n.saturating_add(p.channels as usize))
            .min(256);
        let hw = inputs.len().min(base);
        if let (Some(dst), Some(src)) = (all_inputs.get_mut(..hw), inputs.get(..hw)) {
            dst.copy_from_slice(src);
        }
        let mut total_in = hw;
        let has_plan_app_ports = plan_ports.iter().any(|p| p.id >= crate::app_audio::APP_AUDIO_PORT_BASE);
        if has_plan_app_ports {
            while total_in < base {
                if let Some(dst) = all_inputs.get_mut(total_in) {
                    *dst = self.silent.as_ptr();
                }
                total_in += 1;
            }
            for p in plan_ports {
                if p.id < crate::app_audio::APP_AUDIO_PORT_BASE {
                    continue;
                }
                for ch in 0..(p.channels as usize) {
                    if total_in >= 256 {
                        break;
                    }
                    let ptr = self.app_audio.channel_ptr(p.id, ch).unwrap_or(self.silent.as_ptr());
                    if let Some(dst) = all_inputs.get_mut(total_in) {
                        *dst = ptr;
                    }
                    total_in += 1;
                }
            }
        }
        let graph_inputs = if has_plan_app_ports { all_inputs.get(..total_in).unwrap_or(inputs) } else { inputs };
        let ok = self.graph.process_with_listener(graph_inputs, outputs, frames, Some(&t), events, tags, targets, Some(&mut self.recorder));
        // Direct-to-Main fallback (#985 Slice 2): any active App audio port not wired in the current
        // Performance is mixed straight into Main Output with its per-app level/mute and 5 ms ramp.
        if ok {
            self.app_audio.mix_direct(outputs, frames as usize, rate, &self.shared.app_audio, |port| self.graph.hears_input(port));
            // Fold Main Out again if direct-to-Main app audio was mixed in (#1013). Linearly idempotent
            // on already-folded graph Main Out, so no double-attenuation and recorder/USB-out match.
            self.graph.fold_outputs(outputs, frames);
        }
        self.recorder.end(&self.graph, graph_inputs, outputs, frames);
        // MIDI for hardware outputs: the taps', then the clock's, in time order, each source's own order kept (an
        // insertion sort: no allocation, nearly sorted).
        let taps = self.graph.midi_out();
        let n = taps.len().min(self.midi_out.len());
        if let (Some(to), Some(from)) = (self.midi_out.get_mut(..n), taps.get(..n)) {
            to.copy_from_slice(from);
        }
        self.midi_out_count = n;
        self.graph.clear_midi_out();
        self.clock(&t, frames);
        for i in 1..self.midi_out_count {
            let mut j = i;
            while j > 0 && self.midi_out.get(j - 1).map(|m| m.time) > self.midi_out.get(j).map(|m| m.time) {
                self.midi_out.swap(j - 1, j);
                j -= 1;
            }
        }
        self.transport.advance(frames);
        self.shared.frames_processed.fetch_add(u64::from(frames), Relaxed);
        self.shared.block_frames.store(frames, Relaxed);
        ok
    }

    /// When the next block is heard, in `steady_ns`'s time, for an Ableton Link session to be followed to it (audio thread).
    pub fn set_heard_at(&mut self, ns: i64) {
        self.heard_at = ns;
    }

    /// A DAW's reset (audio thread): as `Session::all_notes_off`, and the effects' tails cut too. The next block does it,
    /// and the notes that come in that block are dropped with the rest.
    pub fn reset(&mut self) {
        all_notes_off(&self.shared);
        self.graph.reset_plugins();
    }

    /// Session::panicInput (audio thread): the next block releases every note the graph input holds.
    pub fn panic_input(&mut self) {
        self.graph.panic_input();
    }

    /// Session::midiOutput (audio thread, after process): the block's MIDI for hardware outputs in time order; each
    /// message's ports are the output numbers in the session status's midiOutputs, a bit each.
    /// A block that ended part-way (a panic caught at the seam): silence in `outputs` for `frames` and no MIDI out, never
    /// what the last block left there, as a block refused for its arguments. The notes it was given may have reached some
    /// plugins and not others, a note off among them: the next block lets go of everything, as `all_notes_off`.
    pub fn fail_block(&mut self, outputs: &[*mut f32], frames: u32) {
        all_notes_off(&self.shared);
        self.graph.silence(outputs, frames);
        self.midi_out_count = 0;
    }

    /// Whether what plays routes the layout's audio input port `port` anywhere, as of the last block.
    pub fn hears_input(&self, port: u32) -> bool {
        self.graph.hears_input(port)
    }

    /// Mirrors port 0 (`Main`) into any extra output ports configured as `MirrorMain` (#1032).
    /// Real-time safe and idempotent; called after direct USB audio mixing and `OutputMode` folding.
    pub fn mirror_outputs(&self, outputs: &[*mut f32], frames: u32) {
        self.graph.mirror_outputs(outputs, frames);
    }

    pub fn midi_output(&self) -> &[MidiMessage] {
        self.midi_out.get(..self.midi_out_count).unwrap_or_default()
    }

    /// Session::clock (RFC 0012 step 2): clock out from this block's transport. While it plays, a clock at each 24th of
    /// a beat, at its sample; Start when it starts from the top, else Song Position and Continue; Stop when it stops; a
    /// jump while playing is Stop, Song Position and Continue. Nothing while stopped. An output chosen while playing
    /// gets Song Position and Continue, one dropped gets Stop; the outputs already running get only clock. Song Position
    /// counts sixteenths and a device's next clock lands on it, so Continue waits for the sixteenth it names.
    fn clock(&mut self, t: &clap_sys::events::clap_event_transport, frames: u32) {
        let ports = self.shared.clock_ports.load(Acquire);
        let (out, count) = (&mut self.midi_out, &mut self.midi_out_count);
        let mut send = |to: u64, time: u32, status: u8, a: u8, b: u8, size: u8| {
            if to == 0 {
                return;
            }
            if let Some(m) = out.get_mut(*count) {
                *m = MidiMessage { time, ports: to, size, bytes: [status, a, b] };
                *count += 1;
            }
        };
        let playing = t.flags & clap_sys::events::CLAP_TRANSPORT_IS_PLAYING != 0;
        let beats = t.song_pos_beats as f64 / clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR as f64;
        let samples_per_beat = 60.0 * self.transport.sample_rate() / t.tempo;
        let running = if self.clock_playing { self.last_clock_ports } else { 0 };
        self.last_clock_ports = ports;
        self.clock_waiting &= ports;
        if !playing {
            send(running, 0, 0xFC, 0, 0, 1);
            self.clock_playing = false;
            return;
        }
        let jumped = self.clock_playing && (beats - self.clock_end).abs() > 1.0 / 24.0;
        let kept = if jumped { ports & running } else { 0 };
        let (stop, start) = ((running & !ports) | kept, (ports & !running) | kept);
        send(stop, 0, 0xFC, 0, 0, 1);
        if !self.clock_playing || jumped {
            // A sixteenth's pulse just past is sent late, for a device to start on: a followed clock's first always is.
            let pulse = (beats * 24.0 + 1e-6).floor() as i64;
            self.next_pulse = if pulse.rem_euclid(6) == 0 { pulse } else { (beats * 24.0 - 1e-6).ceil() as i64 };
        }
        let sixteenth = (self.next_pulse.max(0) + 5) / 6; // the first with its pulse still to come
        if sixteenth > 0 || jumped {
            let position = sixteenth.min(16383) as u16; // as far as Song Position goes
            send(start, 0, 0xF2, (position & 0x7F) as u8, (position >> 7) as u8, 3);
        }
        self.clock_waiting |= start;
        self.clock_playing = true;
        self.clock_end = beats + f64::from(frames) / samples_per_beat;
        while (self.next_pulse as f64) / 24.0 < self.clock_end - 1e-9 {
            let at = ((self.next_pulse as f64 / 24.0 - beats).max(0.0) * samples_per_beat).round() as i64;
            let at = at.min(i64::from(frames) - 1) as u32;
            if self.next_pulse >= 0 && self.next_pulse % 6 == 0 {
                send(self.clock_waiting, at, if self.next_pulse == 0 && !jumped { 0xFA } else { 0xFB }, 0, 0, 1);
                self.clock_waiting = 0;
            }
            send(ports, at, 0xF8, 0, 0, 1);
            self.next_pulse += 1;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn block(audio: &mut SessionAudio) {
        let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
        assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 64));
    }

    // #888: state.save's files are flushed in a folder beside the one asked for, which appears whole.
    #[test]
    fn a_saved_state_is_on_the_drive_before_it_takes_its_name() -> Result<(), String> {
        let Some(synth) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
            return Ok(());
        };
        let temporary = std::env::temp_dir().canonicalize().map_err(|e| e.to_string())?; // as the save names it (macOS: /private/var)
        let folder = temporary.join(format!("oscairn-state-flush-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut session = Session::new(48000.0, 256)?;
        let node = session.add("synth", &synth, "")?;
        session.commit()?;
        let to = folder.join("saved");
        session.save_state(node, &to.to_string_lossy()).map_err(|f| f.message)?;
        let flushed = crate::files::versions::flushed(&folder);
        let state = flushed.iter().find(|p| p.ends_with("state.clap")).ok_or("the state is not flushed")?;
        assert!(!state.starts_with(&to), "flushed before it has its name: {flushed:?}");
        assert_eq!(flushed.last(), Some(&folder), "then its name");
        assert!(to.join("state.clap").is_file());
        assert_eq!(std::fs::read_dir(&folder).map_err(|e| e.to_string())?.count(), 1, "nothing else is left there");
        assert!(session.save_state(node, &to.to_string_lossy()).is_err(), "never over a folder that is there");
        let _ = std::fs::remove_dir_all(&folder);
        Ok(())
    }

    // A note lost to the full queue drops the burst and releases what the graph input holds (Graph::panicInput), as the
    // C++ did.
    #[test]
    fn a_lost_note_releases_the_held_ones() -> Result<(), String> {
        let Some(synth) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let mut audio = session.take_audio().ok_or("no audio half")?;
        let (mut left, mut right) = (vec![0f32; 256], vec![0f32; 256]);
        let mut render = |session: &mut Session, blocks: u32| -> Result<f32, String> {
            let mut peak = 0f32;
            for _ in 0..blocks {
                session.service()?;
                audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 256);
                peak = left.iter().chain(&right).fold(0f32, |m, x| m.max(x.abs()));
            }
            Ok(peak)
        };
        let node = session.add("synth", &synth, "")?;
        let part = session.add_part("Keys", PartInput::default(), None)?;
        session.insert_into_part(part, 0, node, Default::default())?;
        session.commit()?;
        session.note(true, 60, 0.8, 0)?;
        assert!(render(&mut session, 8)? > 0.0, "the held note sounds");
        let mut queued = 0;
        while session.note(false, 99, 0.0, 0)? {
            queued += 1;
        }
        assert_eq!(queued, NOTE_QUEUE);
        assert!(render(&mut session, 400)? == 0.0, "released by the lost note's panic");
        Ok(())
    }

    // A controller pulled mid-song sends no note off and no pedal up: the Session lets go for it, of that input's alone.
    #[test]
    fn an_input_that_goes_away_lets_go_of_its_keys_and_pedals() -> Result<(), String> {
        let mut session = Session::new(48000.0, 256)?;
        let mut audio = session.take_audio().ok_or("no audio half")?;
        let (mut left, mut right) = (vec![0f32; 256], vec![0f32; 256]);
        let mut render = |session: &mut Session, blocks: u32, events: &[Event], sources: &[u8]| -> Result<f32, String> {
            let mut peak = 0f32;
            for b in 0..blocks {
                session.service()?;
                let (events, sources) = if b == 0 { (events, sources) } else { (&[][..], &[][..]) };
                audio.process_with(&[], &[left.as_mut_ptr(), right.as_mut_ptr()], 256, events, &[], sources);
                peak = left.iter().chain(&right).fold(0f32, |m, x| m.max(x.abs()));
            }
            Ok(peak)
        };
        let synth = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty());
        if let Some(synth) = &synth {
            let node = session.add("synth", synth, "")?;
            let part = session.add_part("Keys", PartInput::default(), None)?;
            session.insert_into_part(part, 0, node, Default::default())?;
            session.commit()?;
        } else {
            eprintln!("OSCAIRN_TEST_PLUGIN not set: the sound is not heard, only what is held");
        }
        let pad = |source| MidiEndpoint { kind: EndpointKind::Usb, source, name: format!("Pad {source}"), port: 0 };
        session.set_midi_inputs(vec![pad(3), pad(4)]);
        // Input 3 holds a key under its pedal on channel 2 and a key without; input 4 holds a key of its own.
        let pedal = Event::midi(0xb1, 64, 127, 0);
        render(&mut session, 1, &[pedal], &[3])?;
        session.note_from(true, 60, 0.8, 1, "Pad 3")?;
        session.note_from(true, 64, 0.8, 0, "Pad 3")?;
        session.note_from(true, 67, 0.8, 0, "Pad 4")?;
        render(&mut session, 8, &[], &[])?;
        assert_eq!(session.held_notes(), [(3, vec![60, 64]), (4, vec![67])]);

        session.set_midi_inputs(vec![pad(4)]);
        render(&mut session, 2, &[], &[])?;
        assert_eq!(session.held_notes(), [(4, vec![67])], "its keys are let go, the other input's held");
        assert_eq!(session.shared.held_pedals[3].load(Relaxed), 0, "and its pedal");
        if synth.is_some() {
            assert!(render(&mut session, 8, &[], &[])? > 0.0, "the other input's note still sounds");
            session.note_from(false, 67, 0.0, 0, "Pad 4")?;
            assert!(render(&mut session, 400, &[], &[])? == 0.0, "nothing of the input gone hangs, by key or by pedal");
        }
        Ok(())
    }

    #[test]
    fn a_key_and_pedal_held_on_an_input_since_ignored_are_still_let_go() -> Result<(), String> {
        let mut session = Session::new(48000.0, 256)?;
        let mut audio = session.take_audio().ok_or("no audio half")?;
        session.set_midi_inputs(vec![MidiEndpoint { kind: EndpointKind::Usb, port: 1, name: "KeyLab".into(), source: 2 }]);
        let mut play = |events: &[Event]| {
            let (mut l, mut r) = ([0f32; 256], [0f32; 256]);
            audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], 256, events, &[], &vec![2; events.len()])
        };
        assert!(play(&[Event::note(true, 60, 0.8, 0, 0, 0)]));
        assert_eq!(session.held_notes(), [(2, vec![60])]);
        session.ignore_midi_inputs(vec!["KeyLab".into()]);
        assert!(play(&[Event::note(true, 64, 0.8, 0, 0, 0)]));
        assert_eq!(session.held_notes(), [(2, vec![60])], "an ignored input's new key is not played");
        assert!(play(&[Event::note(false, 60, 0.0, 0, 0, 0)]));
        assert!(session.held_notes().is_empty(), "its key held from before is let go: {:?}", session.held_notes());
        let midi = |bytes: [u8; 3]| Event::midi_at(bytes[0], bytes[1], bytes[2], 0, 0);
        assert!(lets_go(&midi([0xb0, 64, 0])) && lets_go(&midi([0x90, 60, 0])) && lets_go(&midi([0x81, 60, 64])), "the pedal lifted, and MIDI note offs");
        assert!(!lets_go(&midi([0xb0, 64, 127])) && !lets_go(&midi([0x90, 60, 1])) && !lets_go(&midi([0xb0, 1, 0])) && !lets_go(&midi([0xe0, 0, 0])));
        Ok(())
    }

    // The voices and tails it cuts are heard in hosts/plugin-core/rust/tests; this is what is held and waiting beside them.
    #[test]
    fn a_reset_lets_go_of_held_and_queued_notes() -> Result<(), String> {
        let mut session = Session::new(48000.0, 256)?;
        let mut audio = session.take_audio().ok_or("no audio half")?;
        session.note(true, 60, 0.8, 0)?;
        block(&mut audio);
        assert_eq!(session.held_notes(), [(BUILT_IN_SOURCE, vec![60])]);
        session.note(true, 62, 0.8, 0)?;
        audio.reset();
        block(&mut audio);
        block(&mut audio);
        assert!(session.held_notes().is_empty(), "{:?}", session.held_notes());
        assert!(session.shared.end_ringing.load(SeqCst), "the last Performance's sound ends at the next tick");
        Ok(())
    }

    // A followed host's stop is for the control tick to act on once; playing again before it did takes the stop back.
    #[test]
    fn a_hosts_stop_ends_note_effects_unless_it_plays_again() {
        let mut session = Session::new(48000.0, 256).unwrap();
        let mut audio = session.take_audio().unwrap();
        let host = |playing| Some(HostTransport { playing, ..HostTransport::default() });
        let stopped = |s: &Session| s.shared.stopped.load(SeqCst);
        audio.follow_host(host(false));
        audio.follow_host(host(true));
        assert!(!stopped(&session), "no stop yet");
        audio.follow_host(host(false));
        assert!(stopped(&session));
        session.service().unwrap();
        audio.follow_host(host(false));
        assert!(!stopped(&session), "taken once, though it stays stopped");
        audio.follow_host(host(true));
        audio.follow_host(None);
        assert!(stopped(&session), "a transport gone is a stop");
        audio.follow_host(host(true));
        assert!(!stopped(&session), "it plays again before the tick");
    }

    // A followed MIDI clock's Stop is the same stop, and its Start or Continue before the tick takes it back.
    #[test]
    fn a_midi_clocks_stop_ends_note_effects() {
        let mut session = Session::new(48000.0, 64).unwrap();
        let mut audio = session.take_audio().unwrap();
        let clocks = |audio: &mut SessionAudio, statuses: &[u8]| {
            let clocks: Vec<_> = statuses.iter().map(|&status| MidiClockEvent { status, sample_time: 0, song_position: 0 }).collect();
            let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
            assert!(audio.process_with(&[], &[left.as_mut_ptr(), right.as_mut_ptr()], 64, &[], &clocks, &[]));
        };
        let stopped = |s: &Session| s.shared.stopped.load(SeqCst);
        clocks(&mut audio, &[0xFC]);
        assert!(!stopped(&session), "its own clock: another's Stop is nothing to it");
        session.set_clock_source(ClockSource::MidiClock);
        clocks(&mut audio, &[0xFA, 0xF8]);
        assert!(!stopped(&session));
        clocks(&mut audio, &[0xFC]);
        assert!(stopped(&session));
        session.service().unwrap();
        clocks(&mut audio, &[0xF8]);
        assert!(!stopped(&session), "taken once");
        clocks(&mut audio, &[0xFC, 0xFB]);
        assert!(!stopped(&session), "it plays on before the tick");
    }

    // input.aftertouch channel: key pressure folds into its channel's, the highest key's, sent only on change
    // (foldPressure).
    #[test]
    fn key_pressure_folds_into_channel_pressure() {
        let (mut keys, mut sent) = ([[0u8; 128]; 16], [0u8; 16]);
        let mut fold = |e: Event| {
            let mut e = e;
            let kept = SessionAudio::fold_pressure(&mut keys, &mut sent, &mut e);
            (kept, e.0)
        };
        let channel = |value| Event::pressure(0, 0, 3, -1, value).0;
        let (kept, e) = fold(Event::midi(0xa3, 60, 100, 0));
        assert!(kept);
        assert_eq!(e, channel(100));
        assert!(!fold(Event::midi(0xa3, 62, 50, 0)).0, "below the highest key: nothing to send");
        let off = Event::midi(0x83, 60, 0, 0);
        assert_eq!(fold(off), (true, off.0), "a note's end clears its key and passes");
        assert_eq!(fold(Event::pressure(7, 0, 3, 62, 50)).1, Event::pressure(7, 0, 3, -1, 50).0);
        let note_off = Event::note(false, 62, 0.0, 0, 3, 0);
        assert!(fold(note_off).0);
        assert_eq!(fold(Event::midi(0xa3, 62, 0, 0)).1, channel(0), "every key released: the channel goes to 0 again");
        let whole = Event::pressure(0, 0, 3, -1, 90);
        assert_eq!(fold(whole), (true, whole.0), "channel pressure passes as it is");
        // A note's end clears its key: a MIDI note off, a note on at velocity 0, or a CLAP note off or choke.
        for end in [Event::midi(0x83, 60, 0, 0), Event::midi(0x93, 60, 0, 0), Event::note(false, 60, 0.0, 0, 3, 0)] {
            assert!(fold(Event::midi(0xa3, 60, 100, 0)).0);
            assert!(!fold(Event::midi(0xa3, 62, 40, 0)).0);
            assert!(fold(end).0);
            assert_eq!(fold(Event::midi(0xa3, 62, 41, 0)).1, channel(41), "the ended key no longer counts");
            assert_eq!(fold(Event::midi(0xa3, 62, 0, 0)).1, channel(0));
        }
        // An expression's value to 0..127, rounded as lround does.
        assert!(!fold(Event::pressure(0, 0, 3, 5, 0)).0);
        let mut half = Event::pressure(0, 0, 3, 5, 0);
        half.set_f64(32, 0.5);
        assert_eq!(fold(half).1, channel(64));
        for hostile in
            [Event::pressure(0, 0, 99, 60, 10), Event::pressure(0, 0, -5, 60, 10), Event::pressure(0, 0, 3, 300, 10), Event::note(false, -1, 0.0, 0, 40, 0)]
        {
            assert!(fold(hostile).0);
        }
    }

    // process() folds the merged events in place when the Performance says channel: a dropped one leaves no gap.
    #[test]
    fn process_folds_key_pressure_in_channel_mode() {
        let mut session = Session::new(48000.0, 64).unwrap();
        let mut audio = session.take_audio().unwrap();
        session.set_poly_aftertouch(false);
        for (key, value) in [(60, 100), (62, 50), (60, 30)] {
            assert!(session.enqueue(&Event::midi(0xa0, key, value, 0), BUILT_IN_SOURCE));
        }
        block(&mut audio);
        let at = |audio: &SessionAudio, i: usize| audio.merged.get(i).map(|e| e.0);
        assert_eq!(at(&audio, 0), Some(Event::pressure(0, 0, 0, -1, 100).0));
        assert_eq!(at(&audio, 1), Some(Event::pressure(0, 0, 0, -1, 50).0), "the second, folded to nothing to send, is gone");
        // Poly (the default) passes key pressure as it came.
        session.set_poly_aftertouch(true);
        assert!(session.enqueue(&Event::midi(0xa0, 61, 20, 0), BUILT_IN_SOURCE));
        block(&mut audio);
        assert_eq!(at(&audio, 0), Some(Event::midi(0xa0, 61, 20, 0).0));
    }

    // Issue #592: process() takes the tempo the control thread set, at once or as a ramp.
    #[test]
    fn process_takes_tempo_changes() {
        let mut session = Session::new(48000.0, 64).unwrap();
        let mut audio = session.take_audio().unwrap();
        session.set_tempo(90.0).unwrap();
        block(&mut audio);
        assert_eq!(session.transport_state().tempo, 90.0);
        session.ramp_tempo(180.0, 1.0, TempoCurve::Linear).unwrap();
        block(&mut audio);
        block(&mut audio);
        let gliding = session.transport_state().tempo;
        assert!(gliding > 90.0 && gliding < 180.0, "{gliding}");
        session.set_tempo(60.0).unwrap();
        block(&mut audio);
        assert_eq!(session.transport_state().tempo, 60.0);
    }

    // AudioEngine::prepare calls audioStarted before the first stream block (AudioEngine.cpp:818).
    #[test]
    fn first_stream_start_skips_lateness_across_handoff() {
        let mut session = Session::new(48000.0, 64).unwrap();
        session.shared.timing.block_times(100, 200, 100); // a block before the stream handoff
        let mut audio = session.take_audio().unwrap();
        block(&mut audio);
        let (_, lateness) = session.shared.timing.read(false);
        assert_eq!(lateness.steady.count() + lateness.startup.count(), 0, "the handoff gap is not a late callback");
    }

    // session.cpp:667-670: a node still ringing out gets an instance, but no open-Performance node name.
    #[test]
    fn ringing_out_node_has_no_descriptor_name() -> Result<(), String> {
        let Some(plugin) = std::env::var("OSCAIRN_TEST_MEMORY").ok().filter(|p| !p.is_empty()) else {
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let node = session.add("old", &plugin, "org.kick.test.memory")?;
        session.nodes.remove(&node);
        session.performance.leaving.insert(node);
        let report = session.engine_timing(false);
        let instance = report.instances.iter().find(|instance| instance.in_use).ok_or("no ringing-out instance")?;
        assert!(instance.nodes.is_empty());
        Ok(())
    }

    // App eviction notices stay pending until openPerformance publishes them (performance.cpp:1448);
    // sessionStatus reads only the published notices (session.cpp:593), and a failed load discards them.
    #[test]
    fn app_notices_stay_pending_until_the_open_publishes_them() -> Result<(), String> {
        let mut session = Session::new(48_000.0, 64)?;
        session.performance.notices.push("opened".into());
        session.performance.app_notices.push("pending".into());
        assert_eq!(session.session_status().notices, vec!["opened".to_owned()]);
        let root = std::env::temp_dir().join(format!("oscairn-app-notices-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        session.save_performance(&root.to_string_lossy())?;
        session.performance.app_notices.push("pending".into());
        session.load_performance(&root.to_string_lossy(), false)?;
        assert!(session.session_status().notices.contains(&"pending".to_owned()));
        session.performance.app_notices.push("stale".into());
        assert!(session.load_performance(&root.join("missing").to_string_lossy(), false).is_err());
        assert!(session.performance.app_notices.is_empty(), "a failed load published a stale app notice");
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn a_cpu_budget_sets_the_shared_voice_budget() {
        // budget.cpp's measure: a profile's CPU budget (a device's) is the share of each block the notes may take, as the
        // C++ gives the graph; without one the load guard's -1. A budget set used to leave the graph with none, guard off.
        let mut session = Session::new(48_000.0, 128).unwrap();
        let mut audio = session.take_audio().unwrap();
        session.service().unwrap();
        assert_eq!(session.graph.voice_budget(), -1.0, "with no budget, the load guard");
        session.set_budget(Budget { cpu: 0.75, ..Budget::default() }).unwrap();
        let (mut left, mut right) = ([0.0f32; 128], [0.0f32; 128]);
        assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 128));
        session.service().unwrap();
        assert!((session.graph.voice_budget() - 2000.0).abs() < 1e-3, "0.75 of a 128-frame block at 48 kHz: {}", session.graph.voice_budget());
        assert!(session.load_guard());
    }

    #[test]
    fn paused_block_leaves_transport_and_frames_untouched() {
        let mut session = Session::new(48_000.0, 64).unwrap();
        let mut audio = session.take_audio().unwrap();
        session.set_playing(true);
        let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
        let outs = [left.as_mut_ptr(), right.as_mut_ptr()];
        for _ in 0..2 {
            assert!(audio.process(&outs, 64));
        }
        let beat = audio.transport.current().song_pos_beats;
        let frames = session.shared.frames_processed.load(Relaxed);
        let hold = PauseHold::new(session.shared.clone());
        let rendered = audio.process(&outs, 64);
        drop(hold);
        assert!(rendered);
        assert_eq!(audio.transport.current().song_pos_beats, beat, "a paused block advanced the transport");
        assert_eq!(session.shared.frames_processed.load(Relaxed), frames, "a paused block advanced the frame counter");
    }

    // #986: while an install job holds the audio paused, a block is silent and moves nothing on; it plays again after.
    #[test]
    fn an_install_pause_silences_blocks_until_it_ends() {
        let mut session = Session::new(48_000.0, 64).unwrap();
        let mut audio = session.take_audio().unwrap();
        session.set_playing(true);
        let (mut left, mut right) = ([0.0f32; 64], [0.0f32; 64]);
        let outs = [left.as_mut_ptr(), right.as_mut_ptr()];
        assert!(audio.process(&outs, 64));
        let frames = session.shared.frames_processed.load(Relaxed);
        let pause = InstallPause::new(session.shared.clone());
        assert!(session.install_audio_paused());
        left.fill(1.0);
        let outs = [left.as_mut_ptr(), right.as_mut_ptr()];
        assert!(audio.process(&outs, 64));
        assert!(left.iter().all(|x| *x == 0.0), "a paused block is silent");
        assert_eq!(session.shared.frames_processed.load(Relaxed), frames, "a paused block advanced the frame counter");
        drop(pause);
        assert!(!session.install_audio_paused());
        assert!(audio.process(&outs, 64));
        assert!(session.shared.frames_processed.load(Relaxed) > frames, "the audio plays again");
    }

    /// A block that panics part-way leaves its outputs silent and sends no MIDI, not what was there before (as the hosts call it).
    #[test]
    fn a_failed_block_is_silent() {
        let mut session = Session::new(48_000.0, 256).unwrap();
        let mut audio = session.take_audio().unwrap();
        let (mut left, mut right) = ([0.5f32; 256], [0.5f32; 256]);
        let outs = [left.as_mut_ptr(), right.as_mut_ptr()];
        PANIC_IN_BLOCK.set(true);
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| audio.process(&outs, 256))).unwrap_err();
        audio.fail_block(&outs, 256);
        assert!(left.iter().chain(&right).all(|&x| x == 0.0), "its outputs are silent");
        assert!(audio.midi_output().is_empty(), "with no MIDI out");
        assert!(session.shared.panic.load(Relaxed) && session.shared.all_off.load(Relaxed), "the next block releases every note");
        assert!(audio.process(&outs, 256), "and plays on");
        assert!(!session.shared.panic.load(Relaxed), "once");
    }

    /// #1017: disabling hardware input port 0 when a wire from port 0 is soloed re-syncs remaining wires so they unmute.
    #[test]
    fn disabling_hardware_input_unmutes_other_wires_when_a_port_0_wire_was_soloed() {
        use oscairn_engine_core::graph::Port;
        let mut session = Session::with_layout(
            48_000.0,
            64,
            vec![Port { id: 0, channels: 2 }, Port { id: 1, channels: 2 }],
            vec![Port { id: 0, channels: 2 }],
        )
        .unwrap();
        let mut hw = Wire { kind: WireKind::Audio, from: GRAPH_INPUT, to: GRAPH_OUTPUT, from_port: 0, to_port: 0, solo: true, ..Wire::default() };
        hw.channels = vec![(0, 0), (1, 1)];
        session.connect_wire(hw).unwrap();
        let mut usb = Wire { kind: WireKind::Audio, from: GRAPH_INPUT, to: GRAPH_OUTPUT, from_port: 1, to_port: 0, ..Wire::default() };
        usb.channels = vec![(0, 0), (1, 1)];
        session.connect_wire(usb).unwrap();
        session.commit().unwrap();

        let mut audio = session.take_audio().unwrap();
        let zeros = [0.0f32; 64];
        let tone = [0.5f32; 64];
        let (mut out_l, mut out_r) = ([0.0f32; 64], [0.0f32; 64]);
        let outs = [out_l.as_mut_ptr(), out_r.as_mut_ptr()];
        for _ in 0..10 {
            audio.process_with(&[zeros.as_ptr(), zeros.as_ptr(), tone.as_ptr(), tone.as_ptr()], &outs, 64, &[], &[], &[]);
        }
        assert!(out_l.iter().all(|&x| x.abs() < 1e-6), "port-1 wire is muted while port-0 wire is soloed");

        // Turning hardware input Off removes the soloed port-0 wire and must re-compile wires so port-1 plays.
        session.set_hardware_audio_input(0).unwrap();
        for _ in 0..20 {
            audio.process_with(&[tone.as_ptr(), tone.as_ptr()], &outs, 64, &[], &[], &[]);
        }
        assert!((out_l[63] - 0.5).abs() < 1e-4, "port-1 wire unmuted after soloed port-0 wire removed, got {}", out_l[63]);
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Host callbacks and environment configuration registered on `Session` (`core/control/include/oscairn/session.h`):
//! audio device selection (`AudioHost`), MIDI controller port selection (`ControllerHost`), panel lamps (`LampHost`),
//! bundled plugin search paths (`set_bundled_plugins`), worker placement policy
//! (`set_placement_policy`), and sample rate changes (`sample_rate` / `set_sample_rate`).

use super::{ChainPlace, InputKind, PartInput, Session};
use oscairn_engine_core::graph::Port;
pub use oscairn_engine_core::{PlacementMode, PlacementPolicy};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Release;
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

/// One audio device offered by the host (`Control::AudioDevice`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioDevice {
    pub name: String,
    pub sample_rates: Vec<f64>,
    pub buffer_sizes: Vec<u32>,
}

/// The host's audio devices and active choice (`Control::AudioDevices`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioDevices {
    pub outputs: Vec<AudioDevice>,
    pub inputs: Vec<AudioDevice>,
    pub output: String,
    pub input: String,
    pub sample_rate: f64,
    pub buffer_size: u32,
    pub source: String,
    pub notice: String,
    pub fixed: bool,
}

/// Requested audio device change (`Control::AudioSetting`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioSetting {
    pub output: Option<String>,
    pub input: Option<String>,
    pub sample_rate: Option<f64>,
    pub buffer_size: Option<u32>,
}

/// Why a host's callback did not do it, distinguishing `-32602` (`Invalid`, the C++'s `std::invalid_argument`) from `-32005`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    Invalid(String),
    Failed(String),
}
impl From<String> for HostError {
    fn from(message: String) -> Self {
        HostError::Failed(message)
    }
}
impl From<&str> for HostError {
    fn from(message: &str) -> Self {
        HostError::Failed(message.into())
    }
}
impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (HostError::Invalid(message) | HostError::Failed(message)) = self;
        f.write_str(message)
    }
}

/// Host callback backing `audio.devices` and `audio.set` (`Session::setAudioHost`).
pub trait AudioHost: Send {
    fn devices(&mut self) -> Result<AudioDevices, HostError>;
    fn set(&mut self, setting: &AudioSetting) -> Result<AudioDevices, HostError>;
}

/// A controller profile attached to a MIDI port (`Control::ControllerProfile`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControllerProfile {
    pub id: String,
    pub name: String,
}

/// One external MIDI port reported by the host (`Control::MidiPort`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiPort {
    pub name: String,
    pub profiles: Vec<ControllerProfile>,
    pub automatic: bool,
    pub chosen: Vec<String>,
    pub playing: Vec<String>,
    pub use_kind: String,
    pub ignored: bool,
}

impl Default for MidiPort {
    fn default() -> Self {
        Self { name: String::new(), profiles: Vec::new(), automatic: true, chosen: Vec::new(), playing: Vec::new(), use_kind: String::new(), ignored: false }
    }
}

/// Host callback backing `controllers.inputs`, `controllers.choose`, and `controllers.ignore` (`Session::setControllerHost`).
pub trait ControllerHost: Send {
    fn list(&mut self) -> Result<Vec<MidiPort>, HostError>;
    fn choose(&mut self, input: &str, profiles: Option<&[String]>) -> Result<Vec<MidiPort>, HostError>;
    fn ignore(&mut self, input: &str, ignored: bool) -> Result<Vec<MidiPort>, HostError>;
}

/// A single panel lamp update (`Control::Lamp`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lamp {
    pub control: String,
    pub number: Option<u16>,
    pub on: bool,
    pub level: Option<u8>,
    pub color: Option<[u8; 3]>,
}

/// Result of applying panel lamps (`Control::Lamps`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lamps {
    pub supported: bool,
    pub sent: u32,
    pub unknown: Vec<String>,
}

/// Host callback backing `panel.lamps` (`Session::setLampHost`).
pub trait LampHost: Send {
    fn set_lamps(&mut self, lamps: &[Lamp]) -> Result<Lamps, String>;
}

impl<F: FnMut(&[Lamp]) -> Result<Lamps, String> + Send> LampHost for F {
    fn set_lamps(&mut self, lamps: &[Lamp]) -> Result<Lamps, String> {
        self(lamps)
    }
}

#[derive(Default)]
pub(super) struct Hosts {
    pub audio: Option<Box<dyn AudioHost>>,
    pub controller: Option<Box<dyn ControllerHost>>,
    pub lamp: Option<Box<dyn LampHost>>,
    pub bundled_plugins: Vec<PathBuf>,
}


#[cfg(test)]
thread_local! {
    /// The bundled folders read on this thread, for the tests that a read reads them only when it must.
    pub(in crate::session) static BUNDLED_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The plugin binaries loaded on this thread to read their IDs.
    pub(in crate::session) static BINARIES_LOADED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Finds a bundled plugin binary matching `format` and `id` under `roots`, returning `(path, version, name)` from its
/// mtime-cached CLAP descriptor (`plugin_descriptors`).
pub(in crate::session) fn bundled_plugin_descriptor_in(roots: &[PathBuf], format: &str, id: &str) -> Option<(PathBuf, String, String)> {
    #[cfg(test)]
    BUNDLED_READS.with(|n| n.set(n.get() + 1));
    if roots.is_empty() || format != "clap" || id.is_empty() {
        return None;
    }
    let valid: Vec<PathBuf> = roots.iter().filter(|p| !p.as_os_str().is_empty()).cloned().collect();
    if valid.is_empty() {
        return None;
    }
    oscairn_clap_host::discovery::find_binaries(&valid, ".clap")
        .into_iter()
        .find_map(|binary| plugin_descriptors(&binary).into_iter().find(|(d, _, _)| d == id).map(|(_, version, name)| (binary, version, name)))
}

/// Finds a bundled plugin binary matching `format` and `id` under `roots` (`bundledPlugin` in `performance.cpp`).
pub(in crate::session) fn bundled_plugin_in(roots: &[PathBuf], format: &str, id: &str) -> Option<PathBuf> {
    bundled_plugin_descriptor_in(roots, format, id).map(|(path, _, _)| path)
}

/// Finds a bundled plugin binary matching `format`, `id`, and exact `version` under `roots` (#1026).
pub(in crate::session) fn bundled_plugin_version_in(roots: &[PathBuf], format: &str, id: &str, version: &str) -> Option<PathBuf> {
    bundled_plugin_descriptor_in(roots, format, id).filter(|(_, v, _)| v == version).map(|(path, _, _)| path)
}

/// The `(id, version, name)` descriptors of the plugins in `binary`, loaded only when the binary is new or written since.
pub(in crate::session) fn plugin_descriptors(binary: &Path) -> Vec<(String, String, String)> {
    type Read = BTreeMap<PathBuf, (Option<SystemTime>, Vec<(String, String, String)>)>;
    static READ: Mutex<Read> = Mutex::new(BTreeMap::new());
    let written = super::performance::newest(binary);
    if let Some((_, list)) = READ.lock().unwrap_or_else(PoisonError::into_inner).get(binary).filter(|(at, _)| written.is_some() && *at == written) {
        return list.clone();
    }
    #[cfg(test)]
    BINARIES_LOADED.with(|n| n.set(n.get() + 1));
    let scan = oscairn_clap_host::discovery::inspect(binary, false, None);
    let list: Vec<(String, String, String)> = scan.plugins.into_iter().map(|d| (d.id, d.version, d.name)).collect();
    if scan.failures.is_empty() {
        READ.lock().unwrap_or_else(PoisonError::into_inner).insert(binary.to_path_buf(), (written, list.clone()));
    }
    list
}

impl Session {
    /// The startup Performance (AudioEngine's) from the plugins in `plugins`, on an audio layout whose ports are named: a
    /// Synth part with the synth, and a Sequencer part whose step sequencer plays the synth, with undo starting there.
    /// The step sequencer is moving to a repository of its own (#441): without it there is no Sequencer part.
    pub fn startup(rate: f64, frames: u32, inputs: Vec<Port>, outputs: Vec<Port>, input_names: Vec<String>, output_names: Vec<String>, plugins: &Path) -> Result<Session, String> {
        let mut session = Session::with_layout_named(rate, frames, inputs, outputs, input_names, output_names)?;
        session.set_bundled_plugins(vec![plugins.to_owned()]);
        let file = |name: &str| plugins.join(name).to_string_lossy().into_owned();
        let seq_file = file("oscairn-step-sequencer.clap");
        let seq = if Path::new(&seq_file).exists() { Some(session.add("sequencer", &seq_file, "")?) } else { None };
        let synth = session.add("synth", &file("oscairn-basic-synth.clap"), "")?;
        let synth_part = session.add_part("Synth", PartInput::default(), None)?;
        session.insert_into_part(synth_part, 0, synth, ChainPlace::default())?;
        if let Some(seq) = seq {
            let groovebox = session.add_part("Sequencer", PartInput { kind: InputKind::None, ..PartInput::default() }, None)?;
            session.insert_into_part(groovebox, 0, seq, ChainPlace::default())?;
            session.connect_notes(seq, synth)?;
        }
        session.commit()?;
        session.clear_history();
        Ok(session)
    }

    /// Current sample rate in Hz (`Session::sampleRate`).
    pub fn sample_rate(&self) -> f64 {
        self.rate
    }

    /// Changes the session sample rate (`Session::setSampleRate`): lets go of what was prepared or kept warm at the old
    /// rate, moves the recorder and transport to the new one, and reconfigures every loaded plugin host while the graph
    /// holds the audio thread.
    pub fn set_sample_rate(&mut self, rate: f64) -> Result<(), String> {
        if !rate.is_finite() || rate <= 0.0 {
            return Err("A sample rate must be positive".into());
        }
        if rate == self.rate {
            return Ok(());
        }
        let _hold = super::PauseHold::new(self.shared.clone());
        // Loaded at the old rate and not playing: let go, loaded again when asked for.
        self.performance.prepared = None;
        self.performance.prepared_opportunistic = false;
        self.performance.prepared_more.clear();
        self.performance.warm.clear();
        self.recording.recorder.set_sample_rate(rate);
        self.rate = rate;
        self.shared.rate.store(rate, Release);
        if let Some(audio) = self.audio.as_mut() {
            audio.transport.set_sample_rate(rate);
        }
        self.graph.set_sample_rate(rate)
    }

    /// Offline rendering, as a DAW's bounce (RFC 0047, #301), or real time again: every plugin is told and activated again in
    /// that mode, voices cut; offline no note gives way to the load and no block is given up for time.
    pub fn set_offline(&mut self, offline: bool) -> Result<(), String> {
        if offline == self.graph.offline() {
            return Ok(());
        }
        let _hold = super::PauseHold::new(self.shared.clone());
        // Loaded for the other mode and not playing, as at a new sample rate.
        self.performance.prepared = None;
        self.performance.prepared_opportunistic = false;
        self.performance.prepared_more.clear();
        self.performance.warm.clear();
        let told = self.graph.set_offline(offline);
        self.guard_load();
        told
    }

    /// Sets the bundled plugin directories searched when a plugin is not in the user store (`Session::setBundledPlugins`).
    pub fn set_bundled_plugins(&mut self, paths: Vec<PathBuf>) {
        self.hosts.bundled_plugins = paths;
    }

    /// The bundled plugin directories currently configured.
    pub fn bundled_plugins(&self) -> &[PathBuf] {
        &self.hosts.bundled_plugins
    }

    pub(in crate::session) fn bundled_plugin(&self, format: &str, id: &str) -> Option<PathBuf> {
        bundled_plugin_in(&self.hosts.bundled_plugins, format, id)
    }

    /// Installs or clears the audio device host (`Session::setAudioHost`).
    pub fn set_audio_host(&mut self, host: Option<Box<dyn AudioHost>>) {
        self.hosts.audio = host;
    }

    /// Lists audio devices via the installed `AudioHost`, or returns the C++ `-32005` message when unset.
    pub fn audio_devices(&mut self) -> Result<AudioDevices, HostError> {
        match self.hosts.audio.as_mut() {
            Some(host) => host.devices(),
            None => Err("This engine has no audio device to choose".into()),
        }
    }

    /// Applies an audio device change via the installed `AudioHost`, or returns the C++ `-32005` message when unset.
    pub fn set_audio(&mut self, setting: &AudioSetting) -> Result<AudioDevices, HostError> {
        match self.hosts.audio.as_mut() {
            Some(host) => host.set(setting),
            None => Err("This engine has no audio device to choose".into()),
        }
    }

    /// Installs or clears the MIDI controller port host (`Session::setControllerHost`).
    pub fn set_controller_host(&mut self, host: Option<Box<dyn ControllerHost>>) {
        self.hosts.controller = host;
    }

    /// Lists MIDI controller ports via the installed `ControllerHost`.
    pub fn midi_ports(&mut self) -> Result<Vec<MidiPort>, HostError> {
        match self.hosts.controller.as_mut() {
            Some(host) => host.list(),
            None => Err("This engine has no MIDI controllers to choose".into()),
        }
    }

    /// Chooses profiles (or automatic when `profiles` is `None`) for a MIDI input via `ControllerHost`.
    pub fn choose_midi_port(&mut self, input: &str, profiles: Option<&[String]>) -> Result<Vec<MidiPort>, HostError> {
        match self.hosts.controller.as_mut() {
            Some(host) => host.choose(input, profiles),
            None => Err("This engine has no MIDI controllers to choose".into()),
        }
    }

    /// Ignores or un-ignores a MIDI input via `ControllerHost`.
    pub fn ignore_midi_port(&mut self, input: &str, ignored: bool) -> Result<Vec<MidiPort>, HostError> {
        match self.hosts.controller.as_mut() {
            Some(host) => host.ignore(input, ignored),
            None => Err("This engine has no MIDI controllers to choose".into()),
        }
    }

    /// Installs or clears the panel lamp host (`Session::setLampHost`).
    pub fn set_lamp_host(&mut self, host: Option<Box<dyn LampHost>>) {
        self.hosts.lamp = host;
    }

    /// Applies panel lamps via the installed `LampHost`, returning `supported: false` when unset.
    pub fn set_lamps(&mut self, lamps: &[Lamp]) -> Result<Lamps, String> {
        match self.hosts.lamp.as_mut() {
            Some(host) => host.set_lamps(lamps),
            None => Ok(Lamps::default()),
        }
    }

    /// The process's worker placement policy (`placementPolicy()`), every load's: the graph's, a pool's further instances'.
    pub fn placement_policy(&self) -> PlacementPolicy {
        oscairn_engine_core::placement_policy()
    }

    /// Updates the process's worker placement policy (`setPlacementPolicy()`).
    pub fn set_placement_policy(&mut self, policy: PlacementPolicy) {
        oscairn_engine_core::set_placement_policy(policy);
    }
}

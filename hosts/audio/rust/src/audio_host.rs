// SPDX-License-Identifier: AGPL-3.0-or-later
//! `AudioEngine.{h,cpp}` on the Rust Session (RFC 0049): the audio device, its callback, the MIDI ports and the external
//! controllers, Rust calling Rust.
//!
//! The threads: the control thread owns the `AudioEngine` and the Session; the device's callback (`callback`) the Session's
//! audio half; the system's MIDI threads hand messages to both; one thread sends MIDI out.
//!
//! The Session `make` gives has what is the shell's (hosts/engine/rust): a device profile's budget and capture, plugin sound
//! assets, web repositories and preinstalled packages. Of the profile this takes its control groups.

mod callback;
mod devices;
mod midi;
mod readers;
#[cfg(feature = "usb-gadget")]
mod usb;
#[cfg(not(feature = "usb-gadget"))]
#[path = "audio_host/usb/none.rs"]
mod usb;

pub use callback::contain_callback_panics;
pub use devices::Backend;

use crate::channel_map::{AudioConfiguration, AudioLayout, ChannelMap, ChannelMapError};
use crate::control_loop::ControlLoop;
use crate::controller_ports::{self as ports, ControllerPorts};
use crate::controller_surfaces::{ControllerSurfaces, Key};
use crate::session_surfaces::OnSession;
use crate::{device_selection as selection, profile};
use callback::Player;
use devices::Devices;
use midi::Midi;
use oscairn_control::session::{self as control, HostError};
use oscairn_control::Session;
use oscairn_engine_core::device_thread::set_worker_service_interval;
use readers::{Moves, Readers};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// `AudioEngine::maxFrames`: a longer callback is played in blocks of this.
pub const MAX_FRAMES: u32 = 512;

type Shared<T> = Arc<Mutex<T>>;
fn lock<T>(shared: &Shared<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct AudioEngine {
    session: Session,
    player: Arc<Player>,
    /// The control thread's, shared with the Session's `AudioHost`, which that thread calls too: never held over a Session call.
    devices: Shared<Devices>,
    controllers: Arc<ControllerPorts>,
    midi: Midi,
    midi_ports: bool, // none with --audio null, so a test neither hears nor plays a real port
    midi_generation: u64,
    moves: Moves,
    readers: Option<Readers>, // none until the rest is made
    surfaces: ControllerSurfaces,
    surface_outputs: BTreeMap<Key, Vec<usize>>, // each Mackie port's MIDI outputs, by their place in `midi`
    controller_changes: Option<u64>, // those the Session has
    control_loop: Arc<ControlLoop>,
    failure: String, // the last one said
}

impl AudioEngine {
    /// The device `config` asks for opened (from `backend`; none: the system's, or `--audio null`'s), and the Session `make`
    /// gives for its rate, the longest block and the channel layout, playing on it. `profile` is the device's, read by the shell
    /// whole (hosts/common): this crate's reader takes only a controller's controls.
    pub fn new(mut config: AudioConfiguration, profile: Option<&profile::Profile>, backend: Option<Backend>, make: impl FnOnce(f64, u32, &AudioLayout) -> Result<Session, String>) -> Result<Self, String> {
        // Before a device opens: a bad controller's file, and what this build does not read.
        let files: Vec<String> = config.controllers.iter().map(|file| file.to_string_lossy().into_owned()).collect();
        let controllers = Arc::new(ControllerPorts::new(&files).map_err(|e| e.0)?);
        if cfg!(not(feature = "usb-gadget")) && !config.usb_audio.is_empty() {
            eprintln!("oscairn: no USB audio from a computer: this build has no USB device mode (OSCAIRN_USB_GADGET is off)");
            config.usb_audio.clear();
        }
        if cfg!(not(feature = "usb-gadget")) && !config.usb_audio_out.is_empty() {
            eprintln!("oscairn: no USB audio to a computer: this build has no USB device mode (OSCAIRN_USB_GADGET is off)");
            config.usb_audio_out.clear();
        }
        let map = ChannelMap::new(config.clone(), MAX_FRAMES).map_err(|e| match e {
            ChannelMapError::Configuration(e) => e.message(),
            ChannelMapError::ZeroMaxFrames | ChannelMapError::TooLarge => "Invalid audio channel map",
        })?;
        readers::check(&config)?;
        let player = Arc::new(Player::new(map));
        let midi_ports = !config.null_device;
        let mut devices = Devices::open(config.clone(), backend, player.clone())?;
        let layout = devices.layout();

        let mut session = make(devices.rate(), MAX_FRAMES, &layout)?;
        let audio = session.take_audio().ok_or("the Session has no audio half")?;
        if !player.set_session(Some(audio)) {
            return Err("the audio device plays before it was started".into());
        }
        player.shared.usb_level.set(session.usb_level());
        session.set_usb_output_present(player.usb_out.is_some());
        player.shared.set_usb_output(session.usb_output(), session.output_channels());
        player.shared.set_output_mode(session.output_mode());
        if let Some(profile) = profile {
            session.set_controllers(profile::control_groups(profile).into_iter().map(group).collect(), Vec::new())?;
            eprintln!("oscairn: control groups from the profile {}, until an app sends its own", config.profile);
        }
        let surfaces = ControllerSurfaces::default();
        let raw = matches!(devices.backend, Backend::System(_)) && midi_ports;
        let midi = Midi::new(player.shared.clone(), session.controller_midi_input(), surfaces.input(), readers::keyboard_inputs(&config), raw)?;
        devices.start().map_err(|e| format!("the audio device did not start: {e}"))?;
        devices.settle(&mut session);
        session.open_link();
        let midi_generation = if midi_ports { devices.backend.midi_generation() } else { 0 };
        let devices = Arc::new(Mutex::new(devices));

        let control_loop = Arc::new(ControlLoop::new());
        let waker = control_loop.clone();
        session.set_controller_wake(move || waker.wake()); // RFC 0011's instant controls
        session.set_audio_host(Some(Box::new(DeviceHost(devices.clone()))));
        session.set_controller_host(Some(Box::new(PortHost(controllers.clone()))));
        // RFC 0045: on an instrument each worker is serviced at most every 20 ms of the 5 ms ticks.
        if std::env::var_os("OSCAIRN_RELIABILITY").is_some_and(|level| level == "instrument" || level == "pass-through") {
            set_worker_service_interval(20);
        }
        let mut engine = AudioEngine {
            session,
            player,
            devices,
            controllers,
            midi,
            midi_ports,
            midi_generation,
            moves: Moves::new(control_loop.clone()),
            readers: None,
            surfaces,
            surface_outputs: BTreeMap::new(),
            controller_changes: None,
            control_loop,
            failure: String::new(),
        };
        engine.open_midi();
        engine.readers = Some(Readers::open(&config, &engine.moves, &mut engine.session, engine.midi.keyboard())?);
        engine.service();
        Ok(engine)
    }

    /// Wakes `run`, from any thread but the callback.
    pub fn control_loop(&self) -> Arc<ControlLoop> {
        self.control_loop.clone()
    }

    /// Something done with the Session, as a client's requests; what it asked of the audio device takes effect after it.
    pub fn with_session<T>(&mut self, work: impl FnOnce(&mut Session) -> T) -> T {
        let done = work(&mut self.session);
        lock(&self.devices).settle(&mut self.session);
        done
    }

    /// The control thread's loop until `done`: the controls played as soon as they move, `service` every 5 ms, and `each`
    /// after either (the control socket's requests).
    pub fn run(&mut self, done: impl FnMut() -> bool, each: impl FnMut(&mut Self)) {
        let control_loop = self.control_loop.clone();
        let state = RefCell::new((self, each));
        let turn = |work: fn(&mut Self)| {
            let (engine, each) = &mut *state.borrow_mut();
            work(engine);
            each(engine);
        };
        control_loop.run(done, Duration::from_millis(5), || turn(Self::play_controls), || turn(Self::tick));
    }

    fn play_controls(&mut self) {
        self.moves.play(&mut self.session);
        self.session.take_controller_midi();
    }

    fn tick(&mut self) {
        self.service();
        oscairn_engine_core::run_window_events(-1, 0); // the window of a plugin placed in this process; a worker runs its own
    }

    /// `AudioEngine::service`, each tick: the device, the Session's own work, the MIDI ports, the status and the controllers.
    pub fn service(&mut self) {
        {
            let mut devices = lock(&self.devices);
            devices.service();
            devices.settle(&mut self.session);
        }
        if let Some(at) = callback::callback_panic() {
            let level = if std::env::var_os("OSCAIRN_LOG_DIR").is_some() { "<3>" } else { "" }; // an error to the log reader (RFC 0038)
            eprintln!("{level}oscairn: an internal error in the audio callback at {at}: its block is silent and every note was let go; it plays on");
        }
        self.moves.play(&mut self.session);
        let worked = self.session.service();
        self.contained(worked);
        let _ = self.session.set_lamps(&[]); // none asked for: those the panel's link lost are sent again
        if self.midi_ports {
            let generation = lock(&self.devices).backend.midi_generation();
            if std::mem::replace(&mut self.midi_generation, generation) != generation || self.midi.raw_changed() {
                self.open_midi();
                self.bind_surfaces();
            }
        }
        let changes = self.controllers.changes();
        let mut status = lock(&self.devices).status();
        status.port_list = changes;
        self.session.set_host_audio(status);
        self.player.shared.usb_level.set(self.session.usb_level()); // #436, played where the device takes USB audio
        self.player.shared.set_usb_output(self.session.usb_output(), self.session.output_channels()); // #435
        self.player.shared.set_output_mode(self.session.output_mode()); // #1013
        // The inputs or a choice changed: the controllers they make are played.
        if self.controller_changes != Some(changes) {
            self.controller_changes = Some(changes);
            let applied = self.controllers.applied();
            self.session.set_host_ignored(applied.ignored);
            let port = |p: ports::ControllerPort| control::ControllerPort { input: p.input, device: p.device, port: p.port };
            let set = self.session.set_host_controllers(applied.groups.into_iter().map(group).collect(), applied.ports.into_iter().map(port).collect());
            self.contained(set);
            self.bind_surfaces();
        }
        let (midi, outputs) = (&self.midi, &self.surface_outputs);
        self.surfaces.service(&mut OnSession(&mut self.session), |port, bytes| outputs.get(port).into_iter().flatten().for_each(|&output| midi.send_to(output, bytes)));
    }

    /// The Mackie ports among the inputs and outputs open, their feedback begun again.
    fn bind_surfaces(&mut self) {
        let (mut sources, mut displays) = (BTreeMap::new(), BTreeMap::new());
        for surface in self.controllers.surfaces() {
            let key = Key::new(surface.device, surface.port);
            if let Some(&source) = self.midi.sources.get(surface.input) {
                sources.insert(source, key.clone());
            }
            displays.insert(key, surface.display);
        }
        self.surface_outputs.clear();
        for o in self.controllers.outputs(&self.midi.output_names) {
            self.surface_outputs.entry(Key::new(o.device, o.port)).or_default().push(o.output);
        }
        self.surfaces.bind(sources, displays, !self.surface_outputs.is_empty());
    }

    /// A tick's work that failed is said, once while it goes on failing alike; the next tick starts again.
    fn contained(&mut self, done: Result<(), String>) {
        if let Err(e) = done {
            if e != self.failure {
                eprintln!("oscairn: the engine's main-thread work failed, and goes on: {e}");
                self.failure = e;
            }
        }
    }

    fn open_midi(&mut self) {
        let ((inputs, again), outputs) = {
            let devices = lock(&self.devices);
            let backend = self.midi_ports.then_some(&devices.backend);
            (self.midi.open_inputs(backend), self.midi.open_outputs(backend))
        };
        self.controllers.set_inputs(inputs.iter().map(|input| input.name.clone()).collect());
        if !again.is_empty() {
            // Gone and back: what the device held when it was pulled out is let go, as for one that stays away.
            self.session.set_midi_inputs(inputs.iter().filter(|input| !again.contains(&input.source)).cloned().collect());
        }
        self.session.set_midi_inputs(inputs);
        self.session.set_midi_outputs(outputs);
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        if let Some(mut readers) = self.readers.take() {
            readers.close(&mut self.session);
        }
        self.session.clear_controller_wake();
        self.session.set_audio_host(None);
        self.session.set_controller_host(None);
        lock(&self.devices).close(); // the last callback has ended
        self.player.set_session(None); // the audio half goes before the Session
    }
}

/// `audio.devices` and `audio.set`.
struct DeviceHost(Shared<Devices>);

fn listed(d: selection::AudioDevices) -> control::AudioDevices {
    let devices = |list: Vec<selection::AudioDevice>| {
        list.into_iter().map(|d| control::AudioDevice { name: d.name, sample_rates: d.sample_rates, buffer_sizes: d.buffer_sizes }).collect()
    };
    control::AudioDevices {
        outputs: devices(d.outputs),
        inputs: devices(d.inputs),
        output: d.output,
        input: d.input,
        sample_rate: d.sample_rate,
        buffer_size: d.buffer_size,
        source: d.source,
        notice: d.notice,
        fixed: d.fixed,
    }
}

impl control::AudioHost for DeviceHost {
    fn devices(&mut self) -> Result<control::AudioDevices, HostError> {
        Ok(listed(lock(&self.0).list()))
    }
    fn set(&mut self, s: &control::AudioSetting) -> Result<control::AudioDevices, HostError> {
        let asked = selection::AudioSetting { output: s.output.clone(), input: s.input.clone(), sample_rate: s.sample_rate, buffer_size: s.buffer_size };
        lock(&self.0).set(&asked).map(listed)
    }
}

/// `controllers.inputs`, `controllers.choose` and `controllers.ignore` (RFC 0024).
struct PortHost(Arc<ControllerPorts>);

fn midi_ports(ports: Vec<ports::MidiPort>) -> Vec<control::MidiPort> {
    let port = |p: ports::MidiPort| control::MidiPort {
        name: p.name,
        profiles: p.profiles.into_iter().map(|p| control::ControllerProfile { id: p.id, name: p.name }).collect(),
        automatic: p.automatic,
        chosen: p.chosen,
        playing: p.playing,
        use_kind: p.use_,
        ignored: p.ignored,
    };
    ports.into_iter().map(port).collect()
}

fn refused(e: ports::ControllerPortsError) -> HostError {
    if e.1 { HostError::Invalid(e.0) } else { HostError::Failed(e.0) }
}

impl control::ControllerHost for PortHost {
    fn list(&mut self) -> Result<Vec<control::MidiPort>, HostError> {
        Ok(midi_ports(self.0.list()))
    }
    fn choose(&mut self, input: &str, profiles: Option<&[String]>) -> Result<Vec<control::MidiPort>, HostError> {
        self.0.choose(input, profiles.map(<[String]>::to_vec)).map(midi_ports).map_err(refused)
    }
    fn ignore(&mut self, input: &str, ignored: bool) -> Result<Vec<control::MidiPort>, HostError> {
        self.0.ignore(input, ignored).map(midi_ports).map_err(refused)
    }
}

/// The Session's value of the name a profile uses for it.
fn named<T: Copy + Default>(table: &[(&str, T)], name: &str) -> T {
    table.iter().find(|(n, _)| *n == name).map(|(_, value)| *value).unwrap_or_default()
}

/// A profile's control group as the Session has it.
fn group(g: profile::ControlGroup) -> control::ControlGroup {
    use profile::{BankKind, Encoding, MidiMessage, Role};
    let role = match g.role {
        Role::Notes => "notes",
        Role::Screen => "screen",
        Role::Assign => "assign",
        Role::Fixed => "fixed",
    };
    let bank = |bank| {
        let name = match bank {
            BankKind::Assign => "assign",
            BankKind::Filter => "filter",
            BankKind::AmpEG => "ampEG",
            BankKind::EQ => "eq",
            BankKind::Levels => "levels",
            BankKind::Effects => "effects",
        };
        control::bank_kind(name).unwrap_or_default()
    };
    let message = match g.midi.message {
        MidiMessage::CC => "cc",
        MidiMessage::Note => "note",
        MidiMessage::PitchBend => "pitchBend",
        MidiMessage::Pressure => "pressure",
    };
    let encoding = |encoding| {
        let name = match encoding {
            Encoding::Absolute => "absolute",
            Encoding::TwosComplement => "twosComplement",
            Encoding::BinaryOffset => "binaryOffset",
            Encoding::SignMagnitude => "signMagnitude",
            Encoding::Steps => "steps",
        };
        named(&control::ENCODINGS, name)
    };
    control::ControlGroup {
        role: named(&control::GROUP_ROLES, role),
        jump: g.jump,
        kind: g.kind,
        count: g.count,
        rows: g.rows.into_iter().map(|row| control::GroupRow { name: row.name, bank: bank(row.bank) }).collect(),
        modes: g.modes,
        scenes: g.scenes,
        paged: g.paged,
        switches: g.switches,
        panic: g.panic,
        functions: g.functions,
        follows: g.follows,
        rest: g.rest,
        midi: control::GroupMidi {
            device: g.midi.device,
            port: g.midi.port,
            channel: g.midi.channel,
            channels: g.midi.channels,
            message: named(&control::MIDI_MESSAGES, message),
            numbers: g.midi.numbers,
            encodings: g.midi.encodings.into_iter().map(encoding).collect(),
            steps: g.midi.steps,
            latch: g.midi.latch,
            feedback: g.midi.feedback,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every built-in profile's groups reach the Session's types by names it has: `named` would hide one it lacks.
    #[test]
    fn a_profiles_groups_convert_whole() {
        let mut groups = 0;
        for (id, text) in profile::BUILT_INS {
            // Each control by itself: read_profile takes only a controller's.
            let (root, mut whole) = profile::parse_header(text).expect(id);
            for control in root.get("controls").and_then(|c| c.as_array()).into_iter().flatten() {
                whole.controls.push(profile::parse_control(control).expect(id));
            }
            let read = profile::control_groups(&whole);
            // And with every flag the other way, as some no built-in profile sets.
            let other = read.iter().cloned().map(|mut g| {
                for flag in [&mut g.jump, &mut g.scenes, &mut g.paged, &mut g.switches, &mut g.panic, &mut g.midi.latch, &mut g.midi.feedback] {
                    *flag = !*flag;
                }
                g
            });
            for g in read.iter().cloned().chain(other) {
                let c = group(g.clone());
                assert_eq!(format!("{:?}", c.role), format!("{:?}", g.role), "{id}");
                assert_eq!(format!("{:?}", c.rows), format!("{:?}", g.rows), "{id}");
                assert_eq!(format!("{:?}", c.midi), format!("{:?}", g.midi), "{id}");
                let rest = |jump: bool, kind: &str, count: u32, scenes: bool, paged: bool, switches: bool, panic: bool| format!("{jump} {kind} {count} {scenes} {paged} {switches} {panic}");
                assert_eq!(rest(c.jump, &c.kind, c.count, c.scenes, c.paged, c.switches, c.panic), rest(g.jump, &g.kind, g.count, g.scenes, g.paged, g.switches, g.panic));
                assert_eq!((c.modes, c.functions, c.follows, format!("{:?}", c.rest)), (g.modes, g.functions, g.follows, format!("{:?}", g.rest)));
                groups += 1;
            }
        }
        assert!(groups > 60, "{groups}");
        for (name, value) in control::ENCODINGS {
            assert_eq!(format!("{value:?}").to_lowercase(), name.to_lowercase());
        }
    }
}

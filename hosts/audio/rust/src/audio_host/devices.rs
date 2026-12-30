// SPDX-License-Identifier: AGPL-3.0-or-later
//! `AudioEngine`'s audio device: which one opens, the silent stand-in while none does, the one that stops or goes away
//! opened again, and the user's choice (`audio.devices`, `audio.set`). Control thread, as everything here.

use super::callback::{Player, Shared};
use super::usb::Source;
use crate::channel_map::{AudioConfiguration, AudioLayout, AudioPort, ChannelMap, USB_PORT};
use crate::controller_ports::{data_home, write_atomically};
use crate::cpal_backend::{CpalBackend, CpalMidiInput, CpalMidiOutput, CpalStream};
use crate::device_selection::{device_candidates, device_fixed, make_stream_request, validate_device_setting, AudioDevice, AudioDevices, AudioSetting, DeviceSettings};
use crate::json::{self, Value};
use crate::null_backend::{AudioCaps, Device, MidiInputPort, MidiOutputPort, MidiPortInfo, MidiReceive, NullBackend, NullStream, StreamInfo, StreamRequest, StreamStats};
#[cfg(target_os = "linux")]
use crate::raw_midi::RawMidiReader;
use oscairn_control::session::{DeviceChannel, HostAudio, HostError};
use oscairn_control::Session;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Where the devices come from: the system, or the null devices of `--audio null` and the tests.
pub enum Backend {
    System(CpalBackend),
    Null(NullBackend),
}

enum Stream {
    System(CpalStream),
    Null(NullStream),
}

/// Held open; dropping it closes the port.
pub(super) enum MidiInput {
    System(#[allow(dead_code)] CpalMidiInput),
    Null(#[allow(dead_code)] MidiInputPort),
    /// Raw MIDI, read on a thread of its own, and whether that ended.
    #[cfg(target_os = "linux")]
    Raw(#[allow(dead_code)] RawMidiReader, Arc<AtomicBool>),
}

pub(super) enum MidiOutput {
    System(CpalMidiOutput),
    Null(MidiOutputPort),
}

impl MidiOutput {
    pub fn send(&mut self, bytes: &[u8]) {
        match self {
            MidiOutput::System(port) => {
                port.send(bytes); // refused: the port went away, which the next look at the ports finds
            }
            MidiOutput::Null(port) => port.send(bytes),
        }
    }
}

impl Backend {
    fn list(&self, input: bool) -> Vec<String> {
        match self {
            Backend::System(b) => b.list(input),
            Backend::Null(b) => b.list(input),
        }
    }
    fn describe(&self, name: &str, input: bool) -> Option<AudioCaps> {
        match self {
            Backend::System(b) => b.describe(name, input),
            Backend::Null(b) => b.describe(name, input),
        }
    }
    fn generation(&self) -> u64 {
        match self {
            Backend::System(b) => b.generation(),
            Backend::Null(b) => b.generation(),
        }
    }
    fn open(&self, request: &StreamRequest, player: Arc<Player>) -> Result<Stream, String> {
        match self {
            Backend::System(b) => b.open(request, player).map(Stream::System),
            Backend::Null(b) => b.open(request, player).map(Stream::Null),
        }
    }
    pub(super) fn midi_ports(&self, input: bool) -> Vec<MidiPortInfo> {
        match self {
            Backend::System(b) => b.midi_ports(input),
            Backend::Null(b) => b.midi_ports(input),
        }
    }
    pub(super) fn midi_generation(&self) -> u64 {
        match self {
            Backend::System(b) => b.midi_generation(),
            Backend::Null(b) => b.midi_generation(),
        }
    }
    /// Whether a port opened is still connected: one unplugged and plugged in again between two looks is not.
    pub(super) fn midi_connected(&self, identifier: &str, input: bool) -> bool {
        match self {
            Backend::System(b) => b.midi_connected(identifier, input),
            Backend::Null(b) => b.midi_connected(identifier, input),
        }
    }
    pub(super) fn open_midi_input(&self, identifier: &str, receive: MidiReceive) -> Result<MidiInput, String> {
        match self {
            Backend::System(b) => b.open_midi_input(identifier, receive).map(MidiInput::System),
            Backend::Null(b) => Ok(MidiInput::Null(b.open_midi_input(identifier, receive))),
        }
    }
    pub(super) fn open_midi_output(&self, identifier: &str) -> Result<MidiOutput, String> {
        match self {
            Backend::System(b) => b.open_midi_output(identifier).map(MidiOutput::System),
            Backend::Null(b) => Ok(MidiOutput::Null(b.open_midi_output(identifier))),
        }
    }
}

impl Stream {
    fn info(&self) -> StreamInfo {
        match self {
            Stream::System(s) => s.info(),
            Stream::Null(s) => s.info(),
        }
    }
    fn start(&mut self) -> Result<(), String> {
        let error = match self {
            Stream::System(s) => s.start(),
            Stream::Null(s) => s.start(),
        };
        if error.is_empty() { Ok(()) } else { Err(error) }
    }
    fn stats(&self) -> StreamStats {
        match self {
            Stream::System(s) => s.stats(),
            Stream::Null(s) => s.stats(),
        }
    }
    fn last_error(&self) -> String {
        match self {
            Stream::System(s) => s.last_error(),
            Stream::Null(s) => s.last_error(),
        }
    }
}

/// `holdCpuWakeLatency`: while a device runs no core sleeps deeply between blocks (RFC 0045, Linux).
struct CpuAwake(#[allow(dead_code)] Option<std::fs::File>);
impl CpuAwake {
    #[cfg(target_os = "linux")]
    fn hold() -> Self {
        Self::request(std::env::var_os("OSCAIRN_CPU_LATENCY").is_some_and(|v| v == "keep"), "/dev/cpu_dma_latency")
    }
    #[cfg(not(target_os = "linux"))]
    fn hold() -> Self {
        CpuAwake(None)
    }
    /// A 32-bit 0 written to `device` and the file kept open, which is the request (closing it ends it); `keep` (the system's own
    /// setting kept) asks for nothing. A device that is not there holds nothing.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn request(keep: bool, device: &str) -> Self {
        use std::io::Write;
        if keep {
            return CpuAwake(None);
        }
        let asked = std::fs::OpenOptions::new().write(true).open(device).and_then(|mut file| file.write_all(&0i32.to_ne_bytes()).map(|()| file));
        if let Err(e) = &asked {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| eprintln!("oscairn: no CPU wake-up latency request ({device}: {e}); idle cores may sleep deeply between blocks"));
        }
        CpuAwake(asked.ok())
    }
}

#[cfg(test)]
mod cpu_awake_tests {
    use super::CpuAwake;
    #[test]
    fn a_stand_in_file_holds_the_request_until_let_go() {
        let stand = std::env::temp_dir().join(format!("oscairn-cpu-latency-{}", std::process::id()));
        let device = stand.to_string_lossy().into_owned();
        let bytes = || std::fs::read(&stand).unwrap_or_default();
        assert!(std::fs::write(&stand, b"").is_ok());
        assert!(CpuAwake::request(true, &device).0.is_none() && bytes().is_empty(), "keep asks for nothing");
        let held = CpuAwake::request(false, &device);
        assert!(held.0.is_some() && bytes() == [0u8; 4], "held: a 32-bit 0 written, the file kept open");
        let again = CpuAwake::request(false, &device);
        assert!(again.0.is_some() && bytes().len() == 4, "held again (the device restarting): the same request");
        drop((held, again));
        assert!(std::fs::remove_file(&stand).is_ok());
        assert!(CpuAwake::request(false, &device).0.is_none(), "a device not here: nothing held, and the engine goes on");
    }
}

/// A device to open: names as listed (empty: the default), 0 for its own rate or frames.
#[derive(Clone, Debug, Default)]
struct Setup {
    output: String,
    input: String,
    rate: f64,
    frames: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Open {
    /// The one open is closed first: a hardware device takes one open at a time.
    Instead,
    /// The silent stand-in plays on until the device is open.
    AfterStandIn,
    StandIn,
}

fn settings(config: &AudioConfiguration) -> DeviceSettings {
    DeviceSettings { input_device: config.input_device.clone(), output_device: config.output_device.clone(), null_device: config.null_device }
}

fn channels(config: &AudioConfiguration, list: &[u32]) -> u32 {
    if list.is_empty() { 0 } else { ChannelMap::required(list).max(config.device_channels) }
}

/// The devices `--audio null` offers: the profile's becomes this one, with its channels.
fn null_device(config: &AudioConfiguration, frames: u32) -> NullBackend {
    let (mut rates, mut sizes) = (vec![48000.0, 44100.0, 88200.0, 96000.0], vec![64, 128, 256, 512]);
    if config.sample_rate > 0 && !rates.contains(&f64::from(config.sample_rate)) {
        rates.push(f64::from(config.sample_rate));
    }
    if !sizes.contains(&frames) {
        sizes.push(frames);
    }
    null_backend(config, "null", rates, sizes)
}

fn null_backend(config: &AudioConfiguration, name: &str, rates: Vec<f64>, sizes: Vec<u32>) -> NullBackend {
    let output = Device { name: name.into(), rates, sizes, channels: channels(config, &config.outputs) };
    let input = Device { channels: channels(config, &config.inputs), ..output.clone() };
    NullBackend::new(vec![output], if input.channels > 0 { vec![input] } else { Vec::new() }, true)
}

pub(super) struct Devices {
    config: AudioConfiguration,
    pub backend: Backend,
    player: Arc<Player>,
    shared: Arc<Shared>,
    usb: Option<Source>,
    usb_out: Option<Source>,
    fixed: bool,
    stream: Option<(Stream, CpuAwake)>,
    info: StreamInfo,
    output_caps: AudioCaps,
    input_caps: AudioCaps,
    setup: Setup,         // what is open; empty for the stand-in
    opened: String,       // the output that plays; empty: none, or the stand-in
    silent: bool,         // the stand-in plays
    stands_in: bool,      // it did once, so it does whenever nothing else opens
    playable: bool,       // the open stream has the channels this engine plays
    unsettled: bool,      // a stream opened since the Session last heard (settle)
    session_rate: f64,    // 0: no Session yet
    source: String,       // of the device: user, profile, default, null, none
    notice: String,       // audio.devices'
    device_notice: String, // the status's
    no_input: String, // why the open device plays without the audio input asked for; empty: it has it, or none was
    candidates: Vec<(Setup, String)>, // what the stand-in stands in for
    generation: u64,
    names: [Vec<String>; 2],
    pub list_changes: u64,
    // The watch for a device that stopped.
    watched_at: Instant,
    moved_at: Instant,
    seen_callbacks: u64,
    retry_at: Instant,
    reopenings: u32,
    stalled: (Setup, String),
    said: String, // the last device error logged
}

impl Devices {
    /// The first device that opens of the user's, the profile's and the default, not started; else the stand-in.
    pub fn open(mut config: AudioConfiguration, backend: Option<Backend>, player: Arc<Player>) -> Result<Self, String> {
        let settings = settings(&config);
        let fixed = device_fixed(&config, &settings);
        // --audio null is the only device, and no choice of the user's applies to it.
        let mut choice = if config.null_device { AudioSetting::default() } else { read_choice() };
        if fixed {
            (choice.output, choice.input) = (None, None);
        }
        let frames = choice.buffer_size.unwrap_or(if config.buffer_frames > 0 { config.buffer_frames } else { 128 });
        let rate = if config.sample_rate > 0 { f64::from(config.sample_rate) } else { choice.sample_rate.unwrap_or(0.0) };
        let backend = backend.unwrap_or_else(|| if config.null_device { Backend::Null(null_device(&config, frames)) } else { Backend::System(CpalBackend) });
        // Desktop (#1017): if no --audio-inputs CLI flag was given and audio.json saved a non-empty input device,
        // restore capture on it automatically; otherwise leave input Off so no microphone permission is requested.
        if !fixed && !config.explicit_inputs && config.inputs.is_empty() {
            if let Some(saved_input) = choice.input.as_deref().filter(|s| !s.is_empty()) {
                let ch = backend.describe(saved_input, true).map(|c| c.channels).unwrap_or(2);
                config.inputs = if ch == 1 { vec![0] } else { vec![0, 1] };
            } else {
                choice.input = None;
            }
        } else if choice.input.as_deref() == Some("") {
            choice.input = None;
        }
        let candidates = device_candidates(&config, &settings, &choice);
        let now = Instant::now();
        let shared = player.shared.clone();
        let mut d = Devices {
            generation: backend.generation(),
            names: [backend.list(false), backend.list(true)],
            usb: player.usb.clone().map(|line| Source::new(&config.usb_audio, line)),
            usb_out: player.usb_out.clone().map(|line| Source::output(&config.usb_audio_out, line)),
            config,
            backend,
            player,
            shared,
            fixed,
            stream: None,
            info: StreamInfo::default(),
            output_caps: AudioCaps::default(),
            input_caps: AudioCaps::default(),
            setup: Setup::default(),
            opened: String::new(),
            silent: false,
            stands_in: false,
            playable: false,
            unsettled: false,
            session_rate: 0.0,
            source: String::new(),
            notice: String::new(),
            device_notice: String::new(),
            no_input: String::new(),
            candidates: candidates.into_iter().map(|c| (Setup { output: c.output, input: c.input, rate, frames }, c.source)).collect(),
            list_changes: 0,
            watched_at: now,
            moved_at: now,
            seen_callbacks: 0,
            retry_at: now,
            reopenings: 0,
            stalled: Default::default(),
            said: String::new(),
        };
        let mut failures = Vec::new();
        for (setup, source) in d.candidates.clone() {
            let Err(error) = d.open_stream(&setup, Open::Instead) else {
                d.source = source;
                break;
            };
            let which = match source.as_str() {
                "user" => "the device chosen",
                "profile" => "the profile's device",
                _ => "the default device",
            };
            let name = if setup.output.is_empty() { &setup.input } else { &setup.output };
            failures.push(format!("{which}{}{name} did not open: {error}", if name.is_empty() { "" } else { " " }));
        }
        d.notice = failures.join("; ");
        if d.stream.is_none() {
            d.stands_in = true;
            d.open_stand_in().map_err(|e| format!("no audio output: {}; nor the silent stand-in: {e}", d.notice))?;
            d.source = "none".into();
            d.notice = format!("No audio device opened, so nothing sounds: {}; trying again", d.notice);
            d.device_notice = d.notice.clone();
        }
        if !d.notice.is_empty() {
            eprintln!("oscairn: {}", d.notice);
        }
        eprintln!("oscairn: audio output \"{}\", {:.0} Hz, {}-sample buffer", d.info.output, d.info.rate, d.info.frames);
        if d.info.frames != frames {
            eprintln!("oscairn: requested {frames} frames; using the device's supported size above");
        }
        if d.config.sample_rate > 0 && (d.info.rate - f64::from(d.config.sample_rate)).abs() >= 0.5 {
            return Err(format!("the audio device runs at {:.0} Hz, not the {} Hz asked for", d.info.rate, d.config.sample_rate));
        }
        if !d.playable {
            return Err("Requested audio channels are unavailable; no output fallback is permitted for explicit mappings".into());
        }
        d.session_rate = d.info.rate;
        Ok(d)
    }

    /// Whether this host lets the user turn OS audio input on or off at runtime (#1017):
    /// non-fixed (desktop) hosts, unless `--audio-inputs none` was explicitly passed on the CLI.
    fn dynamic_input(&self) -> bool {
        !self.fixed && !self.config.explicit_no_inputs
    }

    /// The graph's external audio layout for the currently open configuration (including any saved desktop input).
    pub fn layout(&self) -> AudioLayout {
        let mut inputs = if self.config.inputs.is_empty() {
            Vec::new()
        } else {
            vec![AudioPort { id: 0, name: "Device inputs".to_string(), channels: self.config.inputs.len() as u32, flags: 0 }]
        };
        if !self.config.usb_audio.is_empty() {
            inputs.push(AudioPort { id: USB_PORT, name: "USB audio".to_string(), channels: 2, flags: 0 });
        }
        let outputs = vec![AudioPort { id: 0, name: "Device outputs".to_string(), channels: self.config.outputs.len() as u32, flags: 0 }];
        AudioLayout { inputs, outputs }
    }

    /// The rate the Session is made at.
    pub fn rate(&self) -> f64 {
        self.info.rate
    }

    /// The callbacks begin, silent until `settle`. If they cannot, the stream is closed.
    pub fn start(&mut self) -> Result<(), String> {
        let started = self.stream.as_mut().map_or(Ok(()), |(stream, _)| stream.start());
        if started.is_err() {
            self.close();
        }
        started
    }

    /// After anything that may have opened a stream, which leaves it silent: the Session is told, given the stream's rate
    /// (every plugin activated again at a new one), and plays. Apart from the opening because `audio.set` comes from inside
    /// the Session.
    pub fn settle(&mut self, session: &mut Session) {
        if !std::mem::take(&mut self.unsettled) {
            return;
        }
        session.audio_started();
        if let Err(e) = session.set_hardware_audio_input(self.config.inputs.len() as u32) {
            eprintln!("oscairn: {e}");
            self.notice = e;
        }
        if !self.playable {
            return;
        }
        let rate = self.info.rate;
        if (rate - self.session_rate).abs() >= 0.5 {
            match session.set_sample_rate(rate) {
                Ok(()) => eprintln!("oscairn: audio now at {rate:.0} Hz; plugins activated again at it"),
                Err(e) => {
                    eprintln!("oscairn: {e}");
                    self.notice = e;
                }
            }
            self.session_rate = rate;
        }
        self.shared.rate.set(rate);
        self.shared.started.store(true, Release);
    }

    /// Stops the callbacks: none runs once this returns.
    pub fn close(&mut self) {
        self.stream = None;
        self.shared.started.store(false, Release);
        (self.playable, self.unsettled) = (false, false);
    }

    fn open_stand_in(&mut self) -> Result<(), String> {
        self.open_stream(&Setup::default(), Open::StandIn)
    }

    /// `AudioEngine::openStream`, without its start. Where the audio input does not open or lacks the channels asked for, the
    /// output opens alone and the graph's input is silent: playing never waits for a microphone.
    fn open_stream(&mut self, setup: &Setup, how: Open) -> Result<(), String> {
        if how != Open::AfterStandIn {
            self.close();
        }
        let r = make_stream_request(&self.config, &setup.output, &setup.input, setup.rate, setup.frames);
        let mut request = StreamRequest {
            output: r.output,
            input: r.input,
            output_channels: r.output_channels,
            input_channels: r.input_channels,
            exact_channels: r.exact_channels,
            rate: r.rate,
            frames: r.frames,
        };
        let mut no_input = String::new();
        let (stream, caps) = if how == Open::StandIn {
            let wanted = self.candidates.first().map(|(setup, _)| setup.clone()).unwrap_or_default();
            let rate = if wanted.rate > 0.0 { wanted.rate } else { 48000.0 };
            let none = null_backend(&self.config, "No audio device", vec![rate], vec![wanted.frames.max(1)]);
            (Backend::Null(none).open(&request, self.player.clone())?, [None, None])
        } else {
            // Asked before they are opened: some devices (ALSA's hardware ones) take one open at a time.
            let input = if request.input_channels > 0 { self.backend.describe(&setup.input, true) } else { None };
            let caps = [self.backend.describe(&setup.output, false), input];
            let stream = match self.backend.open(&request, self.player.clone()) {
                Err(why) if request.input_channels > 0 => {
                    let name = if request.input.is_empty() { "default".into() } else { std::mem::take(&mut request.input) };
                    request.input_channels = 0;
                    let stream = self.backend.open(&request, self.player.clone())?;
                    no_input = format!("the {name} audio input did not open: {why}");
                    stream
                }
                opened => opened?,
            };
            (stream, caps)
        };
        self.close();
        let info = stream.info();
        if !self.config.explicit_inputs
            && !self.config.inputs.is_empty()
            && info.input_channels > 0
            && info.input_channels < ChannelMap::required(&self.config.inputs)
        {
            self.config.inputs = (0..info.input_channels.min(2)).collect();
        }
        let _ = self.player.set_inputs(self.config.inputs.clone());
        let [output, input] = caps;
        let own = |channels| AudioCaps { channels, rates: vec![info.rate], buffer_sizes: vec![info.frames] };
        self.output_caps = output.unwrap_or_else(|| own(info.output_channels));
        self.input_caps = input.unwrap_or_else(|| own(info.input_channels));
        self.silent = how == Open::StandIn;
        (self.setup, self.opened) = if self.silent {
            Default::default() // no device: the lists are the system's, and none is gone
        } else {
            // An input that is missing stays the one wanted: the next opening tries it again.
            let input = if info.input_channels > 0 { info.input.clone() } else { setup.input.clone() };
            (Setup { output: info.output.clone(), input, rate: info.rate, frames: info.frames }, info.output.clone())
        };

        // AudioEngine::prepare: whether the engine's channels are there. A mono device plays the left of the default pair.
        let c = &self.config;
        let outputs = if !c.explicit_outputs && info.output_channels == 1 { 1 } else { ChannelMap::required(&c.outputs).max(c.device_channels) };
        self.playable = info.rate > 0.0 && info.frames > 0 && outputs <= info.output_channels;
        let captures = ChannelMap::required(&c.inputs) <= info.input_channels;
        if !captures && no_input.is_empty() {
            no_input = format!("the audio input {} lacks the channels asked for", info.input);
        }
        if !no_input.is_empty() && no_input != self.no_input {
            eprintln!("oscairn: no audio input, so it is silent: {no_input}");
        }
        self.no_input = no_input;
        self.shared.captures.store(captures, Release);
        self.unsettled = true;
        // Until the device says what it is (`status`): a block and one more.
        self.shared.latency_ms.set(2000.0 * f64::from(info.frames) / info.rate.max(1.0));
        self.shared.late.store(0, Relaxed);
        self.shared.streams.fetch_add(1, Release);
        self.info = info;
        self.stream = Some((stream, CpuAwake::hold()));
        Ok(())
    }

    fn reopen(&mut self, setup: &Setup, how: Open) -> Result<(), String> {
        self.open_stream(setup, how)?;
        self.start()
    }

    /// The devices looked at, each tick: come and gone, stopped, or there at last. `settle` follows.
    pub fn service(&mut self) {
        let generation = self.backend.generation();
        let changed = generation != self.generation;
        for usb in [&mut self.usb, &mut self.usb_out].into_iter().flatten() {
            usb.service(&self.backend, changed, self.info.rate, self.info.frames);
        }
        if changed {
            self.generation = generation;
            self.changed();
        }
        self.watch();
        if let Some((stream, _)) = &self.stream {
            let stats = stream.stats();
            if stats.latency_ms > 0.0 {
                self.shared.latency_ms.set(stats.latency_ms.max(1000.0 * f64::from(self.info.frames) / self.info.rate.max(1.0)));
            }
            if stats.errors > 0 {
                let error = stream.last_error();
                if !error.is_empty() && error != self.said {
                    let level = if std::env::var_os("OSCAIRN_LOG_DIR").is_some() { "<4>" } else { "" }; // a warning to the log reader (RFC 0038)
                    eprintln!("{level}oscairn: the audio device reported: {error}");
                    self.said = error;
                }
            }
        }
        let error = self.shared.not_realtime.swap(0, Relaxed);
        if error != 0 {
            eprintln!("oscairn: the audio thread is not real-time, or not on its cores: {}", std::io::Error::from_raw_os_error(error));
        }
    }

    fn changed(&mut self) {
        let names = [self.backend.list(false), self.backend.list(true)];
        if names != self.names {
            self.names = names;
            self.list_changes += 1;
        }
        if self.silent {
            self.retry_at = Instant::now(); // the stand-in tries again at once
            return;
        }
        if self.stream.is_none() || self.opened.is_empty() || self.names[0].contains(&self.opened) {
            return;
        }
        let gone = std::mem::take(&mut self.opened);
        if self.fixed {
            self.notice = format!("{gone} went away; the profile fixes the device, so nothing plays");
            self.opened = gone;
        } else {
            let was = (Setup { output: gone.clone(), ..self.setup.clone() }, self.source.clone());
            let default = Setup { rate: self.setup.rate, frames: self.setup.frames, ..Setup::default() };
            self.notice = match self.reopen(&default, Open::Instead) {
                Ok(()) => {
                    self.source = "default".into();
                    format!("{gone} went away; {} plays instead", self.opened)
                }
                Err(e) => {
                    eprintln!("oscairn: the default device did not open: {e}");
                    // The stand-in, as at a start without a device: it tries both until one opens.
                    (self.candidates, self.stands_in) = (vec![was, (default, "default".into())], true);
                    self.keep_silent_callbacks();
                    self.device_notice = format!("{gone} went away; no audio device is open; trying again");
                    self.device_notice.clone()
                }
            };
        }
        eprintln!("oscairn: {}", self.notice);
    }

    fn say(&mut self, notice: String) {
        eprintln!("oscairn: {notice}");
        self.device_notice.clone_from(&notice);
        self.notice = notice;
    }

    /// The stand-in plays: each device wanted is tried every second and a half, and the first that opens takes over.
    fn try_devices(&mut self) {
        let now = Instant::now();
        if now < self.retry_at {
            return;
        }
        self.retry_at = now + Duration::from_millis(1500);
        for (setup, source) in self.candidates.clone() {
            if self.reopen(&setup, Open::AfterStandIn).is_ok() {
                self.source = source;
                self.say(format!("The audio device {} opened", self.info.output));
                (self.watched_at, self.moved_at) = (now, now);
                self.seen_callbacks = self.shared.callbacks.load(Relaxed);
                return;
            }
        }
        if self.stream.is_none() {
            // One opened, so the stand-in was closed, and did not start: never without the callbacks.
            self.keep_silent_callbacks();
        }
    }

    fn keep_silent_callbacks(&mut self) {
        if let Err(e) = self.open_stand_in().and_then(|()| self.start()) {
            eprintln!("oscairn: the silent stand-in did not open: {e}");
        }
    }

    /// `AudioEngine::watchDevice`: an open device that stops calling back (its thread ended on a failed write, or the
    /// system says it is gone) is opened again as it was: at once, twice more half a second apart, then every 10 s.
    fn watch(&mut self) {
        if self.silent {
            return self.try_devices();
        }
        let now = Instant::now();
        let played = self.shared.callbacks.load(Relaxed);
        // Not watched for a while (the machine asleep, this thread held up): counted from now.
        let unwatched = now - std::mem::replace(&mut self.watched_at, now) > Duration::from_millis(250);
        let open = self.stream.as_ref().map(|(stream, _)| stream.stats().lost);
        let lost = open == Some(true);
        let nothing_to_watch = match open {
            None => self.reopenings == 0, // gone, as `changed` said
            Some(lost) => !self.playable && !lost,
        };
        if (played != self.seen_callbacks && !lost) || nothing_to_watch || unwatched {
            if played != self.seen_callbacks && self.reopenings > 0 {
                let tries = if self.reopenings == 1 { "1 try".into() } else { format!("{} tries", self.reopenings) };
                self.say(format!("The audio device {} stopped and was opened again ({tries})", self.stalled.1));
                self.reopenings = 0;
            }
            (self.seen_callbacks, self.moved_at) = (played, now);
            return;
        }
        let period = if open.is_some() { f64::from(self.info.frames) / self.info.rate.max(1.0) } else { 0.0 };
        let limit = if lost { Duration::ZERO } else { Duration::try_from_secs_f64((32.0 * period).max(0.5)).unwrap_or(Duration::MAX) };
        if now - self.moved_at < limit || now < self.retry_at {
            return;
        }
        if self.reopenings == 0 {
            self.stalled = (self.setup.clone(), self.opened.clone()); // kept through tries that fail
        }
        self.reopenings += 1;
        let why = if lost { "it is gone".into() } else { format!("no callback for {} ms", (now - self.moved_at).as_millis()) };
        self.say(format!("The audio device {} stopped ({why}); opening it again, try {}", self.stalled.1, self.reopenings));
        if let Err(e) = self.reopen(&self.stalled.0.clone(), Open::Instead) {
            eprintln!("oscairn: the audio device did not open again: {e}");
        }
        let now = Instant::now();
        self.retry_at = now + Duration::from_millis(if self.reopenings < 3 { 500 } else { 10_000 });
        self.moved_at = now; // its first callbacks are waited for as long again
    }

    /// `audio.devices`.
    pub fn list(&self) -> AudioDevices {
        let list_inputs = !self.config.inputs.is_empty() || self.dynamic_input();
        let has_input = !self.config.inputs.is_empty();
        let describe = |name: &String, input: bool| {
            // The open device answers for itself; another is asked, never played.
            let is_open = self.stream.is_some() && *name == if input { &self.info.input } else { &self.info.output }[..];
            let caps = match (is_open, input) {
                (true, true) => self.input_caps.clone(),
                (true, false) => self.output_caps.clone(),
                _ => self.backend.describe(name, input).unwrap_or_default(),
            };
            let asked = f64::from(self.config.sample_rate); // a profile's rate is the only one
            AudioDevice {
                name: name.clone(),
                sample_rates: caps.rates.into_iter().filter(|rate| asked == 0.0 || (rate - asked).abs() < 0.5).collect(),
                buffer_sizes: caps.buffer_sizes.into_iter().filter(|&size| size > 0).collect(),
            }
        };
        let list = |input: bool, open: &String| -> Vec<AudioDevice> {
            self.backend.list(input).iter().filter(|name| !self.fixed || *name == open).map(|name| describe(name, input)).collect()
        };
        let playing = self.stream.is_some();
        let mut notice = self.notice.clone();
        if !self.no_input.is_empty() {
            notice += &format!("{}No audio input, so it is silent: {}", if notice.is_empty() { "" } else { "; " }, self.no_input);
        }
        AudioDevices {
            outputs: list(false, &self.setup.output),
            inputs: if list_inputs { list(true, &self.setup.input) } else { Vec::new() },
            output: self.setup.output.clone(),
            input: if has_input && self.no_input.is_empty() { self.setup.input.clone() } else { String::new() },
            sample_rate: if playing { self.info.rate } else { 0.0 },
            buffer_size: if playing { self.info.frames } else { 0 },
            source: self.source.clone(),
            notice,
            fixed: self.fixed,
        }
    }

    /// `audio.set`: the device restarted as asked, or as it was. `settle` follows, once the Session is free.
    pub fn set(&mut self, asked: &AudioSetting) -> Result<AudioDevices, HostError> {
        let dynamic = self.dynamic_input();
        let turning_off = dynamic && asked.input.as_deref() == Some("");
        let turning_on = dynamic && asked.input.as_deref().is_some_and(|s| !s.is_empty());
        let now = self.list();
        let mut check_setting = asked.clone();
        let mut check_config = self.config.clone();
        if turning_off {
            check_setting.input = None;
        } else if turning_on && check_config.inputs.is_empty() {
            check_config.inputs = vec![0, 1];
        }
        validate_device_setting(&now, &check_setting, &check_config, &settings(&self.config), self.fixed).map_err(HostError::Invalid)?;
        let previous = self.setup.clone();
        let previous_inputs = self.config.inputs.clone();
        let mut next = Setup {
            output: asked.output.clone().unwrap_or_else(|| previous.output.clone()),
            input: asked.input.clone().unwrap_or_else(|| previous.input.clone()),
            rate: asked.sample_rate.unwrap_or(previous.rate),
            frames: asked.buffer_size.unwrap_or(previous.frames),
        };
        if turning_off {
            self.config.inputs.clear();
            next.input.clear();
        } else if turning_on && (self.config.inputs.is_empty() || !self.config.explicit_inputs) {
            let ch = self.backend.describe(&next.input, true).map(|c| c.channels).unwrap_or(2);
            self.config.inputs = if ch == 1 { vec![0] } else { vec![0, 1] };
        }
        self.notice.clear();
        // An input chosen here must open; one kept from before may be missing, as when the engine starts.
        let require_input = asked.input.as_deref().is_some_and(|s| !s.is_empty());
        if let Err(error) = self.open_playable(&next, require_input) {
            self.config.inputs = previous_inputs;
            let back = self.open_playable(&previous, false);
            if back.is_err() {
                self.opened.clear();
            }
            if self.stream.is_none() && self.stands_in {
                self.keep_silent_callbacks();
            }
            let (next, previous) = (next.output, previous.output);
            return Err(HostError::Failed(match back {
                Ok(()) => format!("{next} did not open: {error}; {previous} plays again, as it was"),
                Err(back) => format!("{next} did not open: {error}; nor did {previous} again: {back}"),
            }));
        }
        if asked.output.is_some() || asked.input.is_some() {
            self.source = "user".into();
        }
        if !self.config.null_device {
            // Over what they chose before.
            let mut choice = read_choice();
            choice.output = asked.output.clone().or(choice.output);
            if turning_off {
                choice.input = None;
            } else {
                choice.input = asked.input.clone().or(choice.input);
            }
            choice.sample_rate = asked.sample_rate.or(choice.sample_rate);
            choice.buffer_size = asked.buffer_size.or(choice.buffer_size);
            if let Err(e) = write_choice(&choice) {
                self.notice = format!("the choice is not saved: {e}");
            }
        }
        Ok(self.list())
    }

    fn open_playable(&mut self, setup: &Setup, with_input: bool) -> Result<(), String> {
        self.reopen(setup, Open::Instead)?;
        if with_input && !self.no_input.is_empty() {
            return Err(self.no_input.clone());
        }
        if self.playable { Ok(()) } else { Err("it lacks the channels this engine plays".into()) }
    }

    /// The Session status's audio device; the MIDI drops are of the callback's queues.
    pub fn status(&self) -> HostAudio {
        let mut status = HostAudio {
            ready: self.playable && self.reopenings == 0 && !self.silent,
            device_list: self.list_changes,
            cpu_load: self.shared.load.get(),
            midi_drops: self.shared.midi_drops.load(Relaxed),
            notice: self.device_notice.clone(),
            ..Default::default()
        };
        if let Some((stream, _)) = &self.stream {
            if !self.silent {
                status.device.clone_from(&self.info.output);
            }
            let channels = |kind: &str, selected: &[u32], count: u32| {
                let channel = |&i: &u32| DeviceChannel { device_channel: i, name: if i < count { format!("{kind} {}", u64::from(i) + 1) } else { "Unavailable".into() }, available: i < count };
                selected.iter().map(channel).collect()
            };
            status.inputs = channels("Input", &self.config.inputs, if self.no_input.is_empty() { self.info.input_channels } else { 0 });
            status.outputs = channels("Output", &self.config.outputs, self.info.output_channels);
            status.sample_rate = self.info.rate;
            status.buffer_size = self.info.frames;
            // The device's own count, where its system keeps one; else the callbacks that came a buffer late.
            status.underruns = u64::try_from(stream.stats().xruns).unwrap_or_else(|_| self.shared.late.load(Relaxed));
        }
        if let Some(usb) = &self.usb {
            status.inputs.extend((0..2).map(|i| DeviceChannel { device_channel: i, name: format!("USB audio {}", i + 1), available: usb.is_open() }));
        }
        status
    }
}

fn choice_file() -> Result<PathBuf, String> {
    Ok(data_home()?.join("audio.json"))
}

/// What the user chose with `audio.set`; nothing of a file that is missing or not one, nor a rate or size no device has
/// (the stand-in would make a buffer of it).
fn read_choice() -> AudioSetting {
    let Some(v) = choice_file().ok().and_then(|file| std::fs::read_to_string(file).ok()).and_then(|text| json::parse(&text)) else { return AudioSetting::default() };
    if v.get("format").and_then(Value::as_str) != Some("oscairn.audio") {
        return AudioSetting::default();
    }
    let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    AudioSetting {
        output: text("output"),
        input: text("input"),
        sample_rate: v.get("sampleRate").and_then(Value::as_f64).filter(|rate| (1.0..=1e6).contains(rate)),
        buffer_size: v.get("bufferSize").and_then(Value::as_i64).filter(|size| (1..=65536).contains(size)).map(|size| size as u32),
    }
}

fn write_choice(choice: &AudioSetting) -> Result<(), String> {
    let mut text = String::from("{\"format\":\"oscairn.audio\",\"version\":1");
    if let Some(output) = &choice.output {
        text += &format!(",\"output\":{}", json::quote(output));
    }
    if let Some(input) = &choice.input {
        text += &format!(",\"input\":{}", json::quote(input));
    }
    if let Some(rate) = choice.sample_rate {
        text += &format!(",\"sampleRate\":{rate}");
    }
    if let Some(size) = choice.buffer_size {
        text += &format!(",\"bufferSize\":{size}");
    }
    write_atomically(&choice_file()?, (text + "}\n").as_bytes())
}

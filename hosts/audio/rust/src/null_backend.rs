// SPDX-License-Identifier: AGPL-3.0-or-later
//! `hosts/audio/NullBackend.h`: deterministic audio and MIDI devices for tests.
//!
//! The stream buffers are allocated when a stream opens. `StreamData::render` only fills those
//! buffers, calls the sink and increments an atomic counter; it never allocates or takes a lock.
//! A paced thread owns the buffers while running and returns them after stopping. Ownership
//! handoff uses a mutex; the paced callback loop does not take that mutex.

use crate::channel_map::MAX_AUDIO_CHANNELS;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// What a device offers in one direction (`AudioBackend.h`'s `AudioCaps`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioCaps {
    pub channels: u32,
    pub rates: Vec<f64>,
    pub buffer_sizes: Vec<u32>,
}

/// A request to open a stream (`AudioBackend.h`'s `StreamRequest`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamRequest {
    pub output: String,
    pub input: String,
    pub output_channels: u32,
    pub input_channels: u32,
    pub exact_channels: bool,
    pub rate: f64,
    pub frames: u32,
}

/// What was opened (`AudioBackend.h`'s `StreamInfo`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamInfo {
    pub output: String,
    pub input: String,
    pub output_channels: u32,
    pub input_channels: u32,
    pub rate: f64,
    pub frames: u32,
}

/// Stream counters (`AudioBackend.h`'s `StreamStats`). The null backend reports no xruns or latency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamStats {
    pub callbacks: u64,
    pub xruns: i64,
    pub errors: u64,
    pub latency_ms: f64,
    pub lost: bool,
}

impl Default for StreamStats {
    fn default() -> Self {
        StreamStats { callbacks: 0, xruns: -1, errors: 0, latency_ms: 0.0, lost: false }
    }
}

/// A listed MIDI port (`AudioBackend.h`'s `MidiPortInfo`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MidiPortInfo {
    pub identifier: String,
    pub name: String,
}

/// A device's name, rates, block sizes and channel count (`NullBackend::Device`).
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    pub rates: Vec<f64>,
    pub sizes: Vec<u32>,
    pub channels: u32,
}

impl Default for Device {
    fn default() -> Self {
        Device { name: String::new(), rates: vec![48000.0], sizes: vec![128], channels: 2 }
    }
}

/// The engine-side audio callback. Each vector is one preallocated channel of `frames` samples.
/// Implementations must not resize the vectors, allocate, or take a lock in `process`:
/// `AudioBackend.h:52-56` requires the device thread's callback to be real-time safe.
pub trait AudioSink: Send + Sync + 'static {
    fn process(&self, inputs: &[Vec<f32>], outputs: &mut [Vec<f32>], frames: u32);
    /// Called once on a system stream's input thread, before its first block reaches `process`; real-time safe too.
    fn input_thread(&self) {}
}

pub type MidiReceive = Arc<dyn Fn(&[u8]) + Send + Sync + 'static>;
/// Takes a stereo input's interleaved samples on its thread.
pub type AudioReceive = Arc<dyn Fn(&[f32]) + Send + Sync + 'static>;
/// Fills a stereo output's two sides on its thread, at its rate.
pub type AudioSend = Box<dyn FnMut(&mut [f32], &mut [f32], f64) + Send + 'static>;
pub type Refuse = Arc<dyn Fn(&str) -> String + Send + Sync + 'static>;

/// A sent MIDI message (`NullBackend::Sent`). The timestamp is the receipt time, not a wire timestamp.
#[derive(Clone, Debug, PartialEq)]
pub struct Sent {
    pub identifier: String,
    pub bytes: Vec<u8>,
    pub at: Instant,
}

/// A cloneable handle to the null backend's devices and MIDI ports.
#[derive(Clone)]
pub struct NullBackend {
    inner: Arc<BackendInner>,
}

struct BackendInner {
    state: Mutex<BackendState>,
    playing: Mutex<Option<Weak<StreamControl>>>,
    generation: AtomicU64,
    midi_generation: AtomicU64,
    paced: bool,
}

struct BackendState {
    outputs: Vec<Device>,
    inputs: Vec<Device>,
    refuse: Option<Refuse>,
    rate_override: Option<f64>,
    midi_inputs: Vec<MidiPortInfo>,
    midi_outputs: Vec<MidiPortInfo>,
    receivers: HashMap<String, MidiReceive>,
    captures: HashMap<String, AudioReceive>,
    playbacks: HashMap<String, (f64, AudioSend)>,
    senders: HashSet<String>, // the outputs connected
    opened: Vec<String>,
    sent: Vec<Sent>,
}

fn lock_unpoison<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn find_device<'a>(devices: &'a [Device], name: &str) -> Option<&'a Device> {
    if devices.is_empty() {
        return None;
    }
    if name.is_empty() {
        return devices.first();
    }
    devices.iter().find(|device| device.name == name)
}

impl Default for NullBackend {
    fn default() -> Self {
        NullBackend::new(Vec::new(), Vec::new(), false)
    }
}

impl NullBackend {
    /// Creates a backend. The first rate and size of each device are its defaults.
    pub fn new(outputs: Vec<Device>, inputs: Vec<Device>, paced: bool) -> Self {
        NullBackend {
            inner: Arc::new(BackendInner {
                state: Mutex::new(BackendState {
                    outputs,
                    inputs,
                    refuse: None,
                    rate_override: None,
                    midi_inputs: Vec::new(),
                    midi_outputs: Vec::new(),
                    receivers: HashMap::new(),
                    captures: HashMap::new(),
                    playbacks: HashMap::new(),
                    senders: HashSet::new(),
                    opened: Vec::new(),
                    sent: Vec::new(),
                }),
                playing: Mutex::new(None),
                generation: AtomicU64::new(1),
                midi_generation: AtomicU64::new(1),
                paced,
            }),
        }
    }

    /// Tests: a device that refuses to open says why here, by its output name.
    pub fn set_refuse<F>(&self, refuse: F)
    where
        F: Fn(&str) -> String + Send + Sync + 'static,
    {
        lock_unpoison(&self.inner.state).refuse = Some(Arc::new(refuse));
    }

    /// Tests: a device that opens at this rate whatever rate was asked for (RateOverrideBackend of midi_engine_test).
    pub fn set_rate_override(&self, rate: Option<f64>) {
        lock_unpoison(&self.inner.state).rate_override = rate;
    }

    pub fn clear_refuse(&self) {
        lock_unpoison(&self.inner.state).refuse = None;
    }

    /// Replaces output devices and advances the device generation.
    pub fn change(&self, outputs: Vec<Device>) {
        let mut state = lock_unpoison(&self.inner.state);
        state.outputs = outputs;
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Replaces input devices and advances the device generation.
    pub fn change_inputs(&self, inputs: Vec<Device>) {
        let mut state = lock_unpoison(&self.inner.state);
        state.inputs = inputs;
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Opens a stereo input by itself, at `rate` where the device has it, else its first. `capture` is its clock.
    pub fn open_input(&self, name: &str, rate: f64, receive: AudioReceive) -> Result<NullInput, String> {
        let mut state = lock_unpoison(&self.inner.state);
        let device = state.inputs.iter().find(|d| d.name == name).cloned().ok_or_else(|| format!("no audio input device is named {name}"))?;
        if device.channels != 2 {
            return Err("it has no 2-channel input".into());
        }
        state.captures.insert(name.to_string(), receive);
        let rate = if device.rates.contains(&rate) { rate } else { device.rates.first().copied().unwrap_or(0.0) };
        Ok(NullInput { backend: self.clone(), name: name.to_string(), rate, frames: device.sizes.first().copied().unwrap_or(0) })
    }

    /// Tests: interleaved stereo samples arrive on an input `open_input` opened. False: none is open.
    pub fn capture(&self, name: &str, samples: &[f32]) -> bool {
        let receive = lock_unpoison(&self.inner.state).captures.get(name).cloned();
        receive.map(|receive| receive(samples)).is_some()
    }

    /// Opens a stereo output by itself, at `rate` where the device has it, else its first. `playback` is its clock.
    pub fn open_output(&self, name: &str, rate: f64, send: AudioSend) -> Result<NullOutput, String> {
        let mut state = lock_unpoison(&self.inner.state);
        let device = state.outputs.iter().find(|d| d.name == name).cloned().ok_or_else(|| format!("no audio output device is named {name}"))?;
        if device.channels != 2 {
            return Err("it has no 2-channel output".into());
        }
        let rate = if device.rates.contains(&rate) { rate } else { device.rates.first().copied().unwrap_or(0.0) };
        state.playbacks.insert(name.to_string(), (rate, send));
        Ok(NullOutput { backend: self.clone(), name: name.to_string(), rate, frames: device.sizes.first().copied().unwrap_or(0) })
    }

    /// Tests: `frames` of the two sides an output `open_output` opened plays. None: none is open.
    pub fn playback(&self, name: &str, frames: usize) -> Option<[Vec<f32>; 2]> {
        let mut state = lock_unpoison(&self.inner.state);
        let (rate, send) = state.playbacks.get_mut(name)?;
        let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
        send(&mut left, &mut right, *rate);
        Some([left, right])
    }

    /// Replaces MIDI ports and advances the MIDI generation.
    pub fn set_midi(&self, inputs: Vec<MidiPortInfo>, outputs: Vec<MidiPortInfo>) {
        let mut state = lock_unpoison(&self.inner.state);
        state.midi_inputs = inputs;
        state.midi_outputs = outputs;
        self.inner.midi_generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Tests: the device whose ports these are unplugged and plugged in again between two looks: listed as before, what was
    /// connected to it no longer.
    pub fn replug_midi(&self, identifiers: &[&str]) {
        let mut state = lock_unpoison(&self.inner.state);
        for &identifier in identifiers {
            state.receivers.remove(identifier);
            state.senders.remove(identifier);
        }
        self.inner.midi_generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn midi_connected(&self, identifier: &str, input: bool) -> bool {
        let state = lock_unpoison(&self.inner.state);
        if input {
            state.receivers.contains_key(identifier)
        } else {
            state.senders.contains(identifier)
        }
    }

    /// Tests: every MIDI port opened so far, by its identifier.
    pub fn midi_opened(&self) -> Vec<String> {
        lock_unpoison(&self.inner.state).opened.clone()
    }

    pub fn list(&self, input: bool) -> Vec<String> {
        let state = lock_unpoison(&self.inner.state);
        let devices = if input { &state.inputs } else { &state.outputs };
        devices.iter().map(|device| device.name.clone()).collect()
    }

    pub fn describe(&self, name: &str, input: bool) -> Option<AudioCaps> {
        let state = lock_unpoison(&self.inner.state);
        let devices = if input { &state.inputs } else { &state.outputs };
        find_device(devices, name).map(|device| AudioCaps { channels: device.channels, rates: device.rates.clone(), buffer_sizes: device.sizes.clone() })
    }

    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::SeqCst)
    }

    pub fn midi_ports(&self, input: bool) -> Vec<MidiPortInfo> {
        let state = lock_unpoison(&self.inner.state);
        if input {
            state.midi_inputs.clone()
        } else {
            state.midi_outputs.clone()
        }
    }

    pub fn midi_generation(&self) -> u64 {
        self.inner.midi_generation.load(Ordering::SeqCst)
    }

    /// Feeds a registered input after releasing the backend lock, as the C++ backend does.
    pub fn feed(&self, identifier: &str, bytes: &[u8]) {
        let receive = lock_unpoison(&self.inner.state).receivers.get(identifier).cloned();
        if let Some(receive) = receive {
            receive(bytes);
        }
    }

    pub fn sent(&self) -> Vec<Sent> {
        lock_unpoison(&self.inner.state).sent.clone()
    }

    /// The started stream's render/output-capable handle, or `None` after its stream is dropped.
    /// The handle retains recovered buffers until it is dropped; use either it or `NullStream`
    /// for rendering, not both concurrently.
    pub fn playing(&self) -> Option<PlayingStream> {
        let control = lock_unpoison(&self.inner.playing).as_ref().and_then(Weak::upgrade)?;
        let data = control.take_data();
        Some(PlayingStream { control, data })
    }

    /// Opens a stream, returning the C++ backend's error text on failure.
    pub fn open(&self, request: &StreamRequest, sink: Arc<dyn AudioSink>) -> Result<NullStream, String> {
        let (out, input, refuse, rate_override) = {
            let state = lock_unpoison(&self.inner.state);
            let Some(out) = find_device(&state.outputs, &request.output).cloned() else {
                return Err(format!("no audio output device is named {}", request.output));
            };
            let input = if request.input_channels != 0 {
                let Some(input) = find_device(&state.inputs, &request.input).cloned() else {
                    return Err(format!("no audio input device is named {}", request.input));
                };
                input
            } else {
                Device::default()
            };
            (out, input, state.refuse.clone(), state.rate_override)
        };
        if let Some(refuse) = refuse {
            let why = refuse(&out.name);
            if !why.is_empty() {
                return Err(why);
            }
        }
        if request.exact_channels && (request.output_channels > out.channels || request.input_channels > input.channels) {
            return Err("it lacks the channels asked for".to_string());
        }
        let info = StreamInfo {
            output: out.name.clone(),
            input: if request.input_channels != 0 { input.name.clone() } else { String::new() },
            output_channels: out.channels,
            input_channels: input.channels.min(request.input_channels),
            rate: rate_override.unwrap_or(if request.rate > 0.0 { request.rate } else { out.rates.first().copied().unwrap_or(0.0) }),
            frames: if request.frames > 0 { request.frames } else { out.sizes.first().copied().unwrap_or(0) },
        };
        NullStream::new(self.clone(), info, self.inner.paced, sink)
    }

    pub fn open_midi_input(&self, identifier: &str, receive: MidiReceive) -> MidiInputPort {
        let mut state = lock_unpoison(&self.inner.state);
        state.receivers.insert(identifier.to_string(), receive);
        state.opened.push(identifier.to_string());
        MidiInputPort { backend: self.clone(), identifier: identifier.to_string() }
    }

    pub fn open_midi_output(&self, identifier: &str) -> MidiOutputPort {
        let mut state = lock_unpoison(&self.inner.state);
        state.senders.insert(identifier.to_string());
        state.opened.push(identifier.to_string());
        MidiOutputPort { backend: self.clone(), identifier: identifier.to_string() }
    }

    fn clear_playing(&self, control: &Arc<StreamControl>) {
        let downgrade = Arc::downgrade(control);
        let mut playing = lock_unpoison(&self.inner.playing);
        if playing.as_ref().is_some_and(|current| current.ptr_eq(&downgrade)) {
            *playing = None;
        }
    }
}

/// An input opened by itself (`NullBackend::open_input`); dropping it closes it.
pub struct NullInput {
    backend: NullBackend,
    name: String,
    pub rate: f64,
    pub frames: u32,
}

impl NullInput {
    /// The device is no longer listed.
    pub fn lost(&self) -> bool {
        !self.backend.list(true).contains(&self.name)
    }
}

impl Drop for NullInput {
    fn drop(&mut self) {
        lock_unpoison(&self.backend.inner.state).captures.remove(&self.name);
    }
}

/// An output opened by itself (`NullBackend::open_output`); dropping it closes it.
pub struct NullOutput {
    backend: NullBackend,
    name: String,
    pub rate: f64,
    pub frames: u32,
}

impl NullOutput {
    /// The device is no longer listed.
    pub fn lost(&self) -> bool {
        !self.backend.list(false).contains(&self.name)
    }
}

impl Drop for NullOutput {
    fn drop(&mut self) {
        lock_unpoison(&self.backend.inner.state).playbacks.remove(&self.name);
    }
}

/// Immutable stream information, atomic control, and the handoff slot for stream buffers.
/// The paced thread owns `StreamData` directly while running; this slot is used only when
/// ownership changes between the thread, `NullStream`, and a `PlayingStream` handle.
struct StreamControl {
    info: StreamInfo,
    callbacks: AtomicU64,
    stopping: AtomicBool,
    thread: Mutex<Option<JoinHandle<()>>>,
    data: Mutex<Option<StreamData>>,
}

impl StreamControl {
    fn new(info: StreamInfo) -> Self {
        StreamControl {
            info,
            callbacks: AtomicU64::new(0),
            stopping: AtomicBool::new(false),
            thread: Mutex::new(None),
            data: Mutex::new(None),
        }
    }

    fn take_data(&self) -> Option<StreamData> {
        lock_unpoison(&self.data).take()
    }

    fn put_data(&self, data: StreamData) {
        *lock_unpoison(&self.data) = Some(data);
    }

    fn stats(&self) -> StreamStats {
        StreamStats { callbacks: self.callbacks.load(Ordering::SeqCst), ..StreamStats::default() }
    }

    fn freeze(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let handle = lock_unpoison(&self.thread).take();
        if let Some(handle) = handle {
            if handle.thread().id() != thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

/// Owns all audio buffers. It is exclusive to the unpaced caller or the paced thread.
struct StreamData {
    inputs: Vec<Vec<f32>>,
    outputs: Vec<Vec<f32>>,
    sink: Arc<dyn AudioSink>,
    frames: u32,
}

impl StreamData {
    fn new(info: &StreamInfo, sink: Arc<dyn AudioSink>) -> Result<Self, String> {
        let frames = usize::try_from(info.frames).map_err(|_| "audio stream buffer is too large".to_string())?;
        let output_channels = usize::try_from(info.output_channels).map_err(|_| "audio stream buffer is too large".to_string())?;
        let input_channels = usize::try_from(info.input_channels).map_err(|_| "audio stream buffer is too large".to_string())?;
        // AudioConfiguration accepts deviceChannels 1..=256 and channel indices 0..=255
        // (AudioConfiguration.h:51,61). Reject larger device metadata before reserving any
        // channel vectors, including when frames is zero and the sample-byte product is zero.
        if output_channels > MAX_AUDIO_CHANNELS as usize || input_channels > MAX_AUDIO_CHANNELS as usize {
            return Err("audio stream buffer is too large".to_string());
        }
        let channels = output_channels.checked_add(input_channels).ok_or_else(|| "audio stream buffer is too large".to_string())?;
        channels
            .checked_mul(frames)
            .and_then(|samples| samples.checked_mul(std::mem::size_of::<f32>()))
            .ok_or_else(|| "audio stream buffer is too large".to_string())?;
        let mut inputs = Vec::new();
        let mut outputs = Vec::new();
        inputs.try_reserve_exact(input_channels).map_err(|_| "audio stream buffer is too large".to_string())?;
        outputs.try_reserve_exact(output_channels).map_err(|_| "audio stream buffer is too large".to_string())?;
        for _ in 0..input_channels {
            inputs.push(allocate_channel(frames)?);
        }
        for _ in 0..output_channels {
            outputs.push(allocate_channel(frames)?);
        }
        Ok(StreamData { inputs, outputs, sink, frames: info.frames })
    }

    fn render(&mut self, control: &StreamControl) -> &[f32] {
        for output in &mut self.outputs {
            output.fill(0.0);
        }
        self.sink.process(&self.inputs, &mut self.outputs, self.frames);
        control.callbacks.fetch_add(1, Ordering::Relaxed);
        match self.outputs.first() {
            Some(output) => output.as_slice(),
            None => &[],
        }
    }
}

fn allocate_channel(frames: usize) -> Result<Vec<f32>, String> {
    let mut channel = Vec::new();
    channel.try_reserve_exact(frames).map_err(|_| "audio stream buffer is too large".to_string())?;
    channel.resize(frames, 0.0);
    Ok(channel)
}

/// An opened null audio stream. Unpaced callers render through this value; a paced stream's buffers
/// move to its thread when `start` is called.
pub struct NullStream {
    backend: NullBackend,
    control: Arc<StreamControl>,
    data: Option<StreamData>,
    paced: bool,
}

impl NullStream {
    fn new(backend: NullBackend, info: StreamInfo, paced: bool, sink: Arc<dyn AudioSink>) -> Result<Self, String> {
        let data = StreamData::new(&info, sink)?;
        Ok(NullStream { backend, control: Arc::new(StreamControl::new(info)), data: Some(data), paced })
    }

    pub fn info(&self) -> StreamInfo {
        self.control.info.clone()
    }

    pub fn stats(&self) -> StreamStats {
        self.control.stats()
    }

    /// The inherited `AudioStream::lastError` default: the null stream has no device error.
    pub fn last_error(&self) -> String {
        String::new()
    }

    /// Starts callbacks. The returned string is empty on success, like `AudioStream::start`.
    pub fn start(&mut self) -> String {
        *lock_unpoison(&self.backend.inner.playing) = Some(Arc::downgrade(&self.control));
        if !self.paced {
            // Let `playing()` take ownership of the same buffers for C++-style callers.
            if let Some(data) = self.data.take() {
                self.control.put_data(data);
            }
            return String::new();
        }
        let Some(data) = self.data.take() else {
            return "stream is already started".to_string();
        };
        let control = self.control.clone();
        let thread_control = control.clone();
        let spawned = thread::Builder::new().name("oscairn-null-audio".to_string()).spawn(move || {
            let mut data = data;
            run_paced(&mut data, &thread_control);
            // NullStream::stop only joins in C++; it does not clear buffer_. Return the
            // buffers so render/output remain usable after the paced thread has ended.
            thread_control.put_data(data);
        });
        match spawned {
            Ok(handle) => {
                *lock_unpoison(&control.thread) = Some(handle);
                String::new()
            }
            Err(error) => {
                self.backend.clear_playing(&self.control);
                format!("could not start null audio thread: {error}")
            }
        }
    }

    fn recover_data(&mut self) {
        if self.data.is_none() {
            self.data = self.control.take_data();
        }
    }

    /// Plays one callback when this stream owns the buffers. A paced stream returns an empty
    /// slice while its thread owns them; after `freeze`, the retained buffers are recovered.
    pub fn render(&mut self) -> &[f32] {
        self.recover_data();
        match self.data.as_mut() {
            Some(data) => data.render(&self.control),
            None => &[],
        }
    }

    /// An output channel of the last callback, or `None` for an invalid channel or a stream
    /// whose buffers are currently owned by its paced thread or playing handle.
    pub fn output(&mut self, channel: u32) -> Option<&[f32]> {
        self.recover_data();
        let channel = usize::try_from(channel).ok()?;
        self.data.as_ref()?.outputs.get(channel).map(Vec::as_slice)
    }

    /// Stops a paced thread, waits for it, and recovers its buffers, unless called from that thread.
    pub fn freeze(&mut self) {
        self.control.freeze();
        self.recover_data();
    }
}

impl Drop for NullStream {
    fn drop(&mut self) {
        self.control.freeze();
        self.backend.clear_playing(&self.control);
    }
}

/// A safe handle to the stream currently announced by `NullBackend::playing`.
/// It exposes the same render/output operations as `NullStream` and retains recovered buffers.
pub struct PlayingStream {
    control: Arc<StreamControl>,
    data: Option<StreamData>,
}

impl PlayingStream {
    pub fn info(&self) -> StreamInfo {
        self.control.info.clone()
    }

    pub fn stats(&self) -> StreamStats {
        self.control.stats()
    }

    fn recover_data(&mut self) {
        if self.data.is_none() {
            self.data = self.control.take_data();
        }
    }

    pub fn freeze(&mut self) {
        self.control.freeze();
        self.recover_data();
    }

    pub fn render(&mut self) -> &[f32] {
        self.recover_data();
        match self.data.as_mut() {
            Some(data) => data.render(&self.control),
            None => &[],
        }
    }

    pub fn output(&mut self, channel: u32) -> Option<&[f32]> {
        self.recover_data();
        let channel = usize::try_from(channel).ok()?;
        self.data.as_ref()?.outputs.get(channel).map(Vec::as_slice)
    }
}

impl Drop for PlayingStream {
    fn drop(&mut self) {
        if let Some(data) = self.data.take() {
            self.control.put_data(data);
        }
    }
}

/// A registered MIDI input. Dropping it unregisters its receiver.
pub struct MidiInputPort {
    backend: NullBackend,
    identifier: String,
}

impl Drop for MidiInputPort {
    fn drop(&mut self) {
        lock_unpoison(&self.backend.inner.state).receivers.remove(&self.identifier);
    }
}

/// A MIDI output which records every message in the backend's `sent` list.
pub struct MidiOutputPort {
    backend: NullBackend,
    identifier: String,
}

impl MidiOutputPort {
    pub fn send(&self, bytes: &[u8]) {
        let mut state = lock_unpoison(&self.backend.inner.state);
        if state.senders.contains(&self.identifier) {
            state.sent.push(Sent { identifier: self.identifier.clone(), bytes: bytes.to_vec(), at: Instant::now() });
        }
    }
}

impl Drop for MidiOutputPort {
    fn drop(&mut self) {
        lock_unpoison(&self.backend.inner.state).senders.remove(&self.identifier);
    }
}

fn run_paced(data: &mut StreamData, control: &Arc<StreamControl>) {
    let period = paced_period(control.info.frames, control.info.rate);
    let mut next = Instant::now();
    while !control.stopping.load(Ordering::SeqCst) {
        data.render(control);
        next = next.checked_add(period).unwrap_or_else(Instant::now);
        let now = Instant::now();
        let behind = now.checked_duration_since(next).unwrap_or(Duration::ZERO);
        let threshold = period.checked_mul(4).unwrap_or(Duration::MAX);
        if behind > threshold {
            next = now;
        }
        sleep_until(next, period.is_zero());
    }
}

fn paced_period(frames: u32, rate: f64) -> Duration {
    if frames == 0 || !rate.is_finite() || rate <= 0.0 {
        return Duration::ZERO;
    }
    let seconds = f64::from(frames) / rate;
    if !seconds.is_finite() || seconds <= 0.0 {
        return Duration::ZERO;
    }
    Duration::try_from_secs_f64(seconds).unwrap_or(Duration::ZERO)
}

fn sleep_until(next: Instant, degenerate: bool) {
    let now = Instant::now();
    match next.checked_duration_since(now) {
        Some(remaining) if !remaining.is_zero() => thread::sleep(remaining),
        _ if degenerate => thread::yield_now(),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{AudioSink, Device, NullBackend, StreamRequest};
    use std::sync::Arc;

    struct StateLockSink {
        backend: NullBackend,
    }

    impl AudioSink for StateLockSink {
        fn process(&self, _inputs: &[Vec<f32>], _outputs: &mut [Vec<f32>], _frames: u32) {
            // If render holds the backend state lock while invoking the sink, this fails.
            assert!(self.backend.inner.state.try_lock().is_ok(), "audio render took the backend state lock");
        }
    }

    #[test]
    fn render_does_not_take_backend_state_lock() {
        let backend = NullBackend::new(
            vec![Device { name: "Locked".to_string(), rates: vec![48000.0], sizes: vec![128], channels: 1 }],
            Vec::new(),
            false,
        );
        let sink = Arc::new(StateLockSink { backend: backend.clone() });
        let mut stream = backend.open(&StreamRequest::default(), sink).expect("open lock-guard stream");
        assert_eq!(stream.start(), "");
        stream.render();
    }
}

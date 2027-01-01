// SPDX-License-Identifier: AGPL-3.0-or-later
//! `AudioEngine::process`: the device's callback playing the Session's audio half. It allocates nothing, takes no lock and
//! waits for no thread but the plugins' workers, up to its deadline.

use super::usb::{Line, UsbAudio};
use super::MAX_FRAMES;
use crate::channel_map::{ChannelMap, MAX_AUDIO_CHANNELS, USB_PORT};
use crate::controller_surfaces::SurfaceInput;
use crate::fifo::Fifo;
use crate::midi_block::{midi_to_clap, Event as BlockEvent, MidiBlock};
use crate::null_backend::AudioSink;
use oscairn_control::session::{ControllerMidi, MidiClockEvent, SessionAudio, MAX_CLOCK_EVENTS};
use oscairn_engine_core::device_thread::EngineAudio;
use oscairn_engine_core::graph::{apply_output_mode, OutputMode};
use oscairn_engine_core::process::steady_ns;
use oscairn_engine_core::Event;
use std::cell::{Cell, UnsafeCell};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering::*};
use std::sync::{Arc, Mutex, PoisonError, TryLockError};

// This thread's next callback panics outside the Session's block (the tests, below).
#[cfg(test)]
thread_local!(static PANIC_IN_CALLBACK: Cell<bool> = const { Cell::new(false) });
/// `realtime.h`'s `mixingReserve`: the part of a callback no worker is waited for in.
const MIXING_RESERVE: f64 = 0.15;
const CHANNELS: usize = MAX_AUDIO_CHANNELS as usize;

thread_local!(static IN_CALLBACK: Cell<bool> = const { Cell::new(false) });
/// Where the audio callback's last panic was, until `callback_panic` takes it: the file's end and the line.
static PANICKED: Mutex<([u8; 64], usize, u32)> = Mutex::new(([0; 64], 0, 0));

/// The engine's panic rule, set by its main: a panic in the audio callback costs its block (`Player`), which needs a build that
/// unwinds; one on any other thread is said and ends the engine, as in a build that aborts, for its supervisor to start again.
/// In the callback it prints nothing and waits for no lock: the control thread says it (`callback_panic`).
pub fn contain_callback_panics() {
    let said = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !IN_CALLBACK.get() {
            said(info);
            std::process::abort();
        }
        note_panic(info);
    }));
}

fn note_panic(info: &std::panic::PanicHookInfo) {
    let mut noted = match PANICKED.try_lock() {
        Ok(noted) => noted,
        Err(TryLockError::Poisoned(noted)) => noted.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    let Some(at) = info.location() else { return };
    let (file, (end, size, line)) = (at.file().as_bytes(), &mut *noted);
    let tail = &file[file.len().saturating_sub(end.len())..];
    end[..tail.len()].copy_from_slice(tail);
    (*size, *line) = (tail.len(), at.line());
}

/// The control thread's: where the callback's last panic was, once.
pub(super) fn callback_panic() -> Option<String> {
    let mut noted = PANICKED.lock().unwrap_or_else(PoisonError::into_inner);
    let (end, size, line) = *noted;
    noted.2 = 0;
    (line > 0).then(|| format!("{}:{line}", String::from_utf8_lossy(&end[..size])))
}

/// An f64 one thread sets and others read.
#[derive(Default)]
pub(super) struct Real(AtomicU64);
impl Real {
    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Relaxed))
    }
    pub fn set(&self, value: f64) {
        self.0.store(value.to_bits(), Relaxed);
    }
}

/// Messages of `W` words from one thread to another, in order (`Fifo` with its slots).
pub(super) struct Ring<const W: usize> {
    fifo: Fifo,
    slots: Box<[[AtomicU64; W]]>,
}
impl<const W: usize> Ring<W> {
    fn new(slots: u16) -> Self {
        Ring { fifo: Fifo::new(i32::from(slots)), slots: (0..slots).map(|_| std::array::from_fn(|_| AtomicU64::new(0))).collect() }
    }
    /// The one producer's. False: full.
    pub fn push(&self, words: [u64; W]) -> bool {
        let room = self.fifo.write(1); // the slot is the reader's once this drops
        let Some(slot) = self.slots.get(room.start_index1 as usize).filter(|_| room.count == 1) else { return false };
        slot.iter().zip(words).for_each(|(to, word)| to.store(word, Relaxed));
        true
    }
    /// The one consumer's: what was there when it began, so a producer that never stops cannot hold it.
    pub fn drain(&self, mut each: impl FnMut([u64; W])) {
        for _ in 0..self.fifo.get_num_ready() {
            let ready = self.fifo.read(1);
            if let Some(slot) = self.slots.get(ready.start_index1 as usize).filter(|_| ready.count == 1) {
                each(std::array::from_fn(|i| slot[i].load(Relaxed)));
            }
        }
    }
}

/// Up to three MIDI bytes, their count and a number beside them, in a word.
fn pack(bytes: &[u8], number: u8) -> u64 {
    let byte = |i: usize| bytes.get(i).copied().unwrap_or(0);
    u64::from_le_bytes([byte(0), byte(1), byte(2), bytes.len().min(3) as u8, number, 0, 0, 0])
}
pub(super) fn unpack(word: u64) -> ([u8; 3], usize, u8) {
    let [a, b, c, size, number, ..] = word.to_le_bytes();
    ([a, b, c], usize::from(size.min(3)), number)
}

/// What the callback shares with the control, MIDI and sender threads: atomics.
pub(super) struct Shared {
    /// The Session plays: the stream open has its channels and the Session its rate. Else the callback is silent.
    pub started: AtomicBool,
    /// The stream open has the audio inputs asked for. Else the graph's input is silent.
    pub captures: AtomicBool,
    pub rate: Real,
    /// Each stream opened: the callback's own counts begin again.
    pub streams: AtomicU32,
    pub callbacks: AtomicU64,
    pub late: AtomicU64,
    pub load: Real,
    /// From a block's start to its sound: when a MIDI message made in it is due.
    pub latency_ms: Real,
    /// The level of the computer's USB audio on its direct path (#436), 0 to 1.
    pub usb_level: Real,
    /// The first of the graph's output channels sent to the computer (#435).
    usb_output: AtomicU32,
    /// Global Main Out folding mode (#1013), used for single-channel hardware output fallback.
    output_mode: AtomicU8,
    /// Why the device's thread is not real-time (an errno), once per stream.
    pub not_realtime: AtomicI32,
    incoming: Ring<2>,       // steady nanoseconds; the message and its source
    pushing: Mutex<()>,      // the MIDI threads', which are several; never the callback's
    overflow: AtomicBool,
    pub outgoing: Ring<3>,   // steady nanoseconds it is due at; the outputs, a bit each; the message
    pub midi_drops: AtomicU64,
}

impl Default for Shared {
    fn default() -> Self {
        Shared {
            started: AtomicBool::default(),
            captures: AtomicBool::new(true),
            rate: Real::default(),
            streams: AtomicU32::default(),
            callbacks: AtomicU64::default(),
            late: AtomicU64::default(),
            load: Real::default(),
            latency_ms: Real::default(),
            usb_level: Real(AtomicU64::new(1f64.to_bits())),
            usb_output: AtomicU32::default(),
            output_mode: AtomicU8::new(OutputMode::Stereo as u8),
            not_realtime: AtomicI32::default(),
            incoming: Ring::new(1024),
            pushing: Mutex::default(),
            overflow: AtomicBool::default(),
            outgoing: Ring::new(4096),
            midi_drops: AtomicU64::default(),
        }
    }
}

impl Shared {
    /// The control thread's: graph output `channel` and the next go to the computer (#435), the main pair where the graph's
    /// `channels` lack it.
    pub fn set_usb_output(&self, channel: u32, channels: u32) {
        self.usb_output.store(if channel < channels { channel } else { 0 }, Relaxed);
    }

    /// The control thread's: global Main Out folding mode (#1013).
    pub fn set_output_mode(&self, mode: OutputMode) {
        self.output_mode.store(mode as u8, Relaxed);
    }

    /// `AudioEngine::incoming`, on a MIDI thread: a message from the input numbered `source`, to the next block if it takes
    /// it, and to the controllers and the Mackie surfaces if a control sent it.
    pub fn incoming(&self, controllers: &ControllerMidi, surfaces: &SurfaceInput, source: u8, bytes: &[u8]) {
        let Some(&status) = bytes.first() else { return };
        let clock = match status {
            0xF8 | 0xFA | 0xFB | 0xFC => true,
            0xF2 => matches!(bytes, [_, 0..=0x7F, 0..=0x7F]), // Song Position whole, or not at all
            _ => false,
        };
        if !clock && midi_to_clap(bytes, 0, 0).is_none() {
            return;
        }
        {
            let _one = self.pushing.lock().unwrap_or_else(PoisonError::into_inner);
            if !self.incoming.push([steady_ns() as u64, pack(bytes, source)]) {
                self.midi_drops.fetch_add(1, Relaxed);
                self.overflow.store(true, Release);
            }
        }
        if matches!(status & 0xF0, 0x80 | 0x90 | 0xB0 | 0xD0 | 0xE0) {
            controllers.push(source, bytes);
            surfaces.midi(source, bytes);
        }
    }
}

struct State {
    session: Option<SessionAudio>, // none until the first stream's rate is known
    map: ChannelMap,
    usb: Option<UsbAudio>,
    notes: MidiBlock,
    events: [Event; 128],
    clocks: Box<[MidiClockEvent]>,
    stream: u32,            // `Shared::streams` when this one's first callback came
    last: i64,              // the last callback's start, steady nanoseconds; 0: none in this stream
    block: i64,             // the last block played, steady nanoseconds
    block_sample: i64,      // where the next block begins
    last_block_sample: i64, // and where the last began
}

/// The sink every stream plays: one at a time, whichever device's thread calls.
pub(super) struct Player {
    state: UnsafeCell<State>,
    thread: EngineAudio,
    busy: AtomicBool,
    pub shared: Arc<Shared>,
    /// Where the computer's USB audio is to go; none: this device takes none.
    pub usb: Option<Arc<Line>>,
    /// What goes to the computer (#435); none: this device sends none.
    pub usb_out: Option<Arc<Line>>,
}
// SAFETY: `state` is reached through `enter` alone, which admits one thread at a time; the rest is atomics.
unsafe impl Sync for Player {}

struct Entered<'a>(&'a Player);
impl Entered<'_> {
    fn state(&mut self) -> &mut State {
        // SAFETY: `busy` is this guard's until it drops, so nothing else reaches the state; `&mut self` lends it once.
        unsafe { &mut *self.0.state.get() }
    }
}
impl Drop for Entered<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Release);
    }
}

impl Player {
    pub fn new(map: ChannelMap) -> Self {
        let usb = UsbAudio::new(map.configuration());
        let line = usb.as_ref().map(UsbAudio::line);
        let usb_out = Line::output(map.configuration());
        let state = State {
            session: None,
            map,
            usb,
            notes: MidiBlock::new(),
            events: [Event::default(); 128],
            clocks: vec![MidiClockEvent::default(); MAX_CLOCK_EVENTS].into(),
            stream: 0,
            last: 0,
            block: 0,
            block_sample: 0,
            last_block_sample: 0,
        };
        Player { state: UnsafeCell::new(state), thread: EngineAudio::new(), busy: AtomicBool::new(false), shared: Arc::default(), usb: line, usb_out }
    }

    fn enter(&self) -> Option<Entered<'_>> {
        (!self.busy.swap(true, Acquire)).then(|| Entered(self)) // made only when it is this call's to drop
    }

    /// The Session's audio half given to the callback, or taken back (none); while no stream plays. False: one does.
    pub fn set_session(&self, session: Option<SessionAudio>) -> bool {
        self.enter().map(|mut entered| entered.state().session = session).is_some()
    }

    /// Update the mapped hardware input channels while no stream plays (#1017). False: a callback is running.
    pub fn set_inputs(&self, inputs: Vec<u32>) -> bool {
        self.enter().map(|mut entered| entered.state().map.set_inputs(inputs)).is_some()
    }
}

fn silence(outputs: &mut [Vec<f32>]) {
    outputs.iter_mut().for_each(|channel| channel.fill(0.0));
}

/// The sample of a clock message that came `after` nanoseconds after the start of the last block, `from` up to `to`: held to
/// that block, whenever the message came. None before there was one.
fn clock_sample(after: i64, rate: f64, from: i64, to: i64) -> Option<i64> {
    (to > from).then(|| from.saturating_add((after as f64 * rate / 1e9).round() as i64).clamp(from, to - 1))
}

fn converted(event: BlockEvent) -> Event {
    match event {
        BlockEvent::Empty => Event::default(),
        BlockEvent::Midi { status, data1, data2, time, port } => Event::midi_at(status, data1, data2, time, port),
        BlockEvent::Note { on, key, velocity, time, channel, port, .. } => Event::note(on, key as i16, velocity, time, channel, port),
        // The block makes no other expression than aftertouch, of a byte 0 to 127.
        BlockEvent::NoteExpression { time, port, channel, key, value, .. } => Event::pressure(time, port, channel, key, (value * 127.0).round() as u8),
    }
}

impl AudioSink for Player {
    /// The device's thread runs the system's own code around this: no panic leaves it.
    fn process(&self, inputs: &[Vec<f32>], outputs: &mut [Vec<f32>], frames: u32) {
        let outside = IN_CALLBACK.replace(true);
        if catch_unwind(AssertUnwindSafe(|| self.play(inputs, outputs, frames))).is_err() {
            silence(outputs);
            if let Some(session) = self.enter().as_mut().and_then(|entered| entered.state().session.as_mut()) {
                session.fail_block(&[], 0); // its messages are lost: what they held is let go
            }
        }
        IN_CALLBACK.set(outside);
    }

    /// The input's own thread at the engine's priority too: at a normal one it overran its two periods under load (#937).
    fn input_thread(&self) {
        if let Err(error) = self.thread.join() {
            self.shared.not_realtime.store(error, Relaxed);
        }
    }
}

impl Player {
    fn play(&self, inputs: &[Vec<f32>], outputs: &mut [Vec<f32>], frames: u32) {
        if frames == 0 {
            return;
        }
        let shared = &*self.shared;
        let Some(mut entered) = self.enter() else { return silence(outputs) };
        let state = entered.state();
        shared.callbacks.fetch_add(1, Relaxed);
        let started = shared.started.load(Acquire); // and with it the rate
        let rate = shared.rate.get().max(1.0);
        let period = (1e9 * f64::from(frames) / rate) as i64;
        let stream = shared.streams.load(Acquire);
        if state.stream != stream {
            state.stream = stream;
            state.last = 0;
            if let Err(error) = self.thread.join() {
                shared.not_realtime.store(error, Relaxed);
            }
        }
        let start = steady_ns();
        if state.last > 0 && start.saturating_sub(state.last) > period.saturating_mul(2) {
            shared.late.fetch_add(1, Relaxed);
        }
        state.last = start;
        #[cfg(test)]
        assert!(!PANIC_IN_CALLBACK.replace(false), "a callback's panic, for the tests");
        let Some(session) = state.session.as_mut().filter(|_| started) else { return silence(outputs) };

        // Notes play now; a clock message keeps its time, in the block before this one.
        let (notes, clocks, mut clock_count) = (&mut state.notes, &mut state.clocks, 0);
        notes.reset();
        let overflow = shared.overflow.swap(false, Acquire);
        let (from, to, block) = (state.last_block_sample, state.block_sample, state.block);
        shared.incoming.drain(|[at, message]| {
            let (bytes, size, source) = unpack(message);
            if bytes[0] < 0xF0 {
                return notes.append(&bytes[..size], source);
            }
            if session.ignores(source) {
                return;
            }
            if let (Some(sample_time), Some(clock)) = (clock_sample((at as i64).saturating_sub(block), rate, from, to), clocks.get_mut(clock_count)) {
                *clock = MidiClockEvent { status: bytes[0], sample_time, song_position: u16::from(bytes[1]) | u16::from(bytes[2]) << 7 };
                clock_count += 1;
            }
        });
        let panic = overflow || notes.dropped > 0;
        if panic {
            shared.midi_drops.fetch_add(u64::from(notes.dropped) + u64::from(notes.count), Relaxed);
            notes.count = 0;
        }
        let count = notes.count as usize;
        for (to, from) in state.events.iter_mut().zip(&notes.events[..count]) {
            *to = converted(*from);
        }

        // RFC 0045: no wait on a worker past this callback's deadline.
        session.set_callback_deadline(start.saturating_add((period as f64 * (1.0 - MIXING_RESERVE)) as i64));
        let mut ins = [None; CHANNELS];
        ins.iter_mut().zip(inputs).for_each(|(slot, channel)| *slot = Some(channel.as_slice()));
        let mut outs = [const { None }; CHANNELS];
        let (ni, no) = (inputs.len().min(CHANNELS), outputs.len().min(CHANNELS));
        outs.iter_mut().zip(outputs).for_each(|(slot, channel)| *slot = Some(channel.as_mut_slice()));
        let latency = shared.latency_ms.get() * 1e6;
        let usb_level = shared.usb_level.get() as f32;
        state.map.set_captures(shared.captures.load(Acquire));
        let (usb, own) = (&mut state.usb, state.map.configuration().inputs.len());
        let callback = frames;
        let (usb_out, usb_output) = (self.usb_out.as_deref(), shared.usb_output.load(Relaxed) as usize);
        state.map.process(&ins[..ni], &mut outs[..no], frames, |ins, outs, frames, offset| {
            let mut from = [std::ptr::null::<f32>(); CHANNELS];
            from.iter_mut().zip(ins).for_each(|(p, channel)| *p = channel.as_ptr());
            let mut to = [std::ptr::null_mut::<f32>(); CHANNELS];
            to.iter_mut().zip(outs.iter_mut()).for_each(|(p, channel)| *p = channel.as_mut_ptr());
            let mut channels = ins.len();
            if let Some(usb) = usb.as_mut() {
                // After the device's own inputs, silent where it has none of them now.
                static SILENT: [f32; MAX_FRAMES as usize] = [0.0; MAX_FRAMES as usize];
                from.iter_mut().take(own).skip(channels).for_each(|p| *p = SILENT.as_ptr());
                channels = own + 2; // of the 256 the configuration was held to
                from[own..channels].iter_mut().zip(usb.read(frames as usize, callback, rate)).for_each(|(p, channel)| *p = channel.as_ptr());
            }
            let (from, to) = (&from[..channels], &to[..outs.len()]);
            let (count, clocks) = if offset == 0 { (count, clock_count) } else { (0, 0) };
            if offset == 0 && panic {
                session.panic_input();
            }
            session.set_heard_at(start.saturating_add((f64::from(offset) * 1e9 / rate + latency) as i64));
            // A panic in the graph costs its block, silent, never the device's thread.
            let played = catch_unwind(AssertUnwindSafe(|| {
                session.process_with(from, to, frames, &state.events[..count], &state.clocks[..clocks], &notes.sources[..count])
            }));
            let played = played.unwrap_or_else(|_| {
                session.fail_block(to, frames);
                false
            });
            // The Performance's sound to the computer (#435), before the computer's own on its direct path, which would echo.
            if let Some(line) = usb_out {
                line.send(outs, usb_output, frames as usize, rate, callback);
            }
            if let Some(usb) = usb.as_mut() {
                usb.play_direct(outs, session.hears_input(USB_PORT), usb_level, rate);
            }
            // Global Main Out folding + single-channel hardware output fallback (#1013):
            // fold stereo Main Out (including direct-to-Main USB audio) on all channel counts when a mono
            // mode is active, and automatically fold Stereo -> MonoSum on 1-channel output devices.
            if outs.len() >= 2 {
                let mode = OutputMode::from_u8(shared.output_mode.load(Relaxed));
                let effective = if no == 1 && mode == OutputMode::Stereo { OutputMode::MonoSum } else { mode };
                if effective != OutputMode::Stereo {
                    let (first, rest) = outs.split_at_mut(1);
                    apply_output_mode(first[0], rest[0], effective);
                }
            }
            // Re-apply output mirroring (#1032) so direct-to-Main USB audio and post-USB OutputMode folding also reach
            // mirrored extra outputs (e.g. Sub in Mirror Main mode). Re-derive fresh raw pointers from `outs` to keep
            // Stacked Borrows / LLVM noalias provenance valid after `usb.play_direct` and `outs.split_at_mut(1)`.
            let mut mirror_to = [std::ptr::null_mut::<f32>(); CHANNELS];
            mirror_to.iter_mut().zip(outs.iter_mut()).for_each(|(p, channel)| *p = channel.as_mut_ptr());
            session.mirror_outputs(&mirror_to[..outs.len()], frames);
            // The last check before the device: a device input or a played recording passes no plugin's output guard.
            for channel in outs.iter_mut() {
                for x in channel.iter_mut().filter(|x| !x.is_finite()) {
                    *x = 0.0;
                }
            }
            for m in session.midi_output() {
                let due = start.saturating_add(((f64::from(offset) + f64::from(m.time)) * 1e9 / rate + latency) as i64);
                if !shared.outgoing.push([due as u64, m.ports, pack(&m.bytes[..usize::from(m.size.min(3))], 0)]) {
                    shared.midi_drops.fetch_add(1, Relaxed);
                }
            }
            played
        });
        session.set_callback_deadline(0);
        state.block = start;
        state.last_block_sample = state.block_sample;
        state.block_sample = state.block_sample.saturating_add(i64::from(frames));
        let end = steady_ns();
        session.block_times(start, end, period);
        shared.load.set(shared.load.get() * 0.95 + 0.05 * (end - start) as f64 / period.max(1) as f64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channel_map::AudioConfiguration;
    use oscairn_control::session::{EndpointKind, InputKind, MidiEndpoint, PartInput};
    use oscairn_control::{JsonRpc, Session};
    use oscairn_engine_core::graph::Port;

    /// A player of device inputs 1 and 0 in a part of their own, to outputs 2 and 0 of three.
    fn through() -> Result<(Session, Player), String> {
        let mut config = AudioConfiguration::default();
        config.set_option("--audio-inputs", "1,0").map_err(|e| e.message())?;
        config.set_option("--audio-outputs", "2,0").map_err(|e| e.message())?;
        let mut session = Session::with_layout(48000.0, 512, vec![Port { id: 0, channels: 2 }], vec![Port { id: 0, channels: 2 }])?;
        session.add_part("In", PartInput { kind: InputKind::Audio, ..PartInput::default() }, None)?;
        session.commit()?;
        let player = Player::new(ChannelMap::new(config, 512).map_err(|_| "no map")?);
        assert!(player.set_session(session.take_audio()));
        player.shared.rate.set(48000.0);
        Ok((session, player))
    }

    #[test]
    fn a_long_callback_plays_whole_through_the_channel_map() -> Result<(), String> {
        let (_session, player) = through()?;
        player.shared.started.store(true, Relaxed);
        const FRAMES: usize = 1300; // two blocks of 512 and a rest
        let input = |channel: usize| (0..FRAMES).map(|i| (i + 1) as f32 / 4096.0 + channel as f32 * 0.5).collect::<Vec<_>>();
        let inputs = [input(0), input(1)];
        let mut outputs = [vec![9.0; FRAMES], vec![9.0; FRAMES], vec![9.0; FRAMES]];
        for _ in 0..20 {
            player.process(&inputs, &mut outputs, FRAMES as u32); // the part's level has risen by the last
        }
        let far = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(far(&outputs[2], &inputs[1]) < 1e-6 && far(&outputs[0], &inputs[0]) < 1e-6, "{} {}", far(&outputs[2], &inputs[1]), far(&outputs[0], &inputs[0]));
        assert!(outputs[1].iter().all(|&x| x == 0.0), "an output no channel maps to is silent");
        Ok(())
    }

    /// Single-channel hardware output device fallback (#1013): channel 0 gets 0.5*(L+R) in Stereo mode
    /// (instead of dropping R) and L in LeftOnly mode.
    #[test]
    fn single_channel_device_folds_stereo_to_mono_sum_and_respects_left_only() -> Result<(), String> {
        let mut config = AudioConfiguration::default();
        config.set_option("--audio-inputs", "0,1").map_err(|e| e.message())?;
        let mut session = Session::with_layout(48000.0, 512, vec![Port { id: 0, channels: 2 }], vec![Port { id: 0, channels: 2 }])?;
        session.add_part("In", PartInput { kind: InputKind::Audio, ..PartInput::default() }, None)?;
        session.commit()?;
        let player = Player::new(ChannelMap::new(config, 512).map_err(|_| "no map")?);
        assert!(player.set_session(session.take_audio()));
        player.shared.rate.set(48000.0);
        player.shared.started.store(true, Relaxed);

        let inputs = [vec![0.8f32; 128], vec![0.2f32; 128]];
        let mut mono_out = [vec![0.0f32; 128]];
        // Default Stereo mode on a 1-channel device -> effective MonoSum: 0.5 * (0.8 + 0.2) = 0.5.
        for _ in 0..20 {
            player.process(&inputs, &mut mono_out, 128);
        }
        assert!((mono_out[0][127] - 0.5).abs() < 1e-5, "expected 0.5*(L+R)=0.5, got {}", mono_out[0][127]);

        // LeftOnly mode on a 1-channel device -> channel 0 gets L = 0.8.
        // Set on the RT shared atomic directly so this unit test does not touch the process data folder.
        player.shared.set_output_mode(OutputMode::LeftOnly);
        player.process(&inputs, &mut mono_out, 128);
        assert!((mono_out[0][127] - 0.8).abs() < 1e-5, "expected L=0.8, got {}", mono_out[0][127]);

        // Stereo (2-ch) device with MonoSum and LeftOnly: folds Main Out without double-attenuating.
        let mut stereo_out = [vec![0.0f32; 128], vec![0.0f32; 128]];
        player.shared.set_output_mode(OutputMode::MonoSum);
        player.process(&inputs, &mut stereo_out, 128);
        assert!((stereo_out[0][127] - 0.5).abs() < 1e-5 && (stereo_out[1][127] - 0.5).abs() < 1e-5, "2-ch MonoSum: L={} R={}", stereo_out[0][127], stereo_out[1][127]);

        player.shared.set_output_mode(OutputMode::LeftOnly);
        player.process(&inputs, &mut stereo_out, 128);
        assert!((stereo_out[0][127] - 0.8).abs() < 1e-5 && (stereo_out[1][127] - 0.8).abs() < 1e-5, "2-ch LeftOnly: L={} R={}", stereo_out[0][127], stereo_out[1][127]);
        Ok(())
    }

    #[test]
    fn a_sample_not_finite_never_reaches_the_device() -> Result<(), String> {
        let (_session, player) = through()?;
        player.shared.started.store(true, Relaxed);
        let mut inputs = [vec![0.25f32; 512], vec![0.25f32; 512]];
        let mut outputs = [vec![9.0; 512], vec![9.0; 512], vec![9.0; 512]];
        for _ in 0..20 {
            player.process(&inputs, &mut outputs, 512); // the part's level has risen by the last
        }
        (inputs[0][7], inputs[0][8], inputs[1][9]) = (f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
        player.process(&inputs, &mut outputs, 512);
        assert!(outputs.iter().flatten().all(|x| x.is_finite()), "the input's NaN and infinities are silence at the device");
        assert!((outputs[0][6] - 0.25).abs() < 1e-6 && outputs[0][7] == 0.0 && outputs[0][8] == 0.0 && outputs[2][9] == 0.0, "only those samples");
        Ok(())
    }

    #[test]
    fn silent_until_started_while_another_plays_and_whatever_the_device_gives() -> Result<(), String> {
        let (_session, player) = through()?;
        let inputs = [vec![0.5; 128], vec![0.5; 128]];
        let quiet = |inputs: &[Vec<f32>], channels: usize| {
            let mut outputs = vec![vec![9.0; 128]; channels];
            player.process(inputs, &mut outputs, 128);
            outputs.iter().flatten().all(|&x| x == 0.0)
        };
        assert!(quiet(&inputs, 3), "not started");
        player.shared.started.store(true, Relaxed);
        for _ in 0..50 {
            quiet(&inputs, 3);
        }
        assert!(!quiet(&inputs, 3), "started");
        {
            let _other = player.enter().ok_or("busy")?;
            assert!(quiet(&inputs, 3), "a second callback at once");
            assert!(!player.set_session(None), "nor is the Session taken from under one");
        }
        assert!(quiet(&inputs[..1], 3) && quiet(&[], 3) && quiet(&inputs, 1), "channels missing");
        assert!(quiet(&[vec![0.5; 3], vec![0.5; 3]], 3), "inputs shorter than the block");
        player.process(&inputs, &mut [], 128);
        player.process(&inputs, &mut [vec![], vec![], vec![]], u32::MAX);
        for rate in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            player.shared.rate.set(rate);
            quiet(&inputs, 3);
        }
        player.shared.rate.set(48000.0);
        assert!(!quiet(&inputs, 3), "and plays on");
        player.shared.captures.store(false, Release);
        assert!(quiet(&inputs[..1], 3), "an input that lacks a channel is not heard at all");
        player.shared.captures.store(true, Release);
        quiet(&inputs, 3);
        assert!(!quiet(&inputs, 3), "and is once it is there");
        Ok(())
    }

    /// A panic in the callback itself, outside the Session's block: it never reaches the device's thread, and the next plays.
    #[test]
    fn a_panic_in_the_callback_costs_that_callback() -> Result<(), String> {
        let (_session, player) = through()?;
        player.shared.started.store(true, Relaxed);
        let play = || {
            let mut outputs = [vec![9.0; 128], vec![9.0; 128], vec![9.0; 128]];
            player.process(&[vec![0.5; 128], vec![0.5; 128]], &mut outputs, 128);
            outputs[2].iter().fold(0f32, |most, x| most.max(x.abs()))
        };
        (0..50).for_each(|_| _ = play());
        assert!(play() > 0.1);
        PANIC_IN_CALLBACK.set(true);
        assert_eq!(play(), 0.0, "silent, and no panic");
        (0..50).for_each(|_| _ = play());
        assert!(play() > 0.1, "it plays on");
        Ok(())
    }

    /// The engine's panic rule in a process of its own, as main sets it: this test again, told to be that process.
    #[test]
    fn a_panic_is_contained_in_the_callback_alone() -> Result<(), String> {
        const CHILD: &str = "OSCAIRN_TEST_PANIC_RULE";
        if std::env::var_os(CHILD).is_none() {
            let me = std::env::current_exe().map_err(|e| e.to_string())?;
            let ran = std::process::Command::new(me).args(["--exact", "audio_host::callback::tests::a_panic_is_contained_in_the_callback_alone", "--nocapture"]).env(CHILD, "1").output();
            let ran = ran.map_err(|e| e.to_string())?;
            let said = String::from_utf8_lossy(&ran.stderr);
            assert!(said.contains("CONTAINED") && said.contains("callback.rs:"), "the callback's was contained, and where it was is told: {said}");
            assert!(!said.contains("a callback's panic") && said.contains("another thread's"), "the callback printed nothing, the other thread did: {said}");
            assert!(!ran.status.success() && !said.contains("WENT ON"), "another thread's ends the engine: {said}");
            return Ok(());
        }
        let (_session, player) = through()?;
        player.shared.started.store(true, Relaxed);
        contain_callback_panics();
        PANIC_IN_CALLBACK.set(true);
        player.process(&[vec![0.5; 128], vec![0.5; 128]], &mut [vec![0.0; 128], vec![0.0; 128], vec![0.0; 128]], 128);
        eprintln!("CONTAINED {:?} then {:?}", callback_panic(), callback_panic());
        let _ = std::thread::spawn(|| panic!("another thread's")).join();
        eprintln!("WENT ON");
        Ok(())
    }

    /// MIDI out of a callback of ten blocks: each clock due at its own sample and the device's latency after it.
    #[test]
    fn midi_out_of_a_long_callback_is_due_at_its_sample() -> Result<(), String> {
        let (mut session, player) = through()?;
        session.set_midi_outputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 5, name: "Module".into(), port: 0 }]);
        let play = br#"{"jsonrpc":"2.0","id":1,"method":"transport.set","params":{"tempo":120,"playing":true,"clockOutputs":[{"kind":"all"}]}}"#;
        let reply = JsonRpc::new().dispatch(&mut session, play);
        assert!(reply.as_ref().is_some_and(|reply| !reply.contains("\"error\"")), "{reply:?}");
        player.shared.latency_ms.set(10.0);
        player.shared.started.store(true, Relaxed);
        let before = steady_ns() as u64;
        player.process(&[vec![0.0; 5000], vec![0.0; 5000]], &mut [vec![0.0; 5000], vec![0.0; 5000], vec![0.0; 5000]], 5000);
        let after = steady_ns() as u64;
        let mut sent = Vec::new();
        player.shared.outgoing.drain(|[due, _, message]| sent.push((due, unpack(message).0[0])));
        assert_eq!(sent.first().map(|(_, status)| *status), Some(0xFA), "Start: {sent:?}");
        // 48 clocks a second: one each 1000 samples.
        let clocks: Vec<u64> = sent.iter().filter(|(_, status)| *status == 0xF8).map(|(due, _)| *due).collect();
        assert_eq!(clocks.len(), 5, "{sent:?}");
        assert!((before + 10_000_000..=after + 10_000_000).contains(&clocks[0]), "the latency after the callback began");
        assert!(clocks.windows(2).all(|pair| (pair[1] - pair[0]).abs_diff(20_833_333) <= 1), "{clocks:?}");
        Ok(())
    }

    #[test]
    fn a_clock_message_keeps_its_time_in_the_last_block() {
        assert_eq!(clock_sample(1_000_000, 48000.0, 1000, 1128), Some(1048));
        assert_eq!(clock_sample(10_416, 48000.0, 1000, 1128), Some(1000), "rounded to the nearest");
        assert_eq!(clock_sample(-5, 48000.0, 1000, 1128), Some(1000));
        assert_eq!(clock_sample(i64::MAX, 48000.0, 1000, 1128), Some(1127));
        assert_eq!(clock_sample(i64::MIN, 1e300, 0, 128), Some(0));
        assert_eq!(clock_sample(0, 48000.0, 0, 0), None, "no block yet");
    }

    #[test]
    fn a_ring_keeps_its_order_and_refuses_what_does_not_fit() {
        let ring = Ring::<2>::new(4);
        let mut got = Vec::new();
        for round in 0..3u64 {
            for i in 0..4 {
                assert!(ring.push([round, i]));
            }
            assert!(!ring.push([9, 9]), "full");
            ring.drain(|words| got.push(words));
        }
        assert_eq!(got, (0..3).flat_map(|round| (0..4).map(move |i| [round, i])).collect::<Vec<_>>());
    }

    #[test]
    fn a_message_packs_with_its_size_and_source() {
        assert_eq!(unpack(pack(&[0x90, 60, 100], 63)), ([0x90, 60, 100], 3, 63));
        assert_eq!(unpack(pack(&[0xD0, 5], 1)), ([0xD0, 5, 0], 2, 1));
        assert_eq!(unpack(u64::MAX), ([255; 3], 3, 255), "a size out of range is held to three");
    }

    /// The block's events as the C++ makes them: note messages raw, aftertouch as pressure with the value it came with.
    #[test]
    fn a_blocks_events_convert_whole() {
        let mut block = MidiBlock::new();
        for value in 0..=127 {
            block.reset();
            block.append(&[0xA3, 61, value], 7);
            assert!(converted(block.events[0]) == Event::pressure(0, 0, 3, 61, value), "{value}");
        }
        block.reset();
        block.append(&[0x91, 60, 100], 7);
        assert!(converted(block.events[0]) == Event::midi(0x91, 60, 100, 0));
    }
}

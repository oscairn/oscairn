// SPDX-License-Identifier: AGPL-3.0-or-later
//! The computer's USB audio (#438): what it plays to this device, a stereo input with a clock of its own, brought to the
//! engine's. It is a port of the graph's input (`USB_PORT`), and goes straight to the main outputs while the Performance
//! playing does not route that port.
//!
//! And the other way (#435): a pair of the Performance's outputs, the main one by default, sent to the computer as its input,
//! without the computer's own sound on the direct path, which would echo. The engine's callback fills a line of its own, and the
//! output's thread takes it with the same resampling, to the output's clock.

use super::callback::Real;
use super::devices::Backend;
use super::MAX_FRAMES;
use crate::channel_map::AudioConfiguration;
use crate::null_backend::{NullInput, NullOutput};
use oscairn_audio_device::core::Ring;
use oscairn_engine_core::device_thread::EngineAudio;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The most frames kept ahead: twice this fit the ring.
const MOST_AHEAD: usize = 1 << 16;
/// The highest rate of the input against the engine's (192 kHz against 44.1 kHz is 4.4).
const MAX_STEP: f64 = 5.0;
const TAPS: usize = 48;
const PHASES: usize = 256;

/// From the input's thread, which fills the ring, to the callback, which empties it.
pub struct Line {
    ring: Arc<Ring>, // interleaved
    rate: Real,
    frames: AtomicU32, // the input's block
}

impl Line {
    fn new() -> Self {
        Line { ring: Arc::new(Ring::new(MOST_AHEAD * 4)), rate: Real::default(), frames: AtomicU32::default() }
    }

    /// The line to the computer (#435), where the device sends it any.
    pub fn output(config: &AudioConfiguration) -> Option<Arc<Line>> {
        (!config.usb_audio_out.is_empty()).then(|| Arc::new(Line::new()))
    }

    /// The engine's callback, this line's one producer: of `outs`, the graph's outputs for a block of `frames` at `rate` in a
    /// callback of `callback`, channel `first` and the next (`first` again where it is the last; the main pair where there is no
    /// `first`), a sample that is no number as silence. A full line, of a computer that stopped taking, drops the block: its
    /// reader begins again with what comes now.
    pub fn send(&self, outs: &[&mut [f32]], first: usize, frames: usize, rate: f64, callback: u32) {
        let first = if first < outs.len() { first } else { 0 };
        let Some(left) = outs.get(first) else { return };
        let right = outs.get(first + 1).unwrap_or(left);
        let frames = frames.min(left.len()).min(right.len());
        self.rate.set(rate);
        self.frames.store(callback, Relaxed);
        let sides = [&left[..frames], &right[..frames]];
        self.ring.write((0..frames * 2).map(|k| sides[k & 1][k >> 1]).map(|x| if x.is_finite() { x } else { 0.0 }));
    }
}

/// The callback's end. Its memory is made with it.
pub struct UsbAudio {
    line: Arc<Line>,
    sinc: Vec<f32>,        // PHASES + 1 rows of TAPS
    recent: [Vec<f32>; 2], // the last TAPS frames taken, then this block's
    block: Vec<f32>,       // this block's, interleaved
    out: [Vec<f32>; 2],
    at: f64,               // where the next frame lies after the last whole one taken, 0 to 1
    ahead: f64,            // how far the frames waiting are from the ones wanted, smoothed
    playing: bool,         // else it waits for enough of them
    heard: bool,           // the Performance played it in the last block, not the direct path
    direct: f32,           // the direct path's gain: 1 while the Performance does not hear it
    level: f32,            // its level (#436), on its way to the one set
    last: [f32; 2],        // the main outputs' last samples
    step: [f32; 2],        // what they jumped by at the last change between the two
    ease: f32,             // how much of that is still taken back
}

/// The input thread at the engine's audio priority (#937); not being real-time leaves it playing, only overrunning sooner.
fn realtime() -> oscairn_audio_device::Join {
    let thread = EngineAudio::new();
    Arc::new(move || {
        let _ = thread.join();
    })
}

/// A windowed sinc at each phase, each row's sum 1.
// shortcut: one filter, for an input near the engine's rate: one much faster aliases above the engine's band. Make it per rate
// for a device that lacks the engine's.
fn sinc() -> Vec<f32> {
    const CUTOFF: f64 = 0.9;
    let mut table = Vec::with_capacity((PHASES + 1) * TAPS);
    for phase in 0..=PHASES {
        let half = (TAPS / 2) as f64;
        let row: [f64; TAPS] = std::array::from_fn(|tap| {
            let x = tap as f64 - (half - 1.0) - phase as f64 / PHASES as f64;
            let (angle, turn) = (std::f64::consts::PI * CUTOFF * x, std::f64::consts::PI * x / half);
            let blackman = 0.42 + 0.5 * turn.cos() + 0.08 * (2.0 * turn).cos();
            if angle == 0.0 { 1.0 } else { angle.sin() / angle * blackman }
        });
        let sum: f64 = row.iter().sum();
        table.extend(row.map(|x| (x / sum) as f32));
    }
    table
}

impl UsbAudio {
    pub fn new(config: &AudioConfiguration) -> Option<Self> {
        (!config.usb_audio.is_empty()).then(|| Self::reading(Arc::new(Line::new())))
    }

    /// The reader of `line`, made off the thread that reads.
    fn reading(line: Arc<Line>) -> Self {
        let taken = MAX_FRAMES as usize * MAX_STEP as usize + 64;
        UsbAudio {
            line,
            sinc: sinc(),
            recent: std::array::from_fn(|_| vec![0.0; TAPS + taken]),
            block: vec![0.0; taken * 2],
            out: std::array::from_fn(|_| vec![0.0; MAX_FRAMES as usize]),
            at: 0.0,
            ahead: 0.0,
            playing: false,
            heard: false,
            direct: 1.0,
            level: 1.0,
            last: [0.0; 2],
            step: [0.0; 2],
            ease: 0.0,
        }
    }

    pub fn line(&self) -> Arc<Line> {
        self.line.clone()
    }

    /// The next `frames` (at most MAX_FRAMES) at the engine's `rate`, of a callback of `callback` in all. Silent until enough
    /// are waiting that neither side's blocks run it dry; the speed then follows how many are. Where they stop coming, or far
    /// too many wait (this side stood still), it fades out and begins again.
    pub fn read(&mut self, frames: usize, callback: u32, rate: f64) -> [&[f32]; 2] {
        let frames = frames.min(MAX_FRAMES as usize);
        self.out.iter_mut().for_each(|out| out[..frames].fill(0.0));
        self.fill(frames, callback, rate);
        let [left, right] = &self.out;
        [&left[..frames], &right[..frames]]
    }

    /// The output to the computer (#435), on its thread: a block of any length at the output's `rate`, from what the engine sent.
    pub fn play_out(&mut self, left: &mut [f32], right: &mut [f32], rate: f64) {
        let callback = u32::try_from(left.len()).unwrap_or(u32::MAX);
        for (left, right) in left.chunks_mut(MAX_FRAMES as usize).zip(right.chunks_mut(MAX_FRAMES as usize)) {
            let [l, r] = self.read(left.len().min(right.len()), callback, rate);
            left[..l.len()].copy_from_slice(l);
            right[..r.len()].copy_from_slice(r);
        }
    }

    fn fill(&mut self, frames: usize, callback: u32, rate: f64) {
        let ring = &self.line.ring;
        let step = self.line.rate.get() / rate;
        if !(step > 0.0 && step <= MAX_STEP) {
            return self.playing = false; // no input yet, or one of a rate not taken
        }
        let block = self.line.frames.load(Relaxed) as usize;
        let wanted = ((3.0 * f64::from(callback) * step) as usize).saturating_add(block.saturating_mul(2)).clamp(256, MOST_AHEAD - 1);
        let mut waiting = ring.available() / 2;
        let starting = !self.playing;
        if starting {
            if waiting < wanted {
                return;
            }
            if waiting > 2 * wanted {
                return ring.skip(waiting * 2); // what stood in a full line since it filled: begun with what comes next
            }
            ring.skip((waiting - wanted) * 2);
            waiting = wanted;
            self.recent.iter_mut().for_each(|channel| channel.fill(0.0));
            (self.at, self.ahead) = (0.0, 0.0);
        }
        // At most 0.2% faster or slower, over seconds: a USB clock is within 0.05% of its rate, and no change of pitch is heard.
        self.ahead += (waiting as f64 - wanted as f64 - self.ahead) * (frames as f64 / (0.5 * rate)).min(1.0);
        let step = step * (1.0 + 0.002 * self.ahead / wanted as f64);
        let end = self.at + frames as f64 * step;
        let taken = (end as usize).min(self.block.len() / 2);
        // The last block there is whole samples for is the one that fades.
        let ending = waiting < 2 * taken || waiting > 2 * wanted;
        let block = &mut self.block[..taken * 2];
        ring.read(block);
        for (c, recent) in self.recent.iter_mut().enumerate() {
            for (to, frame) in recent[TAPS..].iter_mut().zip(block.chunks_exact(2)) {
                *to = if frame[c].abs() <= 16.0 { frame[c] } else { 0.0 }; // not a number, or no sound
            }
        }
        for i in 0..frames {
            let place = self.at + i as f64 * step;
            let first = (place as usize).min(taken);
            let phase = (place - first as f64) * PHASES as f64;
            let row = (phase as usize).min(PHASES - 1);
            let between = (phase - row as f64) as f32;
            let (a, b) = self.sinc[row * TAPS..(row + 2) * TAPS].split_at(TAPS);
            let through = (i + 1) as f32 / frames as f32;
            let (rise, fall) = (if starting { through } else { 1.0 }, if ending { 1.0 - through } else { 1.0 });
            for (out, recent) in self.out.iter_mut().zip(&self.recent) {
                let sum: f32 = recent[first..first + TAPS].iter().zip(a.iter().zip(b)).map(|(x, (a, b))| x * (a + (b - a) * between)).sum();
                out[i] = sum * rise * fall;
            }
        }
        for recent in &mut self.recent {
            recent.copy_within(taken..taken + TAPS, 0);
        }
        self.at = (end - taken as f64).clamp(0.0, 1.0);
        self.playing = !ending;
        if ending {
            ring.skip(ring.available()); // begun again with what comes now, not with a piece of before
        }
    }

    /// The direct path: the block `read` gave added to the main outputs at `level` (0 to 1, #436), unless the Performance
    /// `hears` it itself. Between the two it fades over 5 ms, and so does the step an input's route makes where a Performance
    /// switch begins or cuts it; a change of level takes as long from silence to whole, less for less.
    pub fn play_direct(&mut self, outputs: &mut [&mut [f32]], heard: bool, level: f32, rate: f64) {
        let by = (0.005 * rate).recip() as f32;
        let (was, set) = (self.level, if level.is_finite() { level.clamp(0.0, 1.0) } else { self.level });
        let level = |i: usize| if set > was { (was + by * i as f32).min(set) } else { (was - by * i as f32).max(set) };
        let handed = std::mem::replace(&mut self.heard, heard) != heard;
        let (from, ease) = (self.direct, if handed { 1.0 } else { self.ease });
        let gain = |i: usize| (from + if heard { -by } else { by } * i as f32).clamp(0.0, 1.0);
        let easing = |i: usize| (ease - by * i as f32).max(0.0);
        let frames = outputs.first().map_or(0, |out| out.len());
        (self.direct, self.ease, self.level) = (gain(frames), easing(frames), level(frames));
        let mono = outputs.len() == 1;
        let [left, right] = &self.out;
        for (c, out) in outputs.iter_mut().take(2).enumerate() {
            if (from > 0.0 || self.direct > 0.0) && (was > 0.0 || set > 0.0) {
                for (i, (to, (l, r))) in out.iter_mut().zip(left.iter().zip(right)).enumerate() {
                    *to += gain(i + 1) * level(i + 1) * if mono { 0.5 * (l + r) } else { [*l, *r][c] };
                }
            }
            let Some(&first) = out.first() else { return };
            if handed {
                let step = self.last[c] - first;
                self.step[c] = if step.is_finite() { step } else { 0.0 };
            }
            if ease > 0.0 {
                out.iter_mut().enumerate().for_each(|(i, to)| *to += self.step[c] * easing(i));
            }
            self.last[c] = out[out.len() - 1];
        }
    }
}

enum Input {
    System(oscairn_audio_device::Input),
    Null(NullInput),
    SystemOut(oscairn_audio_device::Stream),
    NullOut(NullOutput),
}

/// The output to the computer opened on the system's devices, stereo, at `rate` where it has it, else at its own; `line` is what
/// it plays, at its thread's real-time priority.
fn open_output(name: &str, rate: f64, frames: u32, line: &Arc<Line>) -> Result<(f64, u32, Input), String> {
    let at = Arc::new(Real::default());
    let process = || -> oscairn_audio_device::core::Process {
        let (mut usb, played, join, mut joined) = (UsbAudio::reading(line.clone()), at.clone(), realtime(), false);
        Box::new(move |_: &[Vec<f32>], outputs: &mut [Vec<f32>], _: u32| {
            if !std::mem::replace(&mut joined, true) {
                join();
            }
            if let [left, right, ..] = outputs {
                usb.play_out(left, right, played.get());
            }
        })
    };
    let request = |rate: f64| oscairn_audio_device::Request { output: name, input: "", output_channels: 2, input_channels: 0, exact_channels: true, rate: rate as u32, frames };
    let (stream, info) = oscairn_audio_device::open(&request(rate), process(), Arc::new(|| {}))
        .or_else(|_| oscairn_audio_device::open(&request(0.0), process(), Arc::new(|| {})))?;
    at.set(f64::from(info.rate));
    stream.start()?;
    Ok((f64::from(info.rate), info.frames, Input::SystemOut(stream)))
}

/// The input itself, or the output to the computer (#435): opened, and opened again when it comes back. Control thread.
pub struct Source {
    name: String,
    line: Arc<Line>,
    out: bool,
    input: Option<Input>,
    tries: u32, // left before the next change of the devices
    retry_at: Instant,
    said: String,
}

impl Source {
    pub fn new(name: &str, line: Arc<Line>) -> Self {
        Source { name: name.into(), line, out: false, input: None, tries: 4, retry_at: Instant::now(), said: String::new() }
    }

    /// The output to the computer (#435), which plays what the engine sends on `line`.
    pub fn output(name: &str, line: Arc<Line>) -> Self {
        Source { out: true, ..Source::new(name, line) }
    }

    pub fn is_open(&self) -> bool {
        self.input.is_some()
    }

    /// Each tick. A computer that is not there is no fault: it is said once in the log.
    pub fn service(&mut self, backend: &Backend, changed: bool, rate: f64, frames: u32) {
        let what = if self.out { "the USB audio to the computer" } else { "the computer's USB audio" };
        let lost = match &self.input {
            Some(Input::System(input)) => input.lost(),
            Some(Input::Null(input)) => input.lost(),
            Some(Input::SystemOut(output)) => output.stats().lost != 0,
            Some(Input::NullOut(output)) => output.lost(),
            None => false,
        };
        if lost {
            self.input = None;
            self.say(format!("{what} ({}) went away", self.name));
        }
        if lost || changed {
            // Looking for a device takes the system a while: a few times after each change, not for ever.
            (self.tries, self.retry_at) = (4, Instant::now());
        }
        if self.input.is_some() || self.tries == 0 || Instant::now() < self.retry_at {
            return;
        }
        (self.tries, self.retry_at) = (self.tries - 1, Instant::now() + Duration::from_millis(1500));
        let opened = match (backend, self.out) {
            (Backend::System(_), false) => oscairn_audio_device::open_input(&self.name, rate as u32, frames, self.line.ring.clone(), realtime())
                .map(|input| (f64::from(input.rate), input.frames, Input::System(input))),
            (Backend::System(_), true) => open_output(&self.name, rate, frames, &self.line),
            (Backend::Null(backend), false) => {
                let ring = self.line.ring.clone();
                let receive = move |samples: &[f32]| {
                    ring.write(samples.iter().copied());
                };
                backend.open_input(&self.name, rate, Arc::new(receive)).map(|input| (input.rate, input.frames, Input::Null(input)))
            }
            (Backend::Null(backend), true) => {
                let mut usb = UsbAudio::reading(self.line.clone());
                let send = move |left: &mut [f32], right: &mut [f32], rate: f64| usb.play_out(left, right, rate);
                backend.open_output(&self.name, rate, Box::new(send)).map(|output| (output.rate, output.frames, Input::NullOut(output)))
            }
        };
        match opened {
            Ok((rate, block, input)) => {
                if !self.out {
                    // The engine's callback says these of what it sends.
                    self.line.frames.store(if block > 0 { block } else { frames }, Relaxed);
                    self.line.rate.set(rate);
                }
                self.input = Some(input);
                self.say(format!("{what} ({}) is open, {rate:.0} Hz", self.name));
            }
            Err(why) => self.say(format!("{what} ({}) is not there: {why}", self.name)),
        }
    }

    fn say(&mut self, what: String) {
        if what != self.said {
            eprintln!("oscairn: {what}");
            self.said = what;
        }
    }
}

#[cfg(test)]
#[path = "usb/tests.rs"]
mod tests;

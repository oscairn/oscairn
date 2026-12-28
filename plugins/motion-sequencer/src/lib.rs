// SPDX-License-Identifier: AGPL-3.0-or-later
//! Oscairn Motion Sequencer: one lane of a motion sequence (#564). It makes no sound: 1 to 16 steps, each a value and
//! a curve through it, played at the tempo or at a speed of its own, set what the user mapped its lane to (RFC 0002), a
//! parameter or a control (RFC 0011). A Part's lanes are instances in that Part; a Super Knob sequence is one that is the
//! Super Knob control's source. plugins/README.md says what each parameter does.
//!
//! The rules follow a MODX's lanes as measured: a lane starts at a note, rests in the middle when bipolar, restarts on
//! the beat in Beat sync, holds its end with Loop off, and smooths with one pole.
use oscairn_plugin::clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR;
use oscairn_plugin::clap_sys::plugin_features::{CLAP_PLUGIN_FEATURE_NOTE_EFFECT, CLAP_PLUGIN_FEATURE_UTILITY};
use oscairn_plugin::{Block, Descriptor, Event, Host, Lane, Note, NotePort, Param, Params, Plugin, Status, TargetMode};

/// The places of the parameters in PARAMS; each one's id is its place plus 1.
pub const SWITCH: usize = 0;
pub const LOOP: usize = 1;
pub const SYNC: usize = 2;
pub const SPEED: usize = 3;
pub const GRID: usize = 4;
pub const MULTIPLY: usize = 5;
pub const KEY_RESET: usize = 6;
pub const POLARITY: usize = 7;
pub const AMPLITUDE: usize = 8;
pub const SMOOTHING: usize = 9;
pub const LENGTH: usize = 10;
pub const LOOP_START: usize = 11;
pub const DELAY: usize = 12;
pub const FADE_IN: usize = 13;
pub const VELOCITY_LOW: usize = 14;
pub const VELOCITY_HIGH: usize = 15;
pub const CURVE_A: usize = 16;
pub const CURVE_B: usize = 17;
/// The first step's value and the first step's type; 16 of each.
pub const VALUES: usize = 18;
pub const TYPES: usize = 34;
pub const STEPS: usize = 16;

const OFF_ON: &[&str] = &["Off", "On"];
const CURVES: &[&str] = &["Ramp", "Hold", "Custom"];
/// Grid's lengths of a step, in beats (quarter notes).
const GRID_BEATS: [f64; 7] = [1.0 / 8.0, 1.0 / 6.0, 1.0 / 4.0, 1.0 / 3.0, 1.0 / 2.0, 2.0 / 3.0, 1.0];
/// Multiply's factors on it.
const MULTIPLIERS: [f64; 15] = [0.5, 2.0 / 3.0, 0.75, 1.0, 4.0 / 3.0, 1.5, 2.0, 8.0 / 3.0, 3.0, 4.0, 6.0, 8.0, 16.0, 32.0, 64.0];

const fn table() -> [Param; TYPES + STEPS] {
    const VALUE_NAMES: [&str; STEPS] = [
        "Step 1", "Step 2", "Step 3", "Step 4", "Step 5", "Step 6", "Step 7", "Step 8", "Step 9", "Step 10", "Step 11", "Step 12", "Step 13", "Step 14",
        "Step 15", "Step 16",
    ];
    const TYPE_NAMES: [&str; STEPS] = [
        "Step 1 Curve",
        "Step 2 Curve",
        "Step 3 Curve",
        "Step 4 Curve",
        "Step 5 Curve",
        "Step 6 Curve",
        "Step 7 Curve",
        "Step 8 Curve",
        "Step 9 Curve",
        "Step 10 Curve",
        "Step 11 Curve",
        "Step 12 Curve",
        "Step 13 Curve",
        "Step 14 Curve",
        "Step 15 Curve",
        "Step 16 Curve",
    ];
    let mut p = [Param::new(0, "", 0.0, 1.0, 1.0); TYPES + STEPS];
    p[SWITCH] = Param::new(0, "Switch", 0.0, 1.0, 1.0).labels(OFF_ON).module("Motion");
    p[LOOP] = Param::new(0, "Loop", 0.0, 1.0, 1.0).labels(OFF_ON).module("Motion");
    p[SYNC] = Param::new(0, "Sync", 0.0, 2.0, 1.0).labels(&["Off", "Tempo", "Beat"]).module("Timing");
    p[SPEED] = Param::new(0, "Speed", 0.0, 20.0, 4.0).unit("steps/s").module("Timing");
    p[GRID] = Param::new(0, "Grid", 0.0, 6.0, 2.0).labels(&["1/32", "1/16 triplet", "1/16", "1/8 triplet", "1/8", "1/4 triplet", "1/4"]).module("Timing");
    p[MULTIPLY] = Param::new(0, "Unit Multiply", 0.0, 14.0, 3.0)
        .labels(&["50%", "66%", "75%", "100%", "133%", "150%", "200%", "266%", "300%", "400%", "600%", "800%", "1600%", "3200%", "6400%"])
        .module("Timing");
    p[KEY_RESET] = Param::new(0, "Key On Reset", 0.0, 2.0, 1.0).labels(&["Off", "First", "Each"]).module("Timing");
    p[POLARITY] = Param::new(0, "Polarity", 0.0, 1.0, 0.0).labels(&["Unipolar", "Bipolar"]).module("Motion");
    p[AMPLITUDE] = Param::new(0, "Amplitude", 0.0, 1.0, 1.0).module("Motion");
    p[SMOOTHING] = Param::new(0, "Smoothing", 0.0, 1.0, 0.0).unit("s").module("Motion");
    p[LENGTH] = Param::new(0, "Length", 1.0, 16.0, 16.0).stepped().module("Motion");
    p[LOOP_START] = Param::new(0, "Loop Start", 1.0, 16.0, 1.0).stepped().module("Motion");
    p[DELAY] = Param::new(0, "Delay", 0.0, 32.0, 0.0).stepped().unit("steps").module("Timing");
    p[FADE_IN] = Param::new(0, "Fade In", 0.0, 32.0, 0.0).stepped().unit("steps").module("Timing");
    p[VELOCITY_LOW] = Param::new(0, "Velocity Low", 1.0, 127.0, 1.0).stepped().module("Timing");
    p[VELOCITY_HIGH] = Param::new(0, "Velocity High", 1.0, 127.0, 127.0).stepped().module("Timing");
    p[CURVE_A] = Param::new(0, "Curve A", 0.0, 2.0, 0.0).labels(CURVES).module("Motion");
    p[CURVE_B] = Param::new(0, "Curve B", 0.0, 2.0, 1.0).labels(CURVES).module("Motion");
    let mut i = 0;
    while i < STEPS {
        p[VALUES + i] = Param::new(0, VALUE_NAMES[i], 0.0, 1.0, 1.0).module("Steps/Values");
        p[TYPES + i] = Param::new(0, TYPE_NAMES[i], 0.0, 3.0, 0.0).labels(&["A", "B", "A reversed", "B reversed"]).module("Steps/Curves");
        i += 1;
    }
    i = 0;
    while i < p.len() {
        p[i].id = i as u32 + 1;
        i += 1;
    }
    p
}

/// Samples between points of a moving value, at most; a step's start and a restart have one of their own.
const TICK: u32 = 32;
/// Steps and beats closer than this to a boundary are on it: the count of steps is a sum of fractions, the host's beat
/// a fixed-point number.
const EDGE: f64 = 1e-7;
/// A smoothed value this near its end is there.
const SETTLED: f64 = 1e-5;

/// The host's free-running beat (RFC 0032): it runs whether or not the transport plays.
#[derive(Clone, Copy)]
struct Beat {
    /// In beats (quarter notes).
    position: f64,
    /// Beats a minute.
    tempo: f64,
}

impl Beat {
    fn after(self, samples: u32, rate: f64) -> Beat {
        Beat { position: self.position + f64::from(samples) * self.tempo / (60.0 * rate), ..self }
    }
}

pub struct Motion {
    rate: f64,
    /// The beat at the run's start; it goes on from the last in a block that brings none (one split into several calls).
    beat: Option<Beat>,
    /// Curve A's and B's points (Custom): none, or 2 to 128 within 0..1, spread evenly over a step.
    points: [Vec<f64>; 2],
    /// Steps since the sequence last started, the delay's among them.
    age: f64,
    on: bool,
    /// A note has started it since it was made, reset or put to rest by a velocity outside its limits.
    started: bool,
    /// It waits for a start, at its rest.
    resting: bool,
    /// The beat it starts again on (Beat sync).
    pending: Option<f64>,
    /// The held keys, a bit a channel each.
    held: [u16; 128],
    /// The step's value now, and that value smoothed.
    target: f64,
    value: f64,
    snap: bool,
    sent: Option<f64>,
    since: u32, // samples since the last point
    wait: u32,  // and to the next
    idle: bool, // nothing moves until an event
}

fn choice(p: &Params, at: usize) -> usize {
    p.at(at).max(0.0) as usize
}

/// Where a lane rests: the middle when bipolar, else 0.
fn rest(p: &Params) -> f64 {
    if choice(p, POLARITY) == 1 {
        0.5
    } else {
        0.0
    }
}

impl Motion {
    fn clear(&mut self) {
        *self = Motion { points: std::mem::take(&mut self.points), beat: self.beat, ..Motion::resting(self.rate) };
    }
    fn resting(rate: f64) -> Motion {
        Motion {
            rate,
            beat: None,
            points: [Vec::new(), Vec::new()],
            age: 0.0,
            on: false,
            started: false,
            resting: true,
            pending: None,
            held: [0; 128],
            target: 0.0,
            value: 0.0,
            snap: true,
            sent: None,
            since: 0,
            wait: 0,
            idle: false,
        }
    }
    fn start(&mut self) {
        self.age = 0.0;
        self.resting = false;
        self.pending = None;
        self.snap = true;
    }
    /// From the first step: now, or in Beat sync on the next whole beat, going on as it was until then.
    fn restart(&mut self, p: &Params, beat: Option<Beat>) {
        match beat {
            Some(b) if choice(p, SYNC) == 2 => self.pending = Some((b.position - EDGE).ceil()),
            _ => self.start(),
        }
    }
    /// The Switch; turned on, the sequence starts.
    fn switched(&mut self, p: &Params, beat: Option<Beat>) -> bool {
        let on = choice(p, SWITCH) == 1;
        if on && !self.on {
            self.resting = true;
            self.restart(p, beat);
        }
        self.on = on;
        on
    }
    /// How far through a step curve `x` (0..1) is.
    fn curve(&self, p: &Params, b: usize, x: f64) -> f64 {
        match choice(p, CURVE_A + b) {
            1 => 1.0,
            2 if self.points[b].len() > 1 => {
                let points = &self.points[b];
                let at = x * (points.len() - 1) as f64;
                let i = (at as usize).min(points.len() - 2);
                points[i] + (points[i + 1] - points[i]) * (at - i as f64)
            }
            _ => x,
        }
    }
    /// The sequence's value at `age`, unsmoothed; true when it has ended.
    fn at(&self, p: &Params) -> (f64, bool) {
        let rest = rest(p);
        let age = self.age - p.at(DELAY);
        if self.resting || age < -EDGE {
            return (rest, false);
        }
        let length = p.at(LENGTH);
        let mut at = age + EDGE;
        let ended = at >= length && choice(p, LOOP) == 0;
        if at >= length {
            let first = p.at(LOOP_START).min(length) - 1.0;
            at = first + (at - length) % (length - first);
        }
        let (step, x) = if ended { (length as usize - 1, 1.0) } else { (at as usize, (at.fract() - EDGE).max(0.0)) };
        let kind = choice(p, TYPES + step);
        let curve = self.curve(p, kind & 1, if kind >= 2 { 1.0 - x } else { x });
        let fade = p.at(FADE_IN);
        let fade = if fade > 0.0 { (age / fade).clamp(0.0, 1.0) } else { 1.0 };
        (rest + (p.at(VALUES + step) - rest) * curve * p.at(AMPLITUDE) * fade, ended)
    }
    /// Steps a sample.
    fn pace(&self, p: &Params, beat: Option<Beat>) -> f64 {
        let steps = if choice(p, SYNC) == 0 {
            p.at(SPEED) / self.rate
        } else {
            beat.map_or(120.0, |b| b.tempo) / (60.0 * self.rate * GRID_BEATS[choice(p, GRID).min(6)] * MULTIPLIERS[choice(p, MULTIPLY).min(14)])
        };
        steps.clamp(0.0, 1.0)
    }
    /// Sends the value at this sample when it changed, and says when to come back.
    fn point(&mut self, block: &mut Block, at: u32) {
        let beat = self.beat.map(|b| b.after(at, self.rate));
        let p = block.params();
        let on = self.switched(p, beat);
        if let (Some(b), Some(start)) = (beat, self.pending) {
            if b.position >= start - EDGE {
                self.start();
            } else if start - b.position > 1.0 {
                self.pending = Some((b.position - EDGE).ceil()); // the host's beat began again
            }
        }
        // The value moved toward the last target until now; this sample's target counts from here.
        let smoothing = p.at(SMOOTHING) * self.rate;
        if smoothing > 0.0 {
            self.value += (self.target - self.value) * (1.0 - (-f64::from(self.since) / smoothing).exp());
        }
        let (target, ended) = if on { self.at(p) } else { (rest(p), true) };
        self.target = target;
        if smoothing <= 0.0 || self.snap || !on || (ended && (target - self.value).abs() < SETTLED) {
            self.value = target;
        }
        (self.snap, self.since) = (false, 0);
        self.idle = self.value == target && self.pending.is_none() && (ended || self.resting);

        let pace = self.pace(p, beat);
        self.wait = TICK;
        if pace > 0.0 {
            let edge = (((self.age + EDGE).floor() + 1.0 - EDGE - self.age) / pace).ceil();
            self.wait = self.wait.min(edge.max(1.0) as u32);
        }
        if let (Some(b), Some(start)) = (beat, self.pending) {
            let samples = ((start - EDGE - b.position) * 60.0 * self.rate / b.tempo).ceil();
            self.wait = self.wait.min(samples.max(1.0) as u32);
        }
        if self.sent != Some(self.value) && block.param_target(0, TargetMode::Set, self.value, Note::ANY, at) {
            self.sent = Some(self.value);
        }
    }
}

impl Plugin for Motion {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.motion-sequencer",
        name: c"Oscairn Motion Sequencer",
        vendor: c"Oscairn",
        version: c"0.1.3",
        description: c"One lane of a motion sequence, for parameters and controls",
        features: &[CLAP_PLUGIN_FEATURE_NOTE_EFFECT, CLAP_PLUGIN_FEATURE_UTILITY],
        ..Descriptor::DEFAULT
    };
    const PARAMS: &'static [Param] = &table();
    const NOTE_INPUTS: &'static [NotePort] = &[NotePort::CLAP_AND_MIDI];
    const LANES: &'static [Lane] = &[Lane { lane: 0, name: "Motion" }];
    const BEAT_EVENTS: bool = true;

    fn new(_: Host) -> Self {
        Motion::resting(48000.0)
    }
    fn activate(&mut self, rate: f64, _: u32) {
        self.rate = rate;
        self.clear();
    }
    fn reset(&mut self) {
        self.clear();
    }
    fn event(&mut self, event: &Event, block: &mut Block) {
        match *event {
            Event::Beat { beats, tempo } => {
                if tempo.is_finite() && tempo > 0.0 {
                    self.beat = Some(Beat { position: beats as f64 / CLAP_BEATTIME_FACTOR as f64, tempo });
                }
                return;
            }
            Event::NoteOn { note, velocity } => {
                let (key, channel) = (note.key.clamp(0, 127) as usize, 1u16 << note.channel.clamp(0, 15));
                let first = self.held.iter().all(|&k| k == 0);
                self.held[key] |= channel;
                let p = block.params();
                let resets = match choice(p, KEY_RESET) {
                    0 => false,
                    1 => first,
                    _ => true,
                };
                if !self.switched(p, self.beat) || (self.started && !resets) {
                    return;
                }
                let velocity = (velocity * 127.0).round();
                if velocity >= p.at(VELOCITY_LOW) && velocity <= p.at(VELOCITY_HIGH) {
                    self.resting |= !self.started;
                    self.started = true;
                    self.restart(p, self.beat);
                } else {
                    (self.started, self.resting, self.pending) = (false, true, None);
                }
            }
            Event::NoteOff { note, .. } | Event::Choke(note) => {
                let channel = if note.channel < 0 { u16::MAX } else { 1u16 << note.channel.min(15) };
                for (key, held) in self.held.iter_mut().enumerate() {
                    if note.key < 0 || key == note.key as usize {
                        *held &= !channel;
                    }
                }
                return;
            }
            // All sound off and all notes off.
            Event::Midi { data: [status, 120 | 123, _], .. } if status & 0xf0 == 0xb0 => {
                self.held.iter_mut().for_each(|k| *k &= !(1u16 << (status & 15)));
                return;
            }
            Event::Param { .. } => {}
            _ => return,
        }
        self.wait = 0; // a point here
    }
    fn render(&mut self, block: &mut Block) {
        let frames = block.frames() as u32;
        let mut at = 0;
        while at < frames {
            if self.wait == 0 {
                self.point(block, at);
            }
            let run = self.wait.min(frames - at);
            let pace = self.pace(block.params(), self.beat);
            if self.on && !self.resting {
                self.age += pace * f64::from(run);
            }
            self.since += run;
            self.wait -= run;
            at += run;
        }
        self.beat = self.beat.map(|b| b.after(frames, self.rate));
    }
    fn status(&self, _: bool) -> Status {
        if self.idle {
            Status::Sleep
        } else {
            Status::Continue
        }
    }

    // The body: Curve A's points, then Curve B's, each a count (u8, 0 or 2 to 128) and that many f64.
    fn save(&self, body: &mut Vec<u8>) {
        for points in &self.points {
            body.push(points.len() as u8);
            points.iter().for_each(|x| body.extend_from_slice(&x.to_le_bytes()));
        }
    }
    fn load(&mut self, _: u32, mut body: &[u8], _: &Params) -> Result<(), String> {
        let mut read = || -> Result<Vec<f64>, String> {
            let (&count, rest) = body.split_first().ok_or("a curve is missing")?;
            let bytes = rest.get(..usize::from(count) * 8).ok_or("a curve is cut short")?;
            body = &rest[bytes.len()..];
            let points: Vec<f64> = bytes.chunks_exact(8).map(|x| f64::from_le_bytes(x.try_into().unwrap_or_default())).collect();
            if points.len() == 1 || points.len() > 128 || points.iter().any(|x| !(0.0..=1.0).contains(x)) {
                return Err("a curve has 2 to 128 points, each 0 to 1".into());
            }
            Ok(points)
        };
        let points = [read()?, read()?];
        if !body.is_empty() {
            return Err("bytes past the curves".into());
        }
        self.points = points;
        self.wait = 0;
        Ok(())
    }
}

oscairn_plugin::entry!(Motion);

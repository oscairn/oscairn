// SPDX-License-Identifier: AGPL-3.0-or-later
//! The module library (upstream/modular/mt_modular_modules.cpp), and JUCE's Reverb it uses, ported operation for
//! operation: the same float and double arithmetic in the same order, and the C library's math functions, so a
//! render matches the C++ plugin's to the bit on the same system.
use crate::patch::{jlimit, sync_beats, Kind};

/// Samples per control step: modulation is evaluated once per sub-block.
pub const SUB_BLOCK: usize = 16;

const PI: f32 = std::f32::consts::PI;
const TWO_PI: f32 = std::f32::consts::TAU;

/// What a module sees of its voice for one sub-block.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    pub rate: f64,
    /// The note with pitch bend, fractional.
    pub note: f32,
    pub velocity: f32,
    pub bpm: f64,
}

/// `juce::jmax(a, b)`.
#[inline]
fn jmax(a: f32, b: f32) -> f32 {
    if a < b {
        b
    } else {
        a
    }
}

fn note_to_hz(note: f64) -> f64 {
    440.0 * 2f64.powf((note - 69.0) / 12.0)
}

fn decibels_to_gain(db: f32) -> f32 {
    if db > -100.0 {
        10f32.powf(db * 0.05)
    } else {
        0.0
    }
}

/// PolyBLEP residual for a discontinuity at phase 0.
fn poly_blep(t: f64, dt: f64) -> f32 {
    if t < dt {
        let t = t / dt;
        return (t + t - t * t - 1.0) as f32;
    }
    if t > 1.0 - dt {
        let t = (t - 1.0) / dt;
        return (t * t + t + t + 1.0) as f32;
    }
    0.0
}

/// A linear ramp from `a` (exclusive) to `b` (inclusive) over `n` samples.
struct Ramp {
    value: f32,
    step: f32,
}

impl Ramp {
    fn new(a: f32, b: f32, n: usize) -> Ramp {
        Ramp { value: a, step: (b - a) / n.max(1) as f32 }
    }
    fn next(&mut self) -> f32 {
        self.value += self.step;
        self.value
    }
}

/// xorshift32, seeded from the engine's counter.
#[derive(Clone, Copy, Debug)]
pub struct Rng(u32);

impl Rng {
    /// The C++ draws seeds from one counter for the whole process; here each engine has its own, so an instance
    /// renders the same whatever else the process has loaded.
    pub fn new(seeds: &mut u32) -> Rng {
        let state = *seeds | 1;
        *seeds = seeds.wrapping_add(0x6D2B_79F5);
        Rng(state)
    }
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
    fn bipolar(&mut self) -> f32 {
        (self.next() >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0
    }
}

const MAX_UNISON: usize = 7;

pub struct Oscillator {
    phases: [f64; MAX_UNISON],
    dt: [f64; MAX_UNISON],
    cached_note: f64,
    cached_rate: f64,
    cached_copies: i32,
    cached_spread: f32,
    norm: f32,
    valid: bool,
    rng: Rng,
}

pub struct Filter {
    ic1: f32,
    ic2: f32,
    ladder: [f32; 4],
    ladder_out: f32,
    cached: [f32; 4],
    cached_rate: f64,
    g: f32,
    k: f32,
    a1: f32,
    a2: f32,
    a3: f32,
    valid: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

pub struct Envelope {
    stage: Stage,
    level: f32,
    velocity: f32,
}

pub struct Lfo {
    rng: Rng,
    phase: f32,
    held: f32,
    retrigger: bool,
}

pub struct VoiceDelay {
    buffer: Vec<f32>,
    write: usize,
    valid: usize,
    lp: f32,
}

pub struct StereoDelay {
    rate: f64,
    left: Vec<f32>,
    right: Vec<f32>,
    write: usize,
    lp_l: f32,
    lp_r: f32,
}

pub struct Chorus {
    rate: f64,
    left: Vec<f32>,
    right: Vec<f32>,
    write: usize,
    phase: f32,
}

pub struct Saturator {
    rate: f64,
    lp_l: f32,
    lp_r: f32,
}

/// One module instance (one voice's, or an effect's).
pub enum Module {
    Osc(Box<Oscillator>),
    Noise { rng: Rng, lp: f32 },
    Filter(Box<Filter>),
    Formant { bands: [[f32; 2]; 3] },
    Ring { phase: f64 },
    Vca,
    Adsr(Envelope),
    Lfo(Lfo),
    Random { rng: Rng, value: f32 },
    Math,
    Drive,
    Delay(VoiceDelay),
    Crush { held: f32, count: i32 },
    Pan,
    FxDelay(StereoDelay),
    Chorus(Chorus),
    Reverb(Box<Reverb>),
    FxDrive(Saturator),
}

impl Module {
    /// A freshly made module, as `ModuleSpec::create`: it draws its seed (if it has a random source) here.
    pub fn new(kind: Kind, seeds: &mut u32) -> Module {
        match kind {
            Kind::Osc => Module::Osc(Box::new(Oscillator {
                phases: [0.0; MAX_UNISON],
                dt: [0.0; MAX_UNISON],
                cached_note: 0.0,
                cached_rate: 0.0,
                cached_copies: 0,
                cached_spread: 0.0,
                norm: 1.0,
                valid: false,
                rng: Rng::new(seeds),
            })),
            Kind::Noise => Module::Noise { rng: Rng::new(seeds), lp: 0.0 },
            Kind::Filter => Module::Filter(Box::new(Filter {
                ic1: 0.0,
                ic2: 0.0,
                ladder: [0.0; 4],
                ladder_out: 0.0,
                cached: [0.0; 4],
                cached_rate: 0.0,
                g: 0.0,
                k: 0.0,
                a1: 0.0,
                a2: 0.0,
                a3: 0.0,
                valid: false,
            })),
            Kind::Formant => Module::Formant { bands: [[0.0; 2]; 3] },
            Kind::Ring => Module::Ring { phase: 0.0 },
            Kind::Vca => Module::Vca,
            Kind::Adsr => Module::Adsr(Envelope { stage: Stage::Idle, level: 0.0, velocity: 1.0 }),
            Kind::Lfo => Module::Lfo(Lfo { rng: Rng::new(seeds), phase: 0.0, held: 0.0, retrigger: false }),
            Kind::Random => Module::Random { rng: Rng::new(seeds), value: 0.0 },
            Kind::Math => Module::Math,
            Kind::Drive => Module::Drive,
            Kind::Delay => Module::Delay(VoiceDelay { buffer: Vec::new(), write: 0, valid: 0, lp: 0.0 }),
            Kind::Crush => Module::Crush { held: 0.0, count: 0 },
            Kind::Pan => Module::Pan,
            Kind::FxDelay => Module::FxDelay(StereoDelay { rate: 48000.0, left: Vec::new(), right: Vec::new(), write: 0, lp_l: 0.0, lp_r: 0.0 }),
            Kind::Chorus => Module::Chorus(Chorus { rate: 48000.0, left: Vec::new(), right: Vec::new(), write: 0, phase: 0.0 }),
            Kind::Reverb => Module::Reverb(Box::new(Reverb::new())),
            Kind::FxDrive => Module::FxDrive(Saturator { rate: 48000.0, lp_l: 0.0, lp_r: 0.0 }),
        }
    }

    /// How long a silence an effect's delay lines can hold before what they carry comes out, in frames.
    pub fn tail_frames(&self) -> usize {
        match self {
            Module::FxDelay(d) => d.left.len(),
            Module::Chorus(c) => c.left.len(),
            // The combs run side by side, then the all-passes in series; side 1's lines are the longer.
            Module::Reverb(r) => r.combs[1].iter().map(|l| l.buffer.len()).max().unwrap_or(0) + r.all_passes[1].iter().map(|l| l.buffer.len()).sum::<usize>(),
            _ => 0,
        }
    }

    /// [main thread] Sizes buffers for `rate`; may allocate.
    pub fn prepare(&mut self, rate: f64) {
        match self {
            Module::Osc(o) => o.valid = false,
            Module::Filter(f) => f.valid = false,
            Module::Delay(d) => {
                d.buffer = vec![0.0; (rate * 1.0) as usize + 4];
                self.reset();
            }
            Module::FxDelay(d) => {
                d.rate = rate;
                d.left = vec![0.0; (rate * 2.0) as usize + 4];
                d.right = d.left.clone();
                self.reset();
            }
            Module::Chorus(c) => {
                c.rate = rate;
                c.left = vec![0.0; (rate * 0.05) as usize + 4];
                c.right = c.left.clone();
                self.reset();
            }
            Module::Reverb(r) => {
                r.set_rate(rate);
                r.reset();
            }
            Module::FxDrive(s) => s.rate = rate,
            _ => {}
        }
    }

    /// Back to a freshly built module's state (its voice was freed).
    pub fn reset(&mut self) {
        match self {
            Module::Osc(o) => o.phases = [0.0; MAX_UNISON],
            Module::Noise { lp, .. } => *lp = 0.0,
            Module::Filter(f) => {
                f.ic1 = 0.0;
                f.ic2 = 0.0;
                f.ladder = [0.0; 4];
                f.ladder_out = 0.0;
            }
            Module::Formant { bands } => *bands = [[0.0; 2]; 3],
            Module::Ring { phase } => *phase = 0.0,
            Module::Adsr(e) => {
                e.stage = Stage::Idle;
                e.level = 0.0;
            }
            Module::Lfo(l) => {
                l.phase = 0.0;
                l.held = l.rng.bipolar();
            }
            Module::Random { value, .. } => *value = 0.0,
            Module::Delay(d) => {
                d.valid = 0; // unwritten places read as zero
                d.write = 0;
                d.lp = 0.0;
            }
            Module::Crush { held, count } => {
                *held = 0.0;
                *count = 0;
            }
            Module::FxDelay(d) => {
                d.left.fill(0.0);
                d.right.fill(0.0);
                d.write = 0;
                d.lp_l = 0.0;
                d.lp_r = 0.0;
            }
            Module::Chorus(c) => {
                c.left.fill(0.0);
                c.right.fill(0.0);
                c.write = 0;
                c.phase = 0.0;
            }
            Module::Reverb(r) => r.reset(),
            Module::FxDrive(s) => {
                s.lp_l = 0.0;
                s.lp_r = 0.0;
            }
            Module::Vca | Module::Math | Module::Drive | Module::Pan => {}
        }
    }

    /// `steal`: the voice was still sounding, so phases and levels carry on.
    pub fn note_on(&mut self, c: &Context, steal: bool) {
        match self {
            Module::Osc(o) if !steal => {
                // The first copy starts at 0 for a steady attack; the unison copies at random phases.
                o.phases[0] = 0.0;
                for u in 1..MAX_UNISON {
                    o.phases[u] = 0.5 * f64::from(o.rng.bipolar() + 1.0);
                }
            }
            Module::Adsr(e) => {
                e.stage = Stage::Attack; // from the current level, so a steal does not click
                e.velocity = c.velocity;
            }
            Module::Lfo(l) => l.retrigger = true,
            Module::Random { rng, value } => *value = rng.bipolar(),
            _ => {}
        }
    }

    pub fn note_off(&mut self) {
        if let Module::Adsr(e) = self {
            if e.stage != Stage::Idle {
                e.stage = Stage::Release;
            }
        }
    }

    pub fn is_envelope(&self) -> bool {
        matches!(self, Module::Adsr(_))
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Module::Adsr(e) if e.stage != Stage::Idle)
    }

    /// Sources and processors: `buf` in place. `p0` holds the parameters at the start of the sub-block, `p` at its end.
    pub fn process(&mut self, c: &Context, p0: &[f32], p: &[f32], buf: &mut [f32]) {
        let n = buf.len();
        match self {
            Module::Osc(o) => o.process(c, p0, p, buf),
            Module::Noise { rng, lp } => {
                let coef = 1.0 - 0.98 * p[0];
                let mut level = Ramp::new(p0[1], p[1], n);
                for x in buf.iter_mut() {
                    *lp += (rng.bipolar() - *lp) * coef;
                    *x += level.next() * *lp * (1.0 + 2.0 * p[0]); // dark noise kept audible
                }
            }
            Module::Filter(f) => f.process(c, p, buf),
            Module::Formant { bands } => formant(bands, c, p0, p, buf),
            Module::Ring { phase } => {
                let hz = if p[0] > 0.5 { note_to_hz(f64::from(c.note + p[1])) } else { f64::from(p[2]) };
                let dt = (hz / c.rate).clamp(0.0, 0.45);
                let mut mix = Ramp::new(p0[3], p[3], n);
                for x in buf.iter_mut() {
                    let m = mix.next();
                    let carrier = (TWO_PI * *phase as f32).sin();
                    *x *= 1.0 - m + m * carrier;
                    *phase += dt;
                    if *phase >= 1.0 {
                        *phase -= 1.0;
                    }
                }
            }
            Module::Vca => {
                let mut gain = Ramp::new(p0[0], p[0], n);
                for x in buf.iter_mut() {
                    *x *= gain.next();
                }
            }
            Module::Math => {
                let (mut gain, mut offset) = (Ramp::new(p0[0], p[0], n), Ramp::new(p0[1], p[1], n));
                let shape = p[2] as i32;
                for x in buf.iter_mut() {
                    let mut v = *x * gain.next() + offset.next();
                    if shape == 1 {
                        v = v.abs();
                    } else if shape == 2 {
                        v = jlimit(-1.0, 1.0, v);
                    }
                    *x = v;
                }
            }
            Module::Drive => {
                let gain = decibels_to_gain(36.0 * p[0]);
                let (fold, bias) = (p[1], p[2]);
                // The offset the bias would add to silence.
                let dc = (1.0 - fold) * bias.tanh() + fold * bias.sin();
                let mut level = Ramp::new(p0[3], p[3], n);
                for x in buf.iter_mut() {
                    let v = gain * *x + bias;
                    *x = level.next() * ((1.0 - fold) * v.tanh() + fold * v.sin() - dc);
                }
            }
            Module::Delay(d) => d.process(c, p0, p, buf),
            Module::Crush { held, count } => {
                let steps = (p[0] - 1.0).exp2();
                let hold = (p[1] as i32).max(1);
                let mut mix = Ramp::new(p0[2], p[2], n);
                for x in buf.iter_mut() {
                    *count += 1;
                    if *count >= hold {
                        *count = 0;
                        *held = (*x * steps).round() / steps;
                    }
                    let m = mix.next();
                    *x = *x * (1.0 - m) + *held * m;
                }
            }
            _ => {}
        }
    }

    /// Modulators: advance `n` samples and give the output (`n` = 0 only reads it).
    pub fn modulate(&mut self, c: &Context, p: &[f32], n: usize) -> f32 {
        match self {
            Module::Adsr(e) => e.modulate(c, p, n),
            Module::Lfo(l) => l.modulate(c, p, n),
            Module::Random { value, .. } => {
                if p[0] > 0.5 {
                    0.5 * (*value + 1.0)
                } else {
                    *value
                }
            }
            _ => 0.0,
        }
    }

    /// Effects: the mixed voices in place, once per block.
    pub fn process_stereo(&mut self, c: &Context, p: &[f32], l: &mut [f32], r: &mut [f32]) {
        match self {
            Module::FxDelay(d) => d.process(c, p, l, r),
            Module::Chorus(ch) => ch.process(p, l, r),
            Module::Reverb(rv) => {
                rv.set_parameters(p[0], p[1], p[2], 0.5 * p[3], 0.5 * (1.0 - p[3])); // JUCE scales wet by 3, dry by 2
                rv.process(l, r);
            }
            Module::FxDrive(s) => {
                let gain = decibels_to_gain(30.0 * p[0]);
                let norm = 1.0 / gain.tanh(); // a full-scale input stays full scale
                let coef = 1.0 - (-TWO_PI * p[1] / s.rate as f32).exp();
                let level = p[2];
                for (x, y) in l.iter_mut().zip(r.iter_mut()) {
                    s.lp_l += ((gain * *x).tanh() * norm - s.lp_l) * coef;
                    s.lp_r += ((gain * *y).tanh() * norm - s.lp_r) * coef;
                    *x = s.lp_l * level;
                    *y = s.lp_r * level;
                }
            }
            _ => {}
        }
    }
}

impl Oscillator {
    fn shape(wave: i32, x: f64, dt: f64, pw: f64) -> f32 {
        match wave {
            0 => (TWO_PI * x as f32).sin(),
            1 => 4.0 * (x as f32 - 0.5).abs() - 1.0,
            2 => (2.0 * x - 1.0) as f32 - poly_blep(x, dt),
            _ => {
                let mut s = if x < pw { 1.0 } else { -1.0 };
                s += poly_blep(x, dt);
                s -= poly_blep((x + 1.0 - pw) % 1.0, dt);
                s
            }
        }
    }

    fn process(&mut self, c: &Context, p0: &[f32], p: &[f32], buf: &mut [f32]) {
        let wave = p[0] as i32;
        let mode = p[5] as i32;
        let copies = (p[7] as i32).clamp(1, MAX_UNISON as i32);
        let note = f64::from(c.note + p[1]) + f64::from(p[2]) * 0.01;
        let pw = f64::from(p[3]);
        let pm = p[6];
        if !self.valid || self.cached_note != note || self.cached_rate != c.rate || self.cached_copies != copies || self.cached_spread != p[8] {
            for u in 0..copies as usize {
                let cents = if copies == 1 { 0.0 } else { f64::from(p[8]) * (2.0 * u as f64 / f64::from(copies - 1) - 1.0) };
                self.dt[u] = (note_to_hz(note + cents * 0.01) / c.rate).clamp(0.0, 0.45);
            }
            self.norm = 1.0 / (copies as f32).sqrt();
            self.cached_note = note;
            self.cached_rate = c.rate;
            self.cached_copies = copies;
            self.cached_spread = p[8];
            self.valid = true;
        }
        let mut level = Ramp::new(p0[4], p[4], buf.len());
        for x in buf.iter_mut() {
            let offset = if mode == 1 { f64::from(pm * *x) } else { 0.0 };
            let mut s = 0.0f32;
            for u in 0..copies as usize {
                let mut at = self.phases[u];
                if mode == 1 {
                    at += offset;
                    at -= at.floor();
                }
                s += Self::shape(wave, at, self.dt[u], pw);
                self.phases[u] += self.dt[u];
                if self.phases[u] >= 1.0 {
                    self.phases[u] -= 1.0;
                }
            }
            let out = level.next() * s * self.norm;
            *x = if mode == 0 { *x + out } else { out };
        }
    }
}

impl Filter {
    fn process(&mut self, c: &Context, p: &[f32], buf: &mut [f32]) {
        // The exact state-variable coefficients, worked out again only when what they come from changes.
        let controls = [c.note, p[1], p[2], p[3]];
        if !self.valid || self.cached_rate != c.rate || controls != self.cached {
            let sr = c.rate as f32;
            let fc = jlimit(10.0, 0.45 * sr, p[1] * (p[3] * (c.note - 60.0) / 12.0).exp2());
            self.g = (PI * fc / sr).tan();
            self.k = 2.0 - 1.96 * p[2];
            self.a1 = 1.0 / (1.0 + self.g * (self.g + self.k));
            self.a2 = self.g * self.a1;
            self.a3 = self.g * self.a2;
            self.cached_rate = c.rate;
            self.cached = controls;
            self.valid = true;
        }
        let mode = p[0] as i32;
        if mode == 4 {
            // Four one-pole stages with saturated, one-sample-late feedback: a 24 dB/oct ladder low-pass.
            let a = self.g / (1.0 + self.g);
            let k = 3.9 * p[2];
            let gain = 1.0 + 0.5 * k; // resonance thins the low end; some given back
            for x in buf.iter_mut() {
                let mut u = (*x * gain - k * self.ladder_out).tanh();
                for z in &mut self.ladder {
                    let v = (u - *z) * a;
                    let y = v + *z;
                    *z = y + v;
                    u = y;
                }
                self.ladder_out = u;
                *x = u;
            }
            return;
        }
        for x in buf.iter_mut() {
            let input = *x;
            let v3 = input - self.ic2;
            let v1 = self.a1 * self.ic1 + self.a2 * v3;
            let v2 = self.ic2 + self.a2 * self.ic1 + self.a3 * v3;
            self.ic1 = 2.0 * v1 - self.ic1;
            self.ic2 = 2.0 * v2 - self.ic2;
            *x = match mode {
                0 => v2,
                1 => v1,
                2 => input - self.k * v1 - v2,
                _ => input - self.k * v1,
            };
        }
    }
}

/// Three band-passes at the formants of a sung vowel, morphing A, E, I, O, U.
fn formant(bands: &mut [[f32; 2]; 3], c: &Context, p0: &[f32], p: &[f32], buf: &mut [f32]) {
    // Formant frequencies (Hz) and levels of A, E, I, O, U (an adult male voice).
    const FREQ: [[f32; 3]; 5] = [[800.0, 1150.0, 2900.0], [400.0, 1600.0, 2700.0], [270.0, 2140.0, 2950.0], [450.0, 800.0, 2830.0], [325.0, 700.0, 2530.0]];
    const LEVEL: [[f32; 3]; 5] = [[1.0, 0.5, 0.25], [1.0, 0.35, 0.3], [1.0, 0.25, 0.3], [1.0, 0.55, 0.15], [1.0, 0.4, 0.1]];
    let v = jlimit(0.0, 4.0, p[0]);
    let i0 = (v as i32).min(3) as usize;
    let t = v - i0 as f32;
    let shift = (p[1] / 12.0).exp2();
    let sr = c.rate as f32;
    let k = 1.0 / (3.0 + 17.0 * p[2]); // narrower bands as Resonance rises
    let (mut a1, mut a2, mut a3, mut amp) = ([0f32; 3], [0f32; 3], [0f32; 3], [0f32; 3]);
    for b in 0..3 {
        let f = jlimit(50.0, 0.45 * sr, (FREQ[i0][b].ln() * (1.0 - t) + FREQ[i0 + 1][b].ln() * t).exp() * shift);
        let g = (PI * f / sr).tan();
        a1[b] = 1.0 / (1.0 + g * (g + k));
        a2[b] = g * a1[b];
        a3[b] = g * a2[b];
        amp[b] = LEVEL[i0][b] * (1.0 - t) + LEVEL[i0 + 1][b] * t;
    }
    let mut mix = Ramp::new(p0[3], p[3], buf.len());
    for x in buf.iter_mut() {
        let input = *x;
        let mut sum = 0.0f32;
        for b in 0..3 {
            let st = &mut bands[b];
            let v3 = input - st[1];
            let v1 = a1[b] * st[0] + a2[b] * v3;
            let v2 = st[1] + a2[b] * st[0] + a3[b] * v3;
            st[0] = 2.0 * v1 - st[0];
            st[1] = 2.0 * v2 - st[1];
            sum += amp[b] * k * v1 * 2.0; // k times a band-pass is unity at its center
        }
        let m = mix.next();
        *x = input * (1.0 - m) + sum * m * 1.5; // the bands keep only part of the energy
    }
}

impl Envelope {
    fn modulate(&mut self, c: &Context, p: &[f32], n: usize) -> f32 {
        let sr = c.rate as f32;
        // Exponential segments reach about 0.1% of the distance in the set time.
        let coef = |seconds: f32| (-6.9 * n as f32 / jmax(1.0, seconds * sr)).exp();
        if n > 0 {
            match self.stage {
                Stage::Idle => {}
                Stage::Attack => {
                    self.level += n as f32 / jmax(1.0, p[0] * sr);
                    if self.level >= 1.0 {
                        self.level = 1.0;
                        self.stage = Stage::Decay;
                    }
                }
                Stage::Decay => {
                    self.level = p[2] + (self.level - p[2]) * coef(p[1]);
                    if (self.level - p[2]).abs() < 1.0e-4 {
                        self.stage = Stage::Sustain;
                    }
                }
                Stage::Sustain => self.level = p[2],
                Stage::Release => {
                    self.level *= coef(p[3]);
                    if self.level < 1.0e-4 {
                        self.stage = Stage::Idle;
                        self.level = 0.0;
                    }
                }
            }
        }
        self.level * (1.0 - p[4] + p[4] * self.velocity)
    }
}

impl Lfo {
    fn modulate(&mut self, c: &Context, p: &[f32], n: usize) -> f32 {
        if self.retrigger {
            self.retrigger = false;
            if p[2] > 0.5 {
                self.phase = 0.0;
                self.held = self.rng.bipolar();
            }
        }
        let beats = sync_beats(p[5] as i32);
        let rate = if beats > 0.0 { (c.bpm / 60.0 / beats) as f32 } else { p[1] };
        self.phase += rate * n as f32 / c.rate as f32;
        if self.phase >= 1.0 {
            self.phase -= self.phase.floor();
            self.held = self.rng.bipolar();
        }
        let v = match p[0] as i32 {
            0 => (TWO_PI * self.phase).sin(),
            1 => 1.0 - 4.0 * (self.phase - 0.5).abs(),
            2 => 2.0 * self.phase - 1.0,
            3 => {
                if self.phase < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            _ => self.held,
        };
        p[4] * if p[3] > 0.5 { 0.5 * (v + 1.0) } else { v }
    }
}

impl VoiceDelay {
    fn process(&mut self, c: &Context, p0: &[f32], p: &[f32], buf: &mut [f32]) {
        let size = self.buffer.len();
        if size < 4 {
            return;
        }
        // Key Track: a comb tuned to the note (Karplus-Strong strings and resonators).
        let sr = c.rate as f32;
        let delay = if p[1] > 0.5 { sr / note_to_hz(f64::from(c.note + p[2])) as f32 } else { p[0] * 0.001 * sr };
        let delay = jlimit(1.0, (size - 2) as f32, delay);
        let fb = p[3];
        let damp = 1.0 - 0.95 * p[4];
        let mut mix = Ramp::new(p0[5], p[5], buf.len());
        for x in buf.iter_mut() {
            let mut read = self.write as f32 - delay;
            if read < 0.0 {
                read += size as f32;
            }
            // read + size may round up to size: i0 is then past the buffer, which only valid <= size guards (as the C++ does).
            let i0 = read as usize;
            let frac = read - i0 as f32;
            let i1 = if i0 + 1 < size { i0 + 1 } else { 0 };
            let a = if i0 < self.valid { self.buffer[i0] } else { 0.0 };
            let b = if i1 < self.valid { self.buffer[i1] } else { 0.0 };
            let y = a + frac * (b - a);
            self.lp += (y - self.lp) * damp;
            self.buffer[self.write] = *x + fb * self.lp;
            self.valid = (self.valid + 1).min(size);
            self.write += 1;
            if self.write >= size {
                self.write = 0;
            }
            let m = mix.next();
            *x = *x * (1.0 - m) + y * m;
        }
    }
}

/// A linear read `d` samples behind `write` in a ring.
fn read_delay(buf: &[f32], write: usize, d: f32) -> f32 {
    let size = buf.len();
    let mut r = write as f32 - d;
    while r < 0.0 {
        r += size as f32;
    }
    let i0 = (r as usize) % size;
    let frac = r - r.floor();
    let i1 = if i0 + 1 < size { i0 + 1 } else { 0 };
    buf[i0] + frac * (buf[i1] - buf[i0])
}

impl StereoDelay {
    fn process(&mut self, c: &Context, p: &[f32], l: &mut [f32], r: &mut [f32]) {
        let size = self.left.len();
        if size < 4 {
            return;
        }
        let beats = sync_beats(p[5] as i32);
        let seconds = if beats > 0.0 { (60.0 / c.bpm * beats) as f32 } else { p[0] * 0.001 };
        let d = jlimit(1.0, size as f32 - 2.0, seconds * self.rate as f32);
        let fb = p[1];
        let damp = 1.0 - 0.9 * p[3];
        let mix = p[4];
        let ping = p[2] > 0.5;
        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            let (yl, yr) = (read_delay(&self.left, self.write, d), read_delay(&self.right, self.write, d));
            self.lp_l += (yl - self.lp_l) * damp;
            self.lp_r += (yr - self.lp_r) * damp;
            if ping {
                // The mono input enters on the left and bounces across.
                self.left[self.write] = 0.5 * (*x + *y) + fb * self.lp_r;
                self.right[self.write] = fb * self.lp_l;
            } else {
                self.left[self.write] = *x + fb * self.lp_l;
                self.right[self.write] = *y + fb * self.lp_r;
            }
            self.write += 1;
            if self.write >= size {
                self.write = 0;
            }
            *x = *x * (1.0 - mix) + yl * mix;
            *y = *y * (1.0 - mix) + yr * mix;
        }
    }
}

impl Chorus {
    fn process(&mut self, p: &[f32], l: &mut [f32], r: &mut [f32]) {
        let size = self.left.len();
        if size < 4 {
            return;
        }
        let ms = self.rate as f32 * 0.001;
        let inc = p[0] / self.rate as f32;
        let depth = 6.0 * p[1];
        let mix = p[2];
        for (x, y) in l.iter_mut().zip(r.iter_mut()) {
            self.left[self.write] = *x;
            self.right[self.write] = *y;
            // Two taps a quarter cycle apart, 12 ms give or take up to 6 ms.
            let dl = (12.0 + depth * (TWO_PI * self.phase).sin()) * ms;
            let dr = (12.0 + depth * (TWO_PI * (self.phase + 0.25)).sin()) * ms;
            let (yl, yr) = (read_delay(&self.left, self.write, dl), read_delay(&self.right, self.write, dr));
            self.write += 1;
            if self.write >= size {
                self.write = 0;
            }
            self.phase += inc;
            if self.phase >= 1.0 {
                self.phase -= 1.0;
            }
            *x = *x * (1.0 - 0.5 * mix) + yl * mix * 0.7;
            *y = *y * (1.0 - 0.5 * mix) + yr * mix * 0.7;
        }
    }
}

/// `JUCE_UNDENORMALISE`: on x86 only, as JUCE builds it.
#[inline]
fn undenormalise(x: &mut f32) {
    if cfg!(any(target_arch = "x86_64", target_arch = "x86")) {
        *x += 0.1;
        *x -= 0.1;
    }
}

/// `juce::SmoothedValue<float>` (linear).
#[derive(Clone, Copy, Default)]
struct Smoothed {
    current: f32,
    target: f32,
    countdown: i32,
    step: f32,
    steps: i32,
}

/// `juce::approximatelyEqual` for floats with its default tolerances.
fn approximately_equal(a: f32, b: f32) -> bool {
    if !(a.is_finite() && b.is_finite()) {
        return a == b;
    }
    let diff = (a - b).abs();
    diff <= f32::MIN_POSITIVE || diff <= f32::EPSILON * a.abs().max(b.abs())
}

impl Smoothed {
    fn reset(&mut self, rate: f64, seconds: f64) {
        self.steps = (seconds * rate).floor() as i32;
        self.current = self.target;
        self.countdown = 0;
    }
    fn set_target(&mut self, v: f32) {
        if approximately_equal(v, self.target) {
            return;
        }
        if self.steps <= 0 {
            self.current = v;
            self.target = v;
            self.countdown = 0;
            return;
        }
        self.target = v;
        self.countdown = self.steps;
        self.step = (self.target - self.current) / self.countdown as f32;
    }
    fn next(&mut self) -> f32 {
        if self.countdown <= 0 {
            return self.target;
        }
        self.countdown -= 1;
        if self.countdown > 0 {
            self.current += self.step;
        } else {
            self.current = self.target;
        }
        self.current
    }
}

/// A comb or all-pass line. Its position survives `clear`, as JUCE's does.
#[derive(Default)]
struct Line {
    buffer: Vec<f32>,
    index: usize,
    last: f32,
}

impl Line {
    fn set_size(&mut self, size: usize) {
        if size != self.buffer.len() {
            self.index = 0;
            self.buffer = vec![0.0; size];
        }
        self.clear();
    }
    fn clear(&mut self) {
        self.last = 0.0;
        self.buffer.fill(0.0);
    }
    fn advance(&mut self) {
        self.index = (self.index + 1) % self.buffer.len();
    }
    fn comb(&mut self, input: f32, damp: f32, feedback: f32) -> f32 {
        let output = self.buffer[self.index];
        self.last = output * (1.0 - damp) + self.last * damp;
        undenormalise(&mut self.last);
        let mut temp = input + self.last * feedback;
        undenormalise(&mut temp);
        self.buffer[self.index] = temp;
        self.advance();
        output
    }
    fn all_pass(&mut self, input: f32) -> f32 {
        let buffered = self.buffer[self.index];
        let mut temp = input + buffered * 0.5;
        undenormalise(&mut temp);
        self.buffer[self.index] = temp;
        self.advance();
        buffered - input
    }
}

/// `juce::Reverb` (Freeverb): eight combs and four all-passes a side, its controls smoothed over 10 ms.
pub struct Reverb {
    gain: f32,
    combs: [[Line; 8]; 2],
    all_passes: [[Line; 4]; 2],
    damping: Smoothed,
    feedback: Smoothed,
    dry: Smoothed,
    wet1: Smoothed,
    wet2: Smoothed,
}

impl Reverb {
    fn new() -> Reverb {
        let mut r = Reverb {
            gain: 0.0,
            combs: Default::default(),
            all_passes: Default::default(),
            damping: Smoothed::default(),
            feedback: Smoothed::default(),
            dry: Smoothed::default(),
            wet1: Smoothed::default(),
            wet2: Smoothed::default(),
        };
        r.set_parameters(0.5, 0.5, 1.0, 0.33, 0.4);
        r.set_rate(44100.0);
        r
    }
    fn set_parameters(&mut self, room: f32, damping: f32, width: f32, wet: f32, dry: f32) {
        let wet = wet * 3.0;
        self.dry.set_target(dry * 2.0);
        self.wet1.set_target(0.5 * wet * (1.0 + width));
        self.wet2.set_target(0.5 * wet * (1.0 - width));
        self.gain = 0.015;
        self.damping.set_target(damping * 0.4);
        self.feedback.set_target(room * 0.28 + 0.7);
    }
    fn set_rate(&mut self, rate: f64) {
        const COMBS: [i32; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
        const ALL_PASSES: [i32; 4] = [556, 441, 341, 225];
        let r = rate as i32;
        for (i, t) in COMBS.iter().enumerate() {
            self.combs[0][i].set_size((r * t / 44100) as usize);
            self.combs[1][i].set_size((r * (t + 23) / 44100) as usize);
        }
        for (i, t) in ALL_PASSES.iter().enumerate() {
            self.all_passes[0][i].set_size((r * t / 44100) as usize);
            self.all_passes[1][i].set_size((r * (t + 23) / 44100) as usize);
        }
        for s in [&mut self.damping, &mut self.feedback, &mut self.dry, &mut self.wet1, &mut self.wet2] {
            s.reset(rate, 0.01);
        }
    }
    fn reset(&mut self) {
        for side in 0..2 {
            self.combs[side].iter_mut().for_each(Line::clear);
            self.all_passes[side].iter_mut().for_each(Line::clear);
        }
    }
    fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        for (l, r) in left.iter_mut().zip(right.iter_mut()) {
            let input = (*l + *r) * self.gain;
            let (mut out_l, mut out_r) = (0.0f32, 0.0f32);
            let damp = self.damping.next();
            let feedback = self.feedback.next();
            for j in 0..8 {
                out_l += self.combs[0][j].comb(input, damp, feedback);
                out_r += self.combs[1][j].comb(input, damp, feedback);
            }
            for j in 0..4 {
                out_l = self.all_passes[0][j].all_pass(out_l);
                out_r = self.all_passes[1][j].all_pass(out_r);
            }
            let dry = self.dry.next();
            let wet1 = self.wet1.next();
            let wet2 = self.wet2.next();
            *l = out_l * wet1 + out_r * wet2 + *l * dry;
            *r = out_r * wet1 + out_l * wet2 + *r * dry;
        }
    }
}

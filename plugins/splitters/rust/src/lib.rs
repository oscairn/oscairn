// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Split and Join (RFC 0011 step 3), ported from plugins/splitters/splitters.cpp to the Rust SDK
// (issue #452). The nodes at either end of a part's split lanes, for the kinds that divide the
// sound itself. Their ports never change; the mode decides what flows through them, so a split can
// change kind without being rewired.
//
// Split: one stereo input, four stereo outputs.
//   Left/right: output 1 carries the left channel on both sides, output 2 the right.
//   Mid/side: output 1 carries mid, (L + R) / 2, output 2 side, (L - R) / 2, each on both sides.
//   Bands: outputs 1 to Bands carry frequency bands from Linkwitz-Riley crossovers (24 dB per
//   octave); summed, the bands give back the input with only a phase change.
// Join: four stereo inputs, one stereo output.
//   Left/right: input 1, folded to mono, becomes the left channel, input 2 the right.
//   Mid/side: input 1 (folded) is mid, input 2 side; L = M + S, R = M - S.
//   Sum: every input added.
// A Split followed by a Join in the same mode gives back the input.
use oscairn_plugin::{AudioPort, Block, Descriptor, Host, Param, Params, Plugin};
use std::ffi::{c_char, CString};

const LANES: usize = 4;
const MODE: u32 = 1;
const BANDS: u32 = 2;
const CROSSOVER_1: u32 = 3;
const CROSSOVER_2: u32 = 4;
const CROSSOVER_3: u32 = 5;

// Split: mode (0 left/right, 1 mid/side, 2 bands), bands, crossovers in Hz (splitters.cpp's splitParameters).
const SPLIT_PARAMS: &[Param] = &[
    Param::new(MODE, "Mode", 0.0, 2.0, 0.0).stepped(),
    Param::new(BANDS, "Bands", 2.0, 4.0, 2.0).stepped(),
    Param::new(CROSSOVER_1, "Crossover 1", 20.0, 20000.0, 200.0),
    Param::new(CROSSOVER_2, "Crossover 2", 20.0, 20000.0, 2000.0),
    Param::new(CROSSOVER_3, "Crossover 3", 20.0, 20000.0, 8000.0),
];
// Join: mode (0 left/right, 1 mid/side, 2 sum) (splitters.cpp's joinParameters).
const JOIN_PARAMS: &[Param] = &[Param::new(MODE, "Mode", 0.0, 2.0, 0.0).stepped()];

const LANE_1: AudioPort = AudioPort { name: "Lane 1", channels: 2 };
const LANE_2: AudioPort = AudioPort { name: "Lane 2", channels: 2 };
const LANE_3: AudioPort = AudioPort { name: "Lane 3", channels: 2 };
const LANE_4: AudioPort = AudioPort { name: "Lane 4", channels: 2 };

// A second-order section (RBJ cookbook), transposed direct form II (splitters.cpp's Biquad).
#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

#[derive(Clone, Copy)]
enum Kind {
    Low,
    High,
    All,
}

impl Biquad {
    const DEFAULT: Biquad = Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: 0.0, z2: 0.0 };

    fn set(&mut self, kind: Kind, frequency: f64, rate: f64) {
        // std::clamp(frequency, 1.0, rate * .49) without panicking when rate is so low that the
        // bounds cross (a valid host rate is far above this, as splitters.cpp requires 1..768000).
        let clamped = if frequency < 1.0 {
            1.0
        } else if rate * 0.49 < frequency {
            rate * 0.49
        } else {
            frequency
        };
        let w = 2.0 * std::f64::consts::PI * clamped / rate;
        let c = w.cos();
        let alpha = w.sin() / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        match kind {
            Kind::Low => {
                self.b0 = (1.0 - c) / 2.0;
                self.b1 = 1.0 - c;
                self.b2 = (1.0 - c) / 2.0;
            }
            Kind::High => {
                self.b0 = (1.0 + c) / 2.0;
                self.b1 = -(1.0 + c);
                self.b2 = (1.0 + c) / 2.0;
            }
            Kind::All => {
                self.b0 = 1.0 - alpha;
                self.b1 = -2.0 * c;
                self.b2 = 1.0 + alpha;
            }
        }
        self.b0 /= a0;
        self.b1 /= a0;
        self.b2 /= a0;
        self.a1 = -2.0 * c / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn run(&mut self, x: f64) -> f64 {
        // splitters.cpp writes these as std::fma, the fused operations mul_add computes, so both
        // builds agree bit for bit on every compiler and CPU.
        let y = self.b0.mul_add(x, self.z1);
        self.z1 = self.z2 + self.b1.mul_add(x, -(self.a1 * y));
        self.z2 = self.b2.mul_add(x, -(self.a2 * y));
        // A decayed tail is flushed to zero before it turns subnormal (slow on most CPUs).
        if self.z1.abs() < 1e-30 {
            self.z1 = 0.0;
        }
        if self.z2.abs() < 1e-30 {
            self.z2 = 0.0;
        }
        y
    }
}

// Up to four bands from three crossovers. Each band below a crossover also passes through that
// crossover's allpass (the sum of its low and high halves), so the bands stay in phase
// (splitters.cpp's Crossover).
#[derive(Clone, Copy)]
struct Crossover {
    low: [[Biquad; 2]; 3],
    high: [[Biquad; 2]; 3],
    all: [[Biquad; 3]; 3],
}

impl Crossover {
    const DEFAULT: Crossover = Crossover { low: [[Biquad::DEFAULT; 2]; 3], high: [[Biquad::DEFAULT; 2]; 3], all: [[Biquad::DEFAULT; 3]; 3] };

    fn set(&mut self, f: &[f64; 3], bands: usize, rate: f64) {
        for c in 0..bands.saturating_sub(1) {
            for s in &mut self.low[c] {
                s.set(Kind::Low, f[c], rate);
            }
            for s in &mut self.high[c] {
                s.set(Kind::High, f[c], rate);
            }
            for b in 0..c {
                self.all[b][c].set(Kind::All, f[c], rate);
            }
        }
    }

    fn run(&mut self, mut x: f64, bands: usize, out: &mut [f64; LANES]) {
        for c in 0..bands.saturating_sub(1) {
            let y = self.low[c][0].run(x);
            out[c] = self.low[c][1].run(y);
            let y = self.high[c][0].run(x);
            x = self.high[c][1].run(y);
        }
        if bands > 0 {
            out[bands - 1] = x;
        }
        for b in 0..bands.saturating_sub(1) {
            for c in (b + 1)..bands.saturating_sub(1) {
                out[b] = self.all[b][c].run(out[b]);
            }
        }
    }
}

struct Core {
    rate: f64,
    crossovers: [Crossover; 2], // per channel
    frequencies: [f64; 3],      // what the crossovers are set to
    bands: u32,
}

impl Core {
    fn new() -> Core {
        Core { rate: 48000.0, crossovers: [Crossover::DEFAULT; 2], frequencies: [0.0; 3], bands: 0 }
    }

    fn clear(&mut self) {
        self.crossovers = [Crossover::DEFAULT; 2];
        self.bands = 0;
    }

    // Crossover::set's sort of the first bands - 1 frequencies, ascending (no allocation).
    fn sort_prefix(v: &mut [f64; 3], count: usize) {
        let count = count.min(3);
        for i in 1..count {
            let x = v[i];
            let mut j = i;
            while j > 0 && x < v[j - 1] {
                v[j] = v[j - 1];
                j -= 1;
            }
            v[j] = x;
        }
    }

    fn update_bands(&mut self, block: &Block, bands: u32) {
        let f = [block.param(CROSSOVER_1), block.param(CROSSOVER_2), block.param(CROSSOVER_3)];
        let mut sorted = f;
        Core::sort_prefix(&mut sorted, (bands as usize).saturating_sub(1)); // crossovers in rising order
                                                                            // shortcut: new crossover frequencies apply at the next block, without smoothing; smooth them if sweeps click.
        if bands != self.bands || sorted != self.frequencies {
            if bands != self.bands {
                self.crossovers = [Crossover::DEFAULT; 2];
            }
            for c in &mut self.crossovers {
                c.set(&sorted, bands as usize, self.rate);
            }
            self.bands = bands;
            self.frequencies = sorted;
        }
    }
}

fn mode_names(split: bool) -> [&'static str; 3] {
    if split {
        ["Left / right", "Mid / side", "Bands"]
    } else {
        ["Left / right", "Mid / side", "Sum"]
    }
}

// C++ state.save's std::to_chars(value, chars_format::general, 17), the same digits and layout as
// printf's "%.17g" (splitters.cpp's state.save).
fn format_general_17(value: f64) -> String {
    let negative = value.is_sign_negative();
    let abs = value.abs();
    if abs == 0.0 {
        return if negative { "-0".to_owned() } else { "0".to_owned() };
    }
    let sci = format!("{abs:.16e}");
    let (mantissa, exponent) = sci.split_once('e').expect("LowerExp writes an exponent");
    let exponent: i32 = exponent.parse().expect("an integer exponent");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if exponent < -4 || exponent >= 17 {
        out.push(digits.as_bytes()[0] as char);
        let rest = digits[1..].trim_end_matches('0');
        if !rest.is_empty() {
            out.push('.');
            out.push_str(rest);
        }
        out.push('e');
        out.push(if exponent < 0 { '-' } else { '+' });
        let e = exponent.unsigned_abs();
        if e < 10 {
            out.push('0');
        }
        out.push_str(&e.to_string());
    } else if exponent >= 0 {
        let int_len = (exponent + 1) as usize;
        out.push_str(&digits[..int_len]);
        let frac = digits[int_len..].trim_end_matches('0');
        if !frac.is_empty() {
            out.push('.');
            out.push_str(frac);
        }
    } else {
        out.push_str("0.");
        for _ in 0..(-exponent - 1) {
            out.push('0');
        }
        out.push_str(digits.trim_end_matches('0'));
    }
    out
}

// splitters.cpp's params.value_to_text.
fn value_text(split: bool, id: u32, value: f64) -> Result<String, ()> {
    if !value.is_finite() {
        return Err(());
    }
    if id == MODE {
        let rounded = value.round();
        let index = if rounded <= 0.0 {
            0
        } else if rounded >= 2.0 {
            2
        } else {
            rounded as usize
        };
        Ok(mode_names(split)[index].to_owned())
    } else if id == BANDS {
        Ok(format!("{value:.0}"))
    } else {
        Ok(if value >= 1000.0 { format!("{:.2} kHz", value / 1000.0) } else { format!("{value:.0} Hz") })
    }
}

unsafe extern "C" {
    fn strtod(nptr: *const c_char, endptr: *mut *mut c_char) -> f64;
}

// splitters.cpp's params.text_to_value: strtod accepts a valid prefix (e.g. "300 Hz" is 300) and
// the value must be finite and inside the parameter's range; it is not rounded or clamped.
fn text_value(split: bool, id: u32, text: &str) -> Result<f64, ()> {
    let table = if split { SPLIT_PARAMS } else { JOIN_PARAMS };
    let p = table.iter().find(|p| p.id == id).ok_or(())?;
    let c = CString::new(text).map_err(|_| ())?;
    let mut end: *mut c_char = std::ptr::null_mut();
    // SAFETY: c is NUL-terminated; strtod reads it and stores a pointer into it.
    let value = unsafe { strtod(c.as_ptr(), &mut end) };
    if end == c.as_ptr().cast_mut() || !value.is_finite() || value < p.min || value > p.max {
        return Err(());
    }
    Ok(value)
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

fn skip_space(b: &[u8], at: &mut usize) {
    while *at < b.len() && is_space(b[*at]) {
        *at += 1;
    }
}

fn hex_digit(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some(u32::from(b - b'0')),
        b'a'..=b'f' => Some(u32::from(b - b'a') + 10),
        b'A'..=b'F' => Some(u32::from(b - b'A') + 10),
        _ => None,
    }
}

// One number as std::istringstream's classic-locale extraction takes it (a valid prefix, leaving the
// rest): decimal, or C99 hex float with optional sign and exponent. libstdc++'s num_get reads only
// "0" of "0x...", while libc++ parses the whole hex float, so follow the platform's C++ library.
fn parse_number(b: &[u8], at: &mut usize) -> Option<f64> {
    skip_space(b, at);
    let start = *at;
    if start >= b.len() {
        return None;
    }
    let mut p = start;
    let negative = match b[p] {
        b'+' => {
            p += 1;
            false
        }
        b'-' => {
            p += 1;
            true
        }
        _ => false,
    };
    let rest = &b[p..];
    let starts_ci = |word: &[u8]| rest.len() >= word.len() && rest[..word.len()].iter().zip(word).all(|(a, w)| a.to_ascii_lowercase() == *w);
    if starts_ci(b"inf") || starts_ci(b"nan") {
        // The caller rejects non-finite values, as splitters.cpp does.
        *at = p + 3;
        return Some(f64::NAN);
    }
    if !cfg!(target_env = "gnu") && rest.len() >= 2 && rest[0] == b'0' && (rest[1] == b'x' || rest[1] == b'X') {
        let mut q = p + 2;
        let mut value = 0.0f64;
        let mut fractional = 0i32;
        let mut any = false;
        let mut dot = false;
        while q < b.len() {
            if b[q] == b'.' && !dot {
                dot = true;
                q += 1;
                continue;
            }
            let Some(d) = hex_digit(b[q]) else { break };
            any = true;
            value = value * 16.0 + f64::from(d);
            if dot {
                fractional += 1;
            }
            q += 1;
        }
        if !any {
            return None;
        }
        let mut exponent = 0i32;
        if q < b.len() && (b[q] == b'p' || b[q] == b'P') {
            let mut r = q + 1;
            let mut negative_exponent = false;
            if r < b.len() && (b[r] == b'+' || b[r] == b'-') {
                negative_exponent = b[r] == b'-';
                r += 1;
            }
            let digits = r;
            let mut e = 0i32;
            while r < b.len() && b[r].is_ascii_digit() {
                e = e.saturating_mul(10).saturating_add(i32::from(b[r] - b'0'));
                r += 1;
            }
            if r > digits {
                exponent = if negative_exponent { -e } else { e };
                q = r;
            }
        }
        let value = value * 2f64.powi(exponent.saturating_sub(4 * fractional));
        *at = q;
        return Some(if negative { -value } else { value });
    }
    let mut digits = 0usize;
    while p < b.len() && b[p].is_ascii_digit() {
        p += 1;
        digits += 1;
    }
    if p < b.len() && b[p] == b'.' {
        p += 1;
        while p < b.len() && b[p].is_ascii_digit() {
            p += 1;
            digits += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if p < b.len() && (b[p] == b'e' || b[p] == b'E') {
        let mut q = p + 1;
        if q < b.len() && (b[q] == b'+' || b[q] == b'-') {
            q += 1;
        }
        let exponent_digits = q;
        while q < b.len() && b[q].is_ascii_digit() {
            q += 1;
        }
        if q > exponent_digits {
            p = q;
        }
    }
    let text = std::str::from_utf8(&b[start..p]).ok()?;
    let value = text.parse::<f64>().ok()?;
    *at = p;
    Some(value)
}

// splitters.cpp's state.load, classic-locale text: the header and the parameter values, nothing
// after them but whitespace; at most 256 bytes and no NUL, as its stream loop reads them.
fn parse_foreign_state(bytes: &[u8], split: bool, params: &Params) -> Result<(), String> {
    if bytes.len() > 256 || bytes.contains(&0) {
        return Err("not a state this plugin saved".into());
    }
    let mut at = 0;
    skip_space(bytes, &mut at);
    let start = at;
    while at < bytes.len() && !is_space(bytes[at]) {
        at += 1;
    }
    let expected: &[u8] = if split { b"oscairn-split-1" } else { b"oscairn-join-1" };
    if &bytes[start..at] != expected {
        return Err("not this plugin's state".into());
    }
    let count = if split { SPLIT_PARAMS.len() } else { JOIN_PARAMS.len() };
    let mut values = [0.0f64; 5];
    for (i, slot) in values.iter_mut().take(count).enumerate() {
        let value = parse_number(bytes, &mut at).ok_or_else(|| "state value".to_owned())?;
        let p = if split { &SPLIT_PARAMS[i] } else { &JOIN_PARAMS[i] };
        if !value.is_finite() || value < p.min || value > p.max {
            return Err("state value out of range".into());
        }
        *slot = value;
    }
    skip_space(bytes, &mut at);
    if at != bytes.len() {
        return Err("state has trailing bytes".into());
    }
    for (i, value) in values.iter().take(count).enumerate() {
        params.set_exact((i + 1) as u32, *value);
    }
    Ok(())
}

pub struct Split {
    core: Core,
}

impl Plugin for Split {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.split",
        name: c"Oscairn Split",
        vendor: c"Oscairn",
        version: c"0.1.2",
        description: c"Divides stereo sound into left and right, mid and side, or frequency bands",
        url: c"https://github.com/oscairn/oscairn",
        features: &[c"audio-effect", c"utility", c"stereo"],
    };
    const PARAMS: &'static [Param] = SPLIT_PARAMS;
    const AUDIO_INPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[LANE_1, LANE_2, LANE_3, LANE_4];
    const EVENTS_BEFORE_RENDER: bool = true;
    const DYNAMIC_PARAM_INFO: bool = false;

    fn new(_host: Host) -> Self {
        Split { core: Core::new() }
    }

    fn buffers_ok(&self, block: &Block) -> bool {
        block.input_has_channel(0, 0) && block.input_has_channel(0, 1) && (0..LANES).all(|p| block.output_has_channel(p, 0) && block.output_has_channel(p, 1))
    }

    fn save_state(&self, params: &Params, out: &mut Vec<u8>) -> bool {
        out.extend_from_slice(b"oscairn-split-1");
        for p in SPLIT_PARAMS {
            out.push(b' ');
            out.extend_from_slice(format_general_17(params.get(p.id)).as_bytes());
        }
        out.push(b'\n');
        true
    }
    fn activate(&mut self, rate: f64, _max_frames: u32) {
        self.core.rate = rate;
        self.core.clear();
    }

    fn reset(&mut self) {
        self.core.clear();
    }

    fn render(&mut self, block: &mut Block) {
        let n = block.frames();
        let mode = block.param(MODE) as i32;
        let bands = if mode == 2 { (block.param(BANDS) as u32).clamp(2, 4) } else { 2 };
        if mode == 2 {
            self.core.update_bands(block, bands);
        }
        if n == 0 {
            return;
        }
        let bands_usize = bands as usize;
        for i in 0..n {
            // The SDK's prefill has copied input port 0 into output port 0 (Lane 1), so Lane 1 holds
            // the input left and right; read both before writing any output, as splitters.cpp does.
            // A NaN or infinite sample is silence: in the filters it would stay for good.
            let finite = |x: f32| if x.is_finite() { f64::from(x) } else { 0.0 };
            let left = match block.output(0, 0) {
                Some(s) => finite(s[i]),
                None => return,
            };
            let right = match block.output(0, 1) {
                Some(s) => finite(s[i]),
                None => return,
            };
            let mut a = [0.0f64; LANES];
            let mut z = [0.0f64; LANES];
            if mode == 0 {
                a[0] = left;
                z[0] = left;
                a[1] = right;
                z[1] = right;
            } else if mode == 1 {
                let m = (left + right) / 2.0;
                let d = (left - right) / 2.0;
                a[0] = m;
                z[0] = m;
                a[1] = d;
                z[1] = d;
            } else {
                self.core.crossovers[0].run(left, bands_usize, &mut a);
                self.core.crossovers[1].run(right, bands_usize, &mut z);
            }
            for k in 0..LANES {
                let Some(ol) = block.output(k, 0) else { return };
                ol[i] = a[k] as f32;
                let Some(orr) = block.output(k, 1) else { return };
                orr[i] = z[k] as f32;
            }
        }
    }

    fn value_to_text(id: u32, value: f64) -> Result<String, ()> {
        value_text(true, id, value)
    }

    fn text_to_value(id: u32, text: &str) -> Result<f64, ()> {
        text_value(true, id, text)
    }

    fn load_foreign(&mut self, bytes: &[u8], params: &Params) -> Result<(), String> {
        parse_foreign_state(bytes, true, params)
    }
}

pub struct Join {
    core: Core,
}

impl Plugin for Join {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"org.oscairn.join",
        name: c"Oscairn Join",
        vendor: c"Oscairn",
        version: c"0.1.2",
        description: c"Joins lanes back into stereo: left and right, mid and side, or a sum",
        url: c"https://github.com/oscairn/oscairn",
        features: &[c"audio-effect", c"utility", c"stereo"],
    };
    const PARAMS: &'static [Param] = JOIN_PARAMS;
    const AUDIO_INPUTS: &'static [AudioPort] = &[LANE_1, LANE_2, LANE_3, LANE_4];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const EVENTS_BEFORE_RENDER: bool = true;
    const DYNAMIC_PARAM_INFO: bool = false;

    fn new(_host: Host) -> Self {
        Join { core: Core::new() }
    }

    fn buffers_ok(&self, block: &Block) -> bool {
        block.input_ports() >= LANES && block.output_has_channel(0, 0) && block.output_has_channel(0, 1)
    }

    fn save_state(&self, params: &Params, out: &mut Vec<u8>) -> bool {
        out.extend_from_slice(b"oscairn-join-1");
        for p in JOIN_PARAMS {
            out.push(b' ');
            out.extend_from_slice(format_general_17(params.get(p.id)).as_bytes());
        }
        out.push(b'\n');
        true
    }
    fn activate(&mut self, rate: f64, _max_frames: u32) {
        self.core.rate = rate;
        self.core.clear();
    }

    fn reset(&mut self) {
        self.core.clear();
    }

    fn render(&mut self, block: &mut Block) {
        let n = block.frames();
        if n == 0 {
            return;
        }
        let mode = block.param(MODE) as i32;
        for i in 0..n {
            let mut il = [0.0f64; LANES];
            let mut ir = [0.0f64; LANES];
            // Input 0 may share its buffers with the output (in place): the SDK's prefill has copied
            // it into output port 0 when they differ, and its input() hides shared channels, so read
            // the output there. A channel missing on an input folds channel 0 into the right, as
            // splitters.cpp's `z ? z[i] : (a ? a[i] : 0)` does.
            let a0 = block.input(0, 0).map(|s| f64::from(s[i]));
            let z0 = block.input(0, 1).map(|s| f64::from(s[i]));
            let has_a0 = block.input_has_channel(0, 0);
            let has_z0 = block.input_has_channel(0, 1);
            let l0 = if has_a0 { a0.or_else(|| block.output(0, 0).map(|s| f64::from(s[i]))).unwrap_or(0.0) } else { 0.0 };
            let r0 = if has_z0 { z0.or_else(|| block.output(0, 1).map(|s| f64::from(s[i]))).unwrap_or(0.0) } else { l0 };
            il[0] = l0;
            ir[0] = r0;
            for k in 1..LANES {
                let a = block.input(k, 0).map(|s| f64::from(s[i]));
                let z = block.input(k, 1).map(|s| f64::from(s[i]));
                il[k] = a.unwrap_or(0.0);
                ir[k] = z.unwrap_or(a.unwrap_or(0.0));
            }
            let (left, right) = if mode == 0 {
                ((il[0] + ir[0]) / 2.0, (il[1] + ir[1]) / 2.0)
            } else if mode == 1 {
                let m = (il[0] + ir[0]) / 2.0;
                let d = (il[1] + ir[1]) / 2.0;
                (m + d, m - d)
            } else {
                (il[0] + il[1] + il[2] + il[3], ir[0] + ir[1] + ir[2] + ir[3])
            };
            let Some(ol) = block.output(0, 0) else { return };
            ol[i] = left as f32;
            let Some(orr) = block.output(0, 1) else { return };
            orr[i] = right as f32;
        }
    }

    fn value_to_text(id: u32, value: f64) -> Result<String, ()> {
        value_text(false, id, value)
    }

    fn text_to_value(id: u32, text: &str) -> Result<f64, ()> {
        text_value(false, id, text)
    }

    fn load_foreign(&mut self, bytes: &[u8], params: &Params) -> Result<(), String> {
        parse_foreign_state(bytes, false, params)
    }
}

oscairn_plugin::entry!(Split, Join);

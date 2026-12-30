// SPDX-License-Identifier: AGPL-3.0-or-later
//! The platform clock (core/engine/src/transport.cpp): tempo, time signature and play position, from its own tempo or
//! following an external MIDI clock (its tempo from the pulse intervals, its position from the pulse count), or a DAW's
//! (HostTransport), over both. Its own tempo and bars can be an Ableton Link session's (LinkTime). Every plugin in a graph
//! gets the same transport for a block. Audio thread; nothing here allocates.

use clap_sys::events::*;
use clap_sys::fixedpoint::{CLAP_BEATTIME_FACTOR, CLAP_SECTIME_FACTOR};
use crate::math;

const PULSES_PER_BEAT: f64 = 24.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ClockSource {
    #[default]
    Internal,
    MidiClock,
}

/// How a tempo ramp moves from the tempo now to its target: straight, exponential or an S-curve, in BPM.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TempoCurve {
    #[default]
    Linear,
    Exponential,
    SCurve,
}

/// A ramp in progress: from `from` to `to` over `total` (seconds, or beats when `beats`), `done` of it past.
#[derive(Clone, Copy, Default)]
struct Ramp {
    from: f64,
    to: f64,
    total: f64,
    done: f64,
    curve: TempoCurve,
    beats: bool,
}

/// A DAW's transport at one sample, as the DAW plugin's formats give it (RFC 0047 step 13). None: the DAW did not say.
/// Any value may come in: `Transport::follow_host` takes what is sound.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HostTransport {
    pub playing: bool,
    pub tempo: Option<f64>,
    /// The position in quarter notes, negative before the song's start.
    pub beats: Option<f64>,
    pub seconds: Option<f64>,
    pub time_signature: Option<(u16, u16)>,
    /// Where a bar starts, in quarter notes, and its number: the bar at the position, or any before it in this meter.
    pub bar_start: f64,
    pub bar_number: i32,
}

/// The farthest position taken from a host, in beats or seconds: months, and few enough that a plugin counting 64ths in
/// an i32 holds it.
const FARTHEST: f64 = 16_777_216.0;

/// An Ableton Link session at a block's first sample (RFC 0012 step 3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkTime {
    pub tempo: f64,
    /// Beats since the session's beat 0, from which everyone counts bars.
    pub beats: f64,
    /// Whether anyone else is there: alone, the session's bars follow the transport's instead.
    pub peers: bool,
}

/// The bars this far from the session's (seconds) jump to them; closer, they drift there, by this part of the time that
/// passes. The drift is more than two devices' clocks differ, and too little to move a note.
const LINK_JUMP: f64 = 0.0005;
const LINK_DRIFT: f64 = 2e-4;

/// The host's transport as followed: sound values, moving on between what the host says.
#[derive(Clone, Copy)]
struct Followed {
    playing: bool,
    tempo: Option<f64>, // none said yet: the Performance's
    beats: f64,
    seconds: Option<f64>, // none said: the beats' at the tempo
    meter: (u16, u16),
    bar_start: f64,
    bar_number: i32,
}

pub struct Transport {
    rate: f64,
    tempo: f64,
    playing: bool,
    now: i64,      // samples since the transport was made
    position: i64, // the internal play position in samples
    // The internal beat position is anchor_beats at anchor_sample (the last tempo change), on at `tempo` from there.
    anchor_sample: i64,
    anchor_beats: f64,
    tsig_num: u16,
    tsig_den: u16,
    source: ClockSource,
    ramping: bool,
    ramp: Ramp,
    clock_running: bool,
    pulses: i64, // the last clock's pulse (24 a beat); -1 before the first
    landing: bool, // the next clock begins `pulses + 1` anew: the time since the last one is no pulse's
    last_pulse: i64,
    intervals: [i64; 24], // the last beat's pulse intervals
    interval_count: usize,
    interval_next: usize,
    host: Option<Followed>, // over the source while there is one
    linked: bool,
    waiting: bool, // started, but not until its place in the bar comes round in the Link session
}

impl Transport {
    pub fn new(rate: f64, tempo: f64) -> Transport {
        Transport {
            rate,
            tempo,
            playing: true,
            now: 0,
            position: 0,
            anchor_sample: 0,
            anchor_beats: 0.0,
            tsig_num: 4,
            tsig_den: 4,
            source: ClockSource::Internal,
            ramping: false,
            ramp: Ramp::default(),
            clock_running: false,
            pulses: -1,
            landing: true,
            last_pulse: 0,
            intervals: [0; 24],
            interval_count: 0,
            interval_next: 0,
            host: None,
            linked: false,
            waiting: false,
        }
    }

    pub fn sample_rate(&self) -> f64 {
        self.rate
    }

    /// Transport::setSampleRate: scales sample positions to keep the beat position, resets clock intervals, and ends any ramp.
    pub fn set_sample_rate(&mut self, rate: f64) {
        if !rate.is_finite() || rate <= 0.0 || rate == self.rate {
            return;
        }
        let scale = rate / self.rate;
        self.position = (self.position as f64 * scale).round() as i64;
        self.anchor_sample = (self.anchor_sample as f64 * scale).round() as i64;
        self.rate = rate;
        self.interval_count = 0;
        self.interval_next = 0;
        self.end_ramp(); // the ramp's length was in seconds or beats at the old rate: it lands on its target
    }

    fn beats_now(&self) -> f64 {
        self.anchor_beats + (self.position - self.anchor_sample) as f64 / self.rate * self.tempo / 60.0
    }

    /// The internal tempo; a change keeps the beat position and applies from there, and ends any ramp.
    pub fn set_tempo(&mut self, bpm: f64) {
        if !bpm.is_finite() || bpm <= 0.0 {
            return;
        }
        self.ramping = false;
        if bpm == self.tempo {
            return;
        }
        self.anchor_beats = self.beats_now();
        self.anchor_sample = self.position;
        self.tempo = bpm;
    }
    /// A glide from the tempo now to `bpm` over `seconds`, along `curve`.
    pub fn ramp_tempo(&mut self, bpm: f64, seconds: f64, curve: TempoCurve) {
        self.start_ramp(Ramp { from: self.tempo, to: bpm, total: seconds, done: 0.0, curve, beats: false });
    }
    /// As ramp_tempo, over `beats` beats.
    pub fn ramp_tempo_beats(&mut self, bpm: f64, beats: f64, curve: TempoCurve) {
        self.start_ramp(Ramp { from: self.tempo, to: bpm, total: beats, done: 0.0, curve, beats: true });
    }
    fn start_ramp(&mut self, ramp: Ramp) {
        if !ramp.to.is_finite() || ramp.to <= 0.0 || !ramp.total.is_finite() {
            return;
        }
        // Anchored here, so the beats already played keep their place.
        self.anchor_beats = self.beats_now();
        self.anchor_sample = self.position;
        self.ramp = ramp;
        self.ramping = ramp.total > 0.0 && ramp.from != ramp.to;
        if !self.ramping {
            self.set_tempo(ramp.to);
        }
    }
    /// A ramp cut short lands on its target.
    fn end_ramp(&mut self) {
        if self.ramping {
            self.tempo = self.ramp.to;
        }
        self.ramping = false;
    }
    fn ramp_value(&self, u: f64) -> f64 {
        let (from, to) = (self.ramp.from, self.ramp.to);
        match self.ramp.curve {
            TempoCurve::Exponential => from * math::pow(to / from, u),
            TempoCurve::SCurve => from + (to - from) * u * u * (3.0 - 2.0 * u),
            TempoCurve::Linear => from + (to - from) * u,
        }
    }
    fn ramp_slope(&self, u: f64) -> f64 {
        let d = self.ramp.to - self.ramp.from;
        match self.ramp.curve {
            TempoCurve::Exponential => self.ramp_value(u) * math::log(self.ramp.to / self.ramp.from),
            TempoCurve::SCurve => d * 6.0 * u * (1.0 - u),
            TempoCurve::Linear => d,
        }
    }
    fn tempo_inc(&self) -> f64 {
        if !self.ramping || self.source != ClockSource::Internal {
            return 0.0;
        }
        let u = self.ramp.done / self.ramp.total;
        let du = if self.ramp.beats { (self.tempo / 60.0 / self.rate) / self.ramp.total } else { (1.0 / self.rate) / self.ramp.total };
        self.ramp_slope(u) * du
    }
    fn step_ramp(&mut self, frames: u32) {
        if !self.ramping {
            return;
        }
        self.ramp.done += if self.ramp.beats { f64::from(frames) / self.rate * self.tempo / 60.0 } else { f64::from(frames) / self.rate };
        if self.ramp.done >= self.ramp.total {
            self.tempo = self.ramp.to;
            self.ramping = false;
            return;
        }
        self.tempo = self.ramp_value(self.ramp.done / self.ramp.total);
    }

    /// A new Performance: from the start again.
    pub fn rewind(&mut self) {
        self.position = 0;
        self.anchor_sample = 0;
        self.anchor_beats = 0.0;
        self.clock_running = false;
        self.pulses = -1;
        self.landing = true;
        self.last_pulse = self.now;
        self.interval_count = 0;
        self.interval_next = 0;
        self.waiting = self.linked;
        self.end_ramp();
    }
    pub fn set_playing(&mut self, playing: bool) {
        self.playing = playing;
    }
    pub fn set_clock_source(&mut self, source: ClockSource) {
        self.source = source;
        self.clock_running = false;
        self.pulses = -1;
        self.landing = true;
        self.interval_count = 0;
        self.interval_next = 0;
        self.end_ramp(); // a ramp only runs on the internal clock
    }

    pub fn tempo(&self) -> f64 {
        if self.source == ClockSource::MidiClock && self.interval_count > 0 {
            let sum: f64 = self.intervals.iter().take(self.interval_count).map(|&i| i as f64).sum();
            let samples_per_pulse = sum / self.interval_count as f64;
            return (60.0 * self.rate / (samples_per_pulse * PULSES_PER_BEAT)).clamp(1.0, 1000.0); // Session::set_tempo's range
        }
        self.tempo
    }
    pub fn playing(&self) -> bool {
        if self.source == ClockSource::MidiClock {
            self.clock_running && !self.landing
        } else {
            self.playing && !self.waiting
        }
    }

    /// An external MIDI clock message (clock, start, continue, stop, song position in sixteenths), stamped with its
    /// sample time on this timeline, fed in order once its time has passed. Start and Continue play from the next clock.
    pub fn midi_clock(&mut self, status: u8, sample_time: i64, song_position: u16) {
        match status {
            0xFA => {
                self.clock_running = true;
                self.pulses = -1;
                self.landing = true;
                self.interval_count = 0;
                self.interval_next = 0;
            }
            0xFB if !self.clock_running => {
                self.clock_running = true;
                self.landing = true;
            }
            0xFC => self.clock_running = false,
            0xF2 => {
                self.pulses = i64::from(song_position) * 6 - 1;
                self.landing |= !self.clock_running; // while it plays the clock goes on unbroken
            }
            0xF8 if self.clock_running => {
                if !self.landing {
                    if sample_time <= self.last_pulse {
                        return;
                    }
                    if let Some(slot) = self.intervals.get_mut(self.interval_next) {
                        *slot = sample_time.saturating_sub(self.last_pulse);
                    }
                    self.interval_next = (self.interval_next + 1) % self.intervals.len();
                    self.interval_count = (self.interval_count + 1).min(self.intervals.len());
                }
                self.landing = false;
                self.pulses += 1;
                self.last_pulse = sample_time;
            }
            _ => {}
        }
    }

    /// What the host says of its transport now, which is followed from here on (moving on by `advance` until it says more);
    /// none: the host has no transport, and the clock source is followed again. A value that is no number, or out of
    /// range where it cannot be clamped, counts as not said; what is not said stays as it was.
    pub fn follow_host(&mut self, host: Option<HostTransport>) {
        self.host = host.map(|h| {
            let last = self.host;
            let position = |p: Option<f64>| p.filter(|p| p.is_finite()).map(|p| p.clamp(-FARTHEST, FARTHEST));
            // Session::set_tempo's range.
            let tempo = h.tempo.filter(|t| t.is_finite() && *t > 0.0).map(|t| t.clamp(1.0, 1000.0)).or(last.and_then(|l| l.tempo));
            let seconds = position(h.seconds);
            let from_seconds = seconds.map(|s| s * tempo.unwrap_or(self.tempo) / 60.0);
            // A Standard MIDI File's: a byte, over a power of two.
            let meter = h.time_signature.filter(|&(n, d)| (1..=255).contains(&n) && d.is_power_of_two() && d <= 128);
            Followed {
                playing: h.playing,
                tempo,
                beats: position(h.beats).or(position(from_seconds)).or(last.map(|l| l.beats)).unwrap_or(0.0),
                seconds,
                meter: meter.or(last.map(|l| l.meter)).unwrap_or((self.tsig_num, self.tsig_den)),
                bar_start: position(Some(h.bar_start)).unwrap_or(0.0),
                bar_number: h.bar_number,
            }
        });
    }
    /// Whether a host is followed and plays.
    pub fn host_playing(&self) -> bool {
        self.host.is_some_and(|h| h.playing)
    }

    /// The Link session as the next `frames` start, before every block that follows it; none: Link is not followed. The
    /// tempo is the session's. With peers a start waits for the transport's place in the bar to come round in the session, and
    /// what plays keeps its bar, moved to the session's downbeat the nearest way.
    pub fn follow_link(&mut self, link: Option<LinkTime>, frames: u32) {
        let link = link.filter(|l| l.tempo.is_finite() && l.tempo > 0.0 && l.beats.is_finite());
        self.linked = link.is_some();
        let Some(l) = link else {
            self.waiting = false;
            return;
        };
        self.set_tempo(l.tempo); // and no ramp
        if !self.playing {
            self.waiting = true;
            return;
        }
        let bar = f64::from(self.tsig_num) * 4.0 / f64::from(self.tsig_den);
        let block = f64::from(frames) / self.rate * self.tempo / 60.0;
        let beats = self.beats_now();
        if self.waiting {
            if l.peers {
                let until = (beats - l.beats).rem_euclid(bar);
                // A block early, just before its place, rather than past it when the next one comes a little late.
                if until >= 2.0 * block {
                    return;
                }
                self.move_to(beats - until);
            }
            self.waiting = false;
        } else if l.peers {
            let off = l.beats - beats;
            let off = off - (off / bar).round() * bar;
            let most = if off.abs() * 60.0 / self.tempo > LINK_JUMP { bar } else { block * LINK_DRIFT };
            self.move_to(beats + off.clamp(-most, most));
        }
    }
    fn move_to(&mut self, beats: f64) {
        self.anchor_beats = beats;
        self.anchor_sample = self.position;
    }

    /// The CLAP transport for a block starting now.
    pub fn current(&self) -> clap_event_transport {
        let bpm = self.tempo();
        let beats = if self.source == ClockSource::MidiClock {
            // The last pulse's position, moved on at the estimated tempo but never past the next expected pulse.
            let last = (self.pulses + i64::from(self.landing)).max(0) as f64 / PULSES_PER_BEAT;
            let elapsed = if self.playing() { self.now.saturating_sub(self.last_pulse) as f64 / self.rate * bpm / 60.0 } else { 0.0 };
            last + elapsed.clamp(0.0, 1.0 / PULSES_PER_BEAT)
        } else {
            self.anchor_beats + (self.position - self.anchor_sample) as f64 / self.rate * bpm / 60.0
        };
        let seconds = if self.source == ClockSource::Internal { self.position as f64 / self.rate } else { beats * 60.0 / bpm };
        let bar_beats = f64::from(self.tsig_num) * 4.0 / f64::from(self.tsig_den.max(1));
        let bar = (beats / bar_beats).floor() as i32;
        let own = clap_event_transport {
            header: clap_event_header {
                size: std::mem::size_of::<clap_event_transport>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                type_: CLAP_EVENT_TRANSPORT,
                flags: 0,
            },
            flags: CLAP_TRANSPORT_HAS_TEMPO
                | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
                | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE
                | CLAP_TRANSPORT_HAS_TIME_SIGNATURE
                | if self.playing() { CLAP_TRANSPORT_IS_PLAYING } else { 0 },
            song_pos_beats: (beats * CLAP_BEATTIME_FACTOR as f64).round() as i64,
            song_pos_seconds: (seconds * CLAP_SECTIME_FACTOR as f64).round() as i64,
            tempo: bpm,
            tempo_inc: self.tempo_inc(),
            loop_start_beats: 0,
            loop_end_beats: 0,
            loop_start_seconds: 0,
            loop_end_seconds: 0,
            bar_start: (f64::from(bar) * bar_beats * CLAP_BEATTIME_FACTOR as f64).round() as i64,
            bar_number: bar,
            tsig_num: self.tsig_num,
            tsig_denom: self.tsig_den,
        };
        let Some(h) = self.host else { return own };
        let tempo = h.tempo.unwrap_or(self.tempo);
        let bar_beats = f64::from(h.meter.0) * 4.0 / f64::from(h.meter.1);
        let bars = ((h.beats - h.bar_start) / bar_beats).floor(); // since the bar the host named
        clap_event_transport {
            flags: own.flags & !CLAP_TRANSPORT_IS_PLAYING | if h.playing { CLAP_TRANSPORT_IS_PLAYING } else { 0 },
            song_pos_beats: (h.beats * CLAP_BEATTIME_FACTOR as f64).round() as i64,
            song_pos_seconds: (h.seconds.unwrap_or(h.beats * 60.0 / tempo) * CLAP_SECTIME_FACTOR as f64).round() as i64,
            tempo,
            tempo_inc: 0.0,
            bar_start: ((h.bar_start + bars * bar_beats) * CLAP_BEATTIME_FACTOR as f64).round() as i64,
            bar_number: (f64::from(h.bar_number) + bars) as i32,
            tsig_num: h.meter.0,
            tsig_denom: h.meter.1,
            ..own
        }
    }

    /// Time moved on by one block.
    pub fn advance(&mut self, frames: u32) {
        self.now += i64::from(frames);
        if let Some(h) = self.host.as_mut().filter(|h| h.playing) {
            let seconds = f64::from(frames) / self.rate;
            h.beats += seconds * h.tempo.unwrap_or(self.tempo) / 60.0;
            h.seconds = h.seconds.map(|s| s + seconds);
        }
        if self.source != ClockSource::Internal {
            return;
        }
        if self.playing() {
            if self.ramping {
                // The beats the block adds at the tempo it starts at; the anchor moves to the block's end.
                self.anchor_beats += f64::from(frames) / self.rate * self.tempo / 60.0;
                self.position += i64::from(frames);
                self.anchor_sample = self.position;
            } else {
                self.position += i64::from(frames);
            }
        }
        self.step_ramp(frames);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn beats_follow_tempo_and_ramps() {
        let mut t = Transport::new(48000.0, 120.0);
        t.advance(48000); // a second at 120: two beats
        assert_eq!(t.current().song_pos_beats, 2 * CLAP_BEATTIME_FACTOR);
        t.set_tempo(60.0);
        t.advance(48000); // and one more at 60
        assert_eq!(t.current().song_pos_beats, 3 * CLAP_BEATTIME_FACTOR);
        t.ramp_tempo(120.0, 1.0, TempoCurve::Linear);
        t.advance(24000);
        assert_eq!(t.tempo(), 90.0);
        t.set_clock_source(ClockSource::MidiClock); // a ramp cut short lands on its target
        t.set_clock_source(ClockSource::Internal);
        assert_eq!(t.tempo(), 120.0);
    }

    const BEAT: i64 = CLAP_BEATTIME_FACTOR;
    fn playing(t: &Transport) -> bool {
        t.current().flags & CLAP_TRANSPORT_IS_PLAYING != 0
    }

    /// A transport following a clock of 1,000 samples a pulse (120 BPM at 48 kHz) that has started and sent `pulses`, stopped after the last.
    fn followed(pulses: i64) -> Transport {
        let mut t = Transport::new(48000.0, 93.0);
        t.set_clock_source(ClockSource::MidiClock);
        t.midi_clock(0xFA, 0, 0);
        assert!(!playing(&t), "Start waits for its clock");
        (0..pulses).for_each(|n| t.midi_clock(0xF8, n * 1000, 0));
        assert!(playing(&t) && t.tempo() == 120.0);
        t.midi_clock(0xFC, (pulses - 1) * 1000 + 10, 0);
        assert!(!playing(&t));
        t
    }
    fn pulse(t: &Transport) -> f64 {
        t.current().song_pos_beats as f64 / BEAT as f64 * 24.0
    }

    #[test]
    fn continue_goes_on_at_the_next_clock_and_the_stop_is_no_tempo() {
        let mut t = followed(30);
        t.advance(480_000);
        assert!((pulse(&t) - 29.0).abs() < 1e-6, "stopped on its last pulse");
        t.midi_clock(0xFB, 479_000, 0);
        assert!(!playing(&t), "Continue waits for its clock");
        t.midi_clock(0xF8, 480_000, 0);
        assert!(playing(&t) && (pulse(&t) - 30.0).abs() < 1e-6, "the pulse after the last: {}", pulse(&t));
        assert_eq!(t.tempo(), 120.0, "ten seconds stopped are not a pulse's length");
        t.midi_clock(0xF8, 481_000, 0);
        assert_eq!((t.tempo(), pulse(&t).round()), (120.0, 31.0));
        t.midi_clock(0xFB, 481_500, 0);
        assert!(playing(&t), "a Continue while it plays changes nothing");
    }

    #[test]
    fn song_position_is_where_the_next_clock_lands() {
        let mut t = followed(30);
        t.advance(480_000);
        t.midi_clock(0xF2, 470_000, 128); // bar 9
        assert!(!playing(&t) && t.current().song_pos_beats == 32 * BEAT && t.current().bar_number == 8, "{}", pulse(&t));
        t.midi_clock(0xFB, 471_000, 0);
        t.midi_clock(0xF8, 480_000, 0);
        assert!(playing(&t) && t.current().song_pos_beats == 32 * BEAT);
        assert_eq!(t.tempo(), 120.0);
        // Moved while it plays: it plays on, its clock unbroken.
        t.midi_clock(0xF2, 480_500, 16);
        assert!(playing(&t));
        t.midi_clock(0xF8, 481_000, 0);
        t.advance(1000);
        assert_eq!((t.tempo(), pulse(&t).round(), playing(&t)), (120.0, 96.0, true));
        t.midi_clock(0xF2, 481_500, u16::MAX); // farther than MIDI can say
        t.midi_clock(0xF8, 482_000, 0);
        assert!(pulse(&t) >= 6.0 * 65535.0);
    }

    #[test]
    fn a_hostile_clock_gives_a_sound_transport() {
        let mut t = Transport::new(48000.0, 100.0);
        t.set_clock_source(ClockSource::MidiClock);
        let times = [i64::MIN, i64::MIN + 1, -1, 0, 1, 2, 3, 1 << 40, i64::MAX - 1, i64::MAX];
        let mut seed = 67u64;
        for _ in 0..200_000 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let r = (seed >> 33) as usize;
            let status = [0xF8, 0xF8, 0xF8, 0xFA, 0xFB, 0xFC, 0xF2, r as u8][r % 8];
            t.midi_clock(status, times[r / 8 % times.len()], (r >> 8) as u16);
            t.advance([0, 1, 512, u32::MAX][r / 80 % 4]);
            let c = t.current();
            assert!((1.0..=1000.0).contains(&c.tempo) && c.song_pos_beats >= 0 && c.bar_start <= c.song_pos_beats, "{} {}", c.tempo, c.song_pos_beats);
        }
    }

    #[test]
    fn a_host_is_followed_and_let_go() {
        let mut t = Transport::new(48000.0, 100.0);
        t.set_playing(false);
        t.follow_host(Some(HostTransport { playing: true, tempo: Some(60.0), beats: Some(10.0), seconds: Some(9.0), time_signature: Some((6, 8)), bar_start: 9.0, bar_number: 3 }));
        let c = t.current();
        assert_eq!((c.song_pos_beats, c.song_pos_seconds, c.tempo, playing(&t)), (10 * BEAT, 9 * CLAP_SECTIME_FACTOR, 60.0, true));
        assert_eq!((c.tsig_num, c.tsig_denom, c.bar_start, c.bar_number), (6, 8, 9 * BEAT, 3));
        t.advance(96000); // two seconds on with no word from the host: into the next bar of three beats
        let c = t.current();
        assert_eq!((c.song_pos_beats, c.song_pos_seconds, c.bar_start, c.bar_number), (12 * BEAT, 11 * CLAP_SECTIME_FACTOR, 12 * BEAT, 4));
        // A new Performance does not move the host's position; a stop holds it.
        t.rewind();
        t.follow_host(Some(HostTransport { tempo: Some(60.0), beats: Some(-1.0), ..HostTransport::default() }));
        t.advance(48000);
        let c = t.current();
        assert_eq!((c.song_pos_beats, c.bar_start, c.bar_number, playing(&t)), (-BEAT, -3 * BEAT, -1, false));
        // Seconds alone give the beats too.
        t.follow_host(Some(HostTransport { playing: true, tempo: Some(120.0), seconds: Some(4.0), ..HostTransport::default() }));
        assert_eq!(t.current().song_pos_beats, 8 * BEAT);
        t.follow_host(None);
        let c = t.current();
        assert_eq!((c.song_pos_beats, c.tempo, c.tsig_num, c.tsig_denom, playing(&t)), (0, 100.0, 4, 4, false));
    }

    #[test]
    fn a_hosts_nonsense_is_not_followed() {
        let mut t = Transport::new(48000.0, 100.0);
        t.follow_host(Some(HostTransport { tempo: Some(f64::NAN), ..HostTransport::default() }));
        assert_eq!(t.current().tempo, 100.0, "the Performance's until the host gives one");
        let good = HostTransport { playing: true, tempo: Some(140.0), beats: Some(8.0), time_signature: Some((3, 4)), ..HostTransport::default() };
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -0.0, -120.0] {
            t.follow_host(Some(good));
            t.follow_host(Some(HostTransport { tempo: Some(bad), ..good }));
            assert_eq!(t.current().tempo, 140.0, "{bad}");
        }
        for (tempo, taken) in [(1e300, 1000.0), (f64::MIN_POSITIVE, 1.0), (0.5, 1.0)] {
            t.follow_host(Some(HostTransport { tempo: Some(tempo), ..good }));
            assert_eq!(t.current().tempo, taken);
        }
        for bad in [f64::NAN, f64::INFINITY] {
            t.follow_host(Some(good));
            t.follow_host(Some(HostTransport { beats: Some(bad), seconds: Some(bad), bar_start: bad, ..good }));
            assert_eq!((t.current().song_pos_beats, t.current().bar_number), (8 * BEAT, 2));
        }
        for bad in [(0, 0), (0, 4), (4, 0), (4, 3), (u16::MAX, 4), (4, u16::MAX), (4, 32768)] {
            t.follow_host(Some(HostTransport { time_signature: Some(bad), ..good }));
            assert_eq!((t.current().tsig_num, t.current().tsig_denom), (3, 4), "{bad:?}");
        }
        // The farthest positions stay finite, in range and in order, played on from.
        for (beats, number) in [(f64::MAX, i32::MAX), (f64::MIN, i32::MIN), (FARTHEST, i32::MIN), (-FARTHEST, i32::MAX)] {
            t.follow_host(Some(HostTransport { beats: Some(beats), seconds: Some(beats), bar_start: -beats, bar_number: number, tempo: Some(1e9), ..good }));
            for _ in 0..100 {
                t.advance(u32::MAX);
                let c = t.current();
                assert!(c.song_pos_beats != i64::MAX && c.song_pos_beats != i64::MIN && c.bar_start <= c.song_pos_beats, "{beats}");
            }
        }
    }

    /// A rewind keeps the absolute MIDI timestamp domain: a clock started after it counts from the stream's own times.
    #[test]
    fn a_rewind_then_midi_clock_moves_on() {
        let mut t = Transport::new(48000.0, 120.0);
        t.set_playing(true);
        t.advance(48000);
        t.rewind();
        assert_eq!((t.position, t.current().song_pos_beats), (0, 0));
        t.set_clock_source(ClockSource::MidiClock);
        t.midi_clock(0xfa, 48000, 0);
        t.midi_clock(0xf8, 48000, 0);
        t.advance(1000);
        assert!(t.current().song_pos_beats > CLAP_BEATTIME_FACTOR / 25, "{}", t.current().song_pos_beats);
    }

    // transport_tempo_ramp.cpp: blocks of 480 at 48 kHz, the tempo and tempo_inc a plugin would be handed.
    const RATE: f64 = 48000.0;
    const BLOCK: u32 = 480;
    fn stepped(t: &mut Transport, blocks: usize) {
        (0..blocks).for_each(|_| t.advance(BLOCK));
    }
    fn beats(t: &Transport) -> f64 {
        t.current().song_pos_beats as f64 / CLAP_BEATTIME_FACTOR as f64
    }
    fn ramping(curve: TempoCurve, blocks: usize) -> Transport {
        let mut t = Transport::new(RATE, 120.0);
        t.set_playing(true);
        t.ramp_tempo(240.0, 1.0, curve);
        stepped(&mut t, blocks);
        t
    }

    #[test]
    fn tempo_inc_is_the_rise_per_sample_along_each_curve() {
        let near = |a: f64, b: f64, tol: f64| (a - b).abs() <= tol;
        // A linear ramp over one second from 120 to 240: it ends on 240 with no rise; half way it is 180 rising (240 - 120) / rate.
        let end = ramping(TempoCurve::Linear, 100).current();
        assert!(near(end.tempo, 240.0, 1e-6) && near(end.tempo_inc, 0.0, 1e-9), "{} {}", end.tempo, end.tempo_inc);
        let half = ramping(TempoCurve::Linear, 50).current();
        assert!(near(half.tempo, 180.0, 1e-6) && near(half.tempo_inc, 120.0 / RATE, 1e-12), "{} {}", half.tempo, half.tempo_inc);
        // Exponential: 120 * sqrt(2) half way, rising by its slope there.
        let half = ramping(TempoCurve::Exponential, 50).current();
        let (tempo, inc) = (120.0 * 2f64.sqrt(), 120.0 * 2f64.sqrt() * 2f64.ln() / RATE);
        assert!(near(half.tempo, tempo, 1e-6) && near(half.tempo_inc, inc, 1e-12), "{} {}", half.tempo, half.tempo_inc);
        // S-curve: half way it is 180, at its steepest slope.
        let half = ramping(TempoCurve::SCurve, 50).current();
        assert!(near(half.tempo, 180.0, 1e-6) && near(half.tempo_inc, 120.0 * 6.0 * 0.5 * 0.5 / RATE, 1e-12), "{} {}", half.tempo, half.tempo_inc);
    }

    #[test]
    fn a_ramp_over_beats_ends_after_that_many_beats_and_a_clock_switches_it_off() {
        let mut t = Transport::new(RATE, 120.0);
        t.set_playing(true);
        t.ramp_tempo_beats(240.0, 6.0, TempoCurve::Linear);
        let mut blocks = 0;
        while t.current().tempo_inc != 0.0 && blocks < 1000 {
            stepped(&mut t, 1);
            blocks += 1;
        }
        assert!((beats(&t) - 6.0).abs() <= 0.05 && (t.tempo() - 240.0).abs() <= 1e-6, "{} beats, {} BPM", beats(&t), t.tempo());
        // With MIDI clock as the source a ramp is off: the tempo stays where it was and tempo_inc is 0.
        let mut t = Transport::new(RATE, 120.0);
        t.set_clock_source(ClockSource::MidiClock);
        t.ramp_tempo(240.0, 1.0, TempoCurve::Linear);
        stepped(&mut t, 100);
        assert!((t.tempo() - 120.0).abs() <= 1e-9 && t.current().tempo_inc.abs() <= 1e-12, "{} {}", t.tempo(), t.current().tempo_inc);
    }

    #[test]
    fn a_ramp_started_mid_song_keeps_the_beats_played_and_one_cut_short_lands_on_its_target() {
        let mut t = Transport::new(RATE, 120.0);
        t.set_playing(true);
        stepped(&mut t, 200);
        t.ramp_tempo(240.0, 1.0, TempoCurve::Linear);
        stepped(&mut t, 1);
        assert!((beats(&t) - (4.0 + f64::from(BLOCK) / RATE * 2.0)).abs() <= 1e-6, "a ramp started at beat 4 moved the position to {}", beats(&t));
        // Once it ends it stays at the target and the beats move on at it.
        stepped(&mut t, 200);
        let before = beats(&t);
        stepped(&mut t, 1);
        assert!((t.tempo() - 240.0).abs() <= 1e-9 && t.current().tempo_inc.abs() <= 1e-12, "{} {}", t.tempo(), t.current().tempo_inc);
        assert!((beats(&t) - before - f64::from(BLOCK) / RATE * 4.0).abs() <= 1e-6, "{} beats a block", beats(&t) - before);
        // A ramp cut short (a new Performance's rewind, a clock source or sample rate change) lands on its target.
        for cut in 0..3 {
            let mut t = Transport::new(RATE, 120.0);
            t.set_playing(true);
            t.ramp_tempo(240.0, 10.0, TempoCurve::Linear);
            stepped(&mut t, 100);
            match cut {
                0 => t.rewind(),
                1 => {
                    t.set_clock_source(ClockSource::MidiClock);
                    t.set_clock_source(ClockSource::Internal);
                }
                _ => t.set_sample_rate(44100.0),
            }
            stepped(&mut t, 10);
            assert!((t.tempo() - 240.0).abs() <= 1e-9 && t.current().tempo_inc.abs() <= 1e-12, "a ramp cut short ({cut}) is {} BPM with tempo_inc {}", t.tempo(), t.current().tempo_inc);
        }
    }
    fn link(tempo: f64, beats: f64) -> Option<LinkTime> {
        Some(LinkTime { tempo, beats, peers: true })
    }
    /// A beat's place in the bar less another's, the nearest way.
    fn off(a: f64, b: f64) -> f64 {
        (a - b + 2.0).rem_euclid(4.0) - 2.0
    }

    #[test]
    fn a_start_waits_for_its_place_in_the_link_sessions_bar() {
        for (rate, frames, at) in [(48000.0, 128, 9.3), (44100.0, 1024, -2.5), (96000.0, 1, 3.9), (48000.0, 4096, 1e6 + 0.1)] {
            let mut t = Transport::new(rate, 90.0);
            t.set_playing(false);
            t.follow_link(link(120.0, at), frames);
            t.set_playing(true);
            let block = f64::from(frames) / rate * 2.0;
            let mut s = at;
            let mut waited = 0.0;
            loop {
                t.follow_link(link(120.0, s), frames);
                assert_eq!(t.current().tempo, 120.0);
                if playing(&t) {
                    break;
                }
                assert_eq!(beats(&t), 0.0, "held at the start");
                t.advance(frames);
                s += block;
                waited += block;
                assert!(waited < 4.0, "no longer than a bar");
            }
            assert!(beats(&t) <= 0.0 && beats(&t) > -2.0 * block - 1e-9, "{} just before the start", beats(&t));
            assert!(off(beats(&t), s).abs() < 1e-6 && waited > (4.0 - at.rem_euclid(4.0)) - 3.0 * block, "{waited}");
        }
    }

    #[test]
    fn a_start_alone_in_a_link_session_is_at_once() {
        let mut t = Transport::new(48000.0, 120.0);
        t.set_playing(false);
        let alone = |beats| Some(LinkTime { tempo: 100.0, beats, peers: false });
        t.follow_link(alone(1.7), 128);
        t.set_playing(true);
        t.follow_link(alone(1.8), 128);
        assert!(playing(&t) && beats(&t) == 0.0 && t.tempo() == 100.0);
        t.advance(28800); // a beat
        t.follow_link(alone(3.3), 128);
        assert!((beats(&t) - 1.0).abs() < 1e-9, "its bars are not moved: the session's follow them");
    }

    #[test]
    fn what_plays_keeps_to_the_link_sessions_bar() {
        let mut t = Transport::new(48000.0, 120.0);
        t.advance(48000 * 5); // ten beats, playing
        t.follow_link(link(120.0, 101.0), 128); // the session is at 1 of its bar: 9 or 13, and 9 is nearer
        assert!(playing(&t) && (beats(&t) - 9.0).abs() < 1e-6, "{}", beats(&t));
        // Another tempo from here: the beat goes on.
        t.follow_link(link(60.0, 101.0), 128);
        assert!((beats(&t) - 9.0).abs() < 1e-6 && t.tempo() == 60.0);
        // A device clock 100 ppm fast, and blocks heard a tenth of a millisecond early or late: neither is played.
        let (mut s, mut last) = (101.0, beats(&t));
        for i in 0..20_000 {
            t.advance(128);
            s += 128.0 / 48000.0 * 1.0001;
            t.follow_link(link(60.0, s + if i % 2 == 0 { 1e-4 } else { -1e-4 }), 128);
            let now = beats(&t);
            assert!((now - last - 128.0 / 48000.0).abs() < 1e-6, "a step of {}", now - last);
            last = now;
        }
        assert!(off(last, s).abs() < 3e-4, "{} beats off", off(last, s));
        // A new Performance waits for the bar; let go, it is the transport's own again.
        t.rewind();
        t.follow_link(link(60.0, 102.0), 128);
        assert!(!playing(&t));
        t.follow_link(None, 128);
        assert!(playing(&t) && beats(&t) == 0.0);
        t.rewind();
        assert!(playing(&t), "and a rewind waits for nothing");
    }

    #[test]
    fn a_link_sessions_nonsense_is_not_followed() {
        let mut t = Transport::new(48000.0, 120.0);
        for (tempo, at) in [(f64::NAN, 0.0), (f64::INFINITY, 0.0), (0.0, 0.0), (-5.0, 0.0), (90.0, f64::NAN), (90.0, f64::INFINITY)] {
            t.follow_link(link(tempo, at), 128);
            assert!(playing(&t) && t.tempo() == 120.0 && beats(&t) == 0.0, "{tempo} {at}");
        }
        for at in [f64::MAX, f64::MIN, 1e18] {
            t.follow_link(link(90.0, at), u32::MAX);
            t.advance(128);
            assert!(beats(&t).abs() < 1e6, "{at}");
        }
        t.follow_link(link(90.0, 1.0), 0);
    }

    #[test]
    fn a_tempo_ramp_ends_where_a_link_session_is_followed() {
        let mut t = Transport::new(48000.0, 120.0);
        t.ramp_tempo(60.0, 10.0, TempoCurve::Linear);
        t.advance(48000);
        t.follow_link(link(100.0, 0.0), 128);
        t.advance(48000);
        assert_eq!((t.tempo(), t.current().tempo_inc), (100.0, 0.0));
    }

    #[test]
    fn six_eight_bars_advance_every_three_beats() {
        let mut t = Transport::new(48000.0, 120.0);
        t.tsig_num = 6;
        t.tsig_den = 8;
        // 120 BPM = 2 beats/sec -> 48000 frames = 2 beats (still bar 0 in 6/8 where bar = 3 beats).
        t.advance(48000);
        let c = t.current();
        assert_eq!(c.bar_number, 0);
        assert_eq!(c.bar_start, 0);
        // Another 24000 frames = 1 beat -> total 3 beats = bar 1 starting at 3.0 beats.
        t.advance(24000);
        let c = t.current();
        assert_eq!(c.bar_number, 1);
        assert_eq!(c.bar_start, 3 * CLAP_BEATTIME_FACTOR);
    }

    #[test]
    fn invalid_tempo_and_ramp_are_ignored() {
        let mut t = Transport::new(48000.0, 120.0);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -10.0] {
            t.set_tempo(bad);
            assert_eq!(t.tempo(), 120.0);
            t.ramp_tempo(bad, 1.0, TempoCurve::Linear);
            assert_eq!(t.tempo(), 120.0);
            t.ramp_tempo_beats(bad, 2.0, TempoCurve::Exponential);
            assert_eq!(t.tempo(), 120.0);
        }
        for bad_len in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            t.ramp_tempo(90.0, bad_len, TempoCurve::Linear);
            assert_eq!(t.tempo(), 120.0);
            t.ramp_tempo_beats(90.0, bad_len, TempoCurve::SCurve);
            assert_eq!(t.tempo(), 120.0);
        }
        t.advance(48000);
        assert_eq!(t.tempo(), 120.0);
    }
}

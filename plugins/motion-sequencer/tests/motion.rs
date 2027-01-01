// SPDX-License-Identifier: AGPL-3.0-or-later
//! The motion sequencer through its CLAP entry: what its lane says at every sample, against the laws in src/lib.rs.
use oscairn_motion_sequencer::*;
use oscairn_plugin::clap_sys::fixedpoint::CLAP_BEATTIME_FACTOR;
use oscairn_plugin::clap_sys::process::{CLAP_PROCESS_CONTINUE, CLAP_PROCESS_SLEEP};
use oscairn_plugin::testing::{Harness, Send, Sent};
use oscairn_plugin::{write_state, Note, Plugin, TargetMode};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Counts the allocations and frees this thread makes while COUNTING is set.
struct Counting;
thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u32> = const { Cell::new(0) };
}
fn count() {
    if COUNTING.with(Cell::get) {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
    }
}
// SAFETY: System's allocator, with a thread-local count beside it.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        count();
        // SAFETY: the caller's, from alloc.
        unsafe { System.dealloc(p, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// A 1/16 at 120 beats a minute and 48 kHz.
const STEP: usize = 6000;
/// The beat position 0 of `play` is at.
const BEAT0: f64 = 3.0;

fn beat(beats: f64, tempo: f64) -> Send {
    Send::Beat { time: 0, beats: (beats * CLAP_BEATTIME_FACTOR as f64).round() as i64, tempo }
}
/// What the last block set on the lane: each sample and value. It sends nothing else.
fn lanes(h: &Harness) -> Vec<(u32, f64)> {
    let value = |s: &Sent| match *s {
        Sent::Target { time, lane: 0, mode: TargetMode::Set, value, note: Note::ANY } => (time, value),
        _ => panic!("{s:?}"),
    };
    h.sent().iter().map(value).collect()
}
fn at(place: usize, value: f64) -> (usize, f64) {
    (place, value)
}
fn on(time: usize) -> (usize, Send) {
    (time, Send::NoteOn { time: 0, id: -1, key: 60, velocity: 0.8 })
}
fn on_key(time: usize, key: i16, velocity: f64) -> (usize, Send) {
    (time, Send::NoteOn { time: 0, id: -1, key, velocity })
}
fn off(time: usize) -> (usize, Send) {
    (time, Send::NoteOff { time: 0, id: -1, key: 60 })
}
fn set(time: usize, place: usize, value: f64) -> (usize, Send) {
    (time, Send::Param { time: 0, id: place as u32 + 1, value })
}

struct Take {
    h: Harness,
    value: f64,
    status: i32,
    beat: f64,
    sent: usize,
}

impl Take {
    fn new(params: &[(usize, f64)], body: &[u8]) -> Take {
        let mut h = Harness::new(&clap_entry, c"org.oscairn.motion-sequencer", 48000.0, 512).unwrap();
        let values = params.iter().map(|&(place, v)| (Motion::PARAMS[place].id, v));
        assert!(h.load(&write_state(1, values, if body.is_empty() { &[0, 0] } else { body })));
        Take { h, value: f64::NAN, status: 0, beat: BEAT0, sent: 0 }
    }
    /// The lane at every one of `length` samples, in blocks of `frames`, the events at their samples.
    fn play(&mut self, length: usize, frames: usize, events: &[(usize, Send)]) -> Vec<f64> {
        let mut all = Vec::with_capacity(length);
        while all.len() < length {
            let (start, n) = (all.len(), frames.min(length - all.len()));
            let mut sent = vec![beat(self.beat, 120.0)];
            for &(when, mut e) in events.iter().filter(|(t, _)| (start..start + n).contains(t)) {
                if let Send::NoteOn { time, .. } | Send::NoteOff { time, .. } | Send::Param { time, .. } | Send::Midi { time, .. } = &mut e {
                    *time = (when - start) as u32;
                }
                sent.push(e);
            }
            // No audio ports: the harness takes the block's length from this buffer, which the plugin does not see as a port.
            self.status = self.h.process(&mut [vec![0.0; n]], &mut [], &sent).0;
            self.beat += n as f64 / 24000.0;
            let points = lanes(&self.h);
            self.sent += points.len();
            let mut points = points.into_iter().peekable();
            for i in 0..n {
                while let Some((_, value)) = points.next_if(|p| p.0 as usize == i) {
                    self.value = value;
                }
                all.push(self.value);
            }
            assert!(points.next().is_none(), "out of order");
        }
        all
    }
}

fn play(params: &[(usize, f64)], length: usize, events: &[(usize, Send)]) -> Vec<f64> {
    let whole = Take::new(params, &[]).play(length, 512, events);
    let cut = Take::new(params, &[]).play(length, 37, events);
    let differs = whole.iter().zip(&cut).position(|(a, b)| (a - b).abs() > 1e-6);
    assert_eq!(differs, None, "the same at any block size");
    whole
}
/// `steps` Hold steps of these values.
fn hold(values: &[f64], more: &[(usize, f64)]) -> Vec<(usize, f64)> {
    let mut p = vec![at(LENGTH, values.len() as f64), at(CURVE_A, 1.0)];
    p.extend(values.iter().enumerate().map(|(i, &v)| (VALUES + i, v)));
    p.extend(more);
    p
}
/// The values it holds and the sample each starts at.
fn changes(x: &[f64]) -> Vec<(usize, f64)> {
    (0..x.len()).filter(|&i| i == 0 || x[i] != x[i - 1]).map(|i| (i, x[i])).collect()
}
#[track_caller]
fn near(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-6, "{got}, not {want}");
}

#[test]
fn steps_at_the_tempo_to_the_sample() {
    // From the note, not from the block or the beat; a change is one sample's.
    let x = play(&hold(&[0.25, 1.0, 0.5], &[]), 5 * STEP, &[on(700)]);
    assert_eq!(changes(&x)[1..], [(700 + STEP, 1.0), (700 + 2 * STEP, 0.5), (700 + 3 * STEP, 0.25), (700 + 4 * STEP, 1.0)]);
    // Every Grid at 100%, and every Multiply on 1/16.
    for (i, ticks) in [60.0, 80.0, 120.0, 160.0, 240.0, 320.0, 480.0].into_iter().enumerate() {
        let x = play(&hold(&[0.0, 1.0], &[at(GRID, i as f64)]), 25000, &[on(0)]);
        assert_eq!(changes(&x)[1], ((ticks * 50.0) as usize, 1.0), "grid {i}");
    }
    for (i, times) in [0.5, 2.0 / 3.0, 0.75, 1.0, 4.0 / 3.0, 1.5, 2.0, 8.0 / 3.0, 3.0, 4.0, 6.0, 8.0, 16.0, 32.0, 64.0].into_iter().enumerate() {
        let steps: f64 = 6000.0 * times;
        let x = Take::new(&hold(&[0.0, 1.0], &[at(MULTIPLY, i as f64)]), &[]).play(steps as usize + 600, 512, &[on(0)]);
        assert_eq!(changes(&x)[1], (steps.round() as usize, 1.0), "multiply {i}");
    }
}

#[test]
fn free_speed_ignores_the_grid() {
    let p = hold(&[0.0, 1.0], &[at(SYNC, 0.0), at(SPEED, 8.0 * 48.0 / 127.0), at(GRID, 0.0), at(MULTIPLY, 9.0)]);
    assert_eq!(changes(&play(&p, 20000, &[on(0)]))[1].0, (48000.0f64 * 127.0 / (8.0 * 48.0)).ceil() as usize);
    let still = play(&hold(&[0.5, 1.0], &[at(SYNC, 0.0), at(SPEED, 0.0)]), 20000, &[on(0)]);
    assert_eq!(changes(&still), [(0, 0.5)]);
}

#[test]
fn curves_polarity_and_amplitude() {
    // A up to 0.8, B's hold, and each reversed.
    let types = [at(TYPES + 1, 1.0), at(TYPES + 2, 2.0), at(TYPES + 3, 3.0), at(CURVE_A, 0.0), at(LENGTH, 4.0)];
    let p: Vec<_> = types.into_iter().chain((0..4).map(|i| at(VALUES + i, 0.8))).collect();
    let mid = |p: &[(usize, f64)], step: usize| play(p, 4 * STEP, &[on(0)])[step * STEP + 1504];
    let x = 1504.0 / 6000.0;
    for (step, want) in [0.8 * x, 0.8, 0.8 * (1.0 - x), 0.8].into_iter().enumerate() {
        near(mid(&p, step), want);
        let with = |more: &[(usize, f64)]| [&p[..], more].concat();
        near(mid(&with(&[at(AMPLITUDE, 0.25)]), step), want * 0.25);
        let bipolar = 0.5 + 0.3 * want / 0.8;
        near(mid(&with(&[at(POLARITY, 1.0)]), step), bipolar);
        near(mid(&with(&[at(POLARITY, 1.0), at(AMPLITUDE, 0.25)]), step), 0.5 + (bipolar - 0.5) * 0.25);
    }
}

#[test]
fn loops() {
    // Off: once, then it holds its end and sleeps.
    let p = hold(&[0.25, 0.5, 0.75], &[at(LOOP, 0.0)]);
    let mut t = Take::new(&p, &[]);
    assert_eq!(changes(&t.play(2 * STEP, 512, &[on(0)])), [(0, 0.25), (STEP, 0.5)]);
    assert_eq!((t.status, t.sent), (CLAP_PROCESS_CONTINUE, 2), "a held step is said once");
    assert_eq!(changes(&t.play(9 * STEP, 512, &[])), [(0, 0.75)]);
    assert_eq!(t.status, CLAP_PROCESS_SLEEP);
    assert_eq!(changes(&t.play(STEP, 512, &[off(0), on(100)])), [(0, 0.75), (100, 0.25)], "a note wakes it");
    // A ramp's end is its step's value, though the ramp's last point is short of it.
    let ramp = play(&hold(&[0.25, 0.5], &[at(LOOP, 0.0), at(CURVE_A, 0.0)]), 3 * STEP, &[on(0)]);
    near(ramp[3 * STEP - 1], 0.5);
    // Loop Start: the first pass from step 1, the others from there. One past the length is the last step.
    let order = |p: &[(usize, f64)]| -> Vec<f64> { play(p, 9 * STEP, &[on(0)]).iter().skip(10).step_by(STEP).copied().collect() };
    assert_eq!(order(&hold(&[0.1, 0.2, 0.3, 0.4], &[at(LOOP_START, 3.0)])), [0.1, 0.2, 0.3, 0.4, 0.3, 0.4, 0.3, 0.4, 0.3]);
    assert_eq!(order(&hold(&[0.1, 0.2], &[at(LOOP_START, 9.0)])), [0.1, 0.2, 0.2, 0.2, 0.2, 0.2, 0.2, 0.2, 0.2]);
}

#[test]
fn notes_restart_it() {
    // Two held notes, then a third alone: from step 1 at the notes each mode names, else going on from the first note.
    let events = [on(0), on_key(STEP + 100, 64, 0.8), off(STEP + 200), (STEP + 300, Send::NoteOff { time: 0, id: -1, key: 64 }), on(2 * STEP + 500)];
    let p = |mode: f64| hold(&[0.1, 0.2, 0.3, 0.4], &[at(KEY_RESET, mode)]);
    let x = |mode: f64| changes(&play(&p(mode), 3 * STEP, &events));
    assert_eq!(x(0.0), [(0, 0.1), (STEP, 0.2), (2 * STEP, 0.3)]);
    assert_eq!(x(1.0), [(0, 0.1), (STEP, 0.2), (2 * STEP, 0.3), (2 * STEP + 500, 0.1)]);
    assert_eq!(x(2.0), [(0, 0.1), (STEP, 0.2), (STEP + 100, 0.1), (2 * STEP + 100, 0.2), (2 * STEP + 500, 0.1)]);
    // The first note starts it in every mode, however long it ran without one; all notes off lets go of the keys.
    assert_eq!(changes(&play(&p(0.0), 3 * STEP, &[on(STEP + 9)])), [(0, 0.1), (STEP, 0.2), (STEP + 9, 0.1), (2 * STEP + 9, 0.2)]);
    let quiet = (50, Send::Midi { time: 0, data: [0xb0, 123, 0] });
    assert_eq!(changes(&play(&p(1.0), 2 * STEP, &[on(0), quiet, on_key(100, 67, 0.5)]))[1..], [(STEP + 100, 0.2)]);
}

#[test]
fn beat_sync_waits_for_the_beat() {
    // Beats at every 24,000. The first note's start waits at rest; a later one's goes on until its beat.
    let p = hold(&[0.1, 0.2, 0.3, 0.4, 0.5], &[at(SYNC, 2.0), at(KEY_RESET, 1.0)]);
    let x = changes(&play(&p, 49000, &[on(18500), off(18600), on(25000)]));
    let first: Vec<_> = [0.1, 0.2, 0.3, 0.4].into_iter().enumerate().map(|(i, v)| (24000 + i * STEP, v)).collect();
    assert_eq!(x[x.iter().position(|c| c.0 == 18500).unwrap()].1, 0.0, "at rest from the note");
    let after = x.iter().filter(|c| c.0 >= 24000).copied().collect::<Vec<_>>();
    assert_eq!(after[..4], first[..4]);
    assert_eq!(after[4], (48000, 0.1), "from step 1 on the beat after the second note");
    // On the beat itself, at once.
    assert_eq!(changes(&play(&p, 25000, &[on(24000)])).last(), Some(&(24000, 0.1)));
}

#[test]
fn velocity_limits_delay_and_fade() {
    let p = hold(&[0.5, 0.75], &[at(VELOCITY_LOW, 80.0), at(VELOCITY_HIGH, 100.0)]);
    let events = [
        on_key(100, 60, 80.0 / 127.0),
        off(200),
        on_key(300, 60, 79.0 / 127.0),
        off(400),
        on_key(500, 60, 100.0 / 127.0),
        off(600),
        on_key(700, 60, 101.0 / 127.0),
    ];
    assert_eq!(changes(&play(&p, STEP, &events)), [(0, 0.5), (300, 0.0), (500, 0.5), (700, 0.0)]);
    // The delay rests, in the middle when bipolar; the fade grows from the rest over its steps.
    let late = |more: &[(usize, f64)]| changes(&play(&hold(&[1.0, 0.75], more), 4 * STEP, &[on(0)]));
    assert_eq!(late(&[at(DELAY, 2.0)]), [(0, 0.0), (2 * STEP, 1.0), (3 * STEP, 0.75)]);
    assert_eq!(late(&[at(DELAY, 2.0), at(POLARITY, 1.0)]), [(0, 0.5), (2 * STEP, 1.0), (3 * STEP, 0.75)]);
    let fade = play(&hold(&[1.0, 1.0], &[at(FADE_IN, 8.0), at(POLARITY, 1.0)]), 9 * STEP, &[on(0)]);
    for i in [0, 2 * STEP, 7 * STEP] {
        near(fade[i], 0.5 + 0.5 * i as f64 / (8 * STEP) as f64);
    }
    near(fade[8 * STEP + 40], 1.0);
}

#[test]
fn smoothing_is_one_pole() {
    let x = play(&hold(&[1.0, 0.0], &[at(SMOOTHING, 0.1)]), 2 * STEP, &[on(0)]);
    near(x[STEP - 1], 1.0); // it starts there
    for after in [32, 800, 4800] {
        near(x[STEP + after], (-(after as f64) / 4800.0).exp());
    }
}

#[test]
fn the_switch_rests_at_the_middle_when_bipolar_and_starts_again() {
    let mut t = Take::new(&hold(&[0.3, 0.6], &[at(POLARITY, 1.0)]), &[]);
    let x = changes(&t.play(3 * STEP, 512, &[on(0), set(STEP + 10, SWITCH, 0.0)]));
    assert_eq!(x, [(0, 0.3), (STEP, 0.6), (STEP + 10, 0.5)]);
    assert_eq!(t.status, CLAP_PROCESS_SLEEP);
    assert_eq!(changes(&t.play(2 * STEP, 512, &[set(77, SWITCH, 1.0)])), [(0, 0.5), (77, 0.3), (77 + STEP, 0.6)]);
}

#[test]
fn the_switch_rests_at_zero_when_unipolar() {
    let mut t = Take::new(&hold(&[0.3, 0.6], &[]), &[]);
    let x = changes(&t.play(3 * STEP, 512, &[on(0), set(STEP + 10, SWITCH, 0.0)]));
    assert_eq!(x, [(0, 0.3), (STEP, 0.6), (STEP + 10, 0.0)]);
    assert_eq!(t.status, CLAP_PROCESS_SLEEP);
}

fn body(a: &[f64], b: &[f64]) -> Vec<u8> {
    let mut out = Vec::new();
    for points in [a, b] {
        out.push(points.len() as u8);
        points.iter().for_each(|x| out.extend_from_slice(&x.to_le_bytes()));
    }
    out
}

#[test]
fn custom_curves_are_saved_and_checked() {
    let params = [at(LENGTH, 2.0), at(CURVE_A, 2.0), at(CURVE_B, 2.0), at(TYPES + 1, 1.0)];
    let mut t = Take::new(&params, &body(&[0.0, 1.0, 0.5], &[]));
    let saved = t.h.save().unwrap();
    for t in [&mut t, &mut {
        let mut u = Take::new(&[], &[]);
        assert!(u.h.load(&saved));
        u
    }] {
        let x = t.play(2 * STEP, 512, &[on(0)]);
        near(x[1504], 2.0 * 1504.0 / 6000.0);
        near(x[4512], 1.0 - (2.0 * 4512.0 / 6000.0 - 1.0) * 0.5);
        near(x[STEP + 1504], 1504.0 / 6000.0); // Custom with no points is the ramp
    }
    // A damaged one is refused whole, the last kept.
    let good = body(&[0.0, 1.0], &[1.0; 128]);
    let mut bad: Vec<Vec<u8>> = (0..good.len()).map(|n| good[..n].to_vec()).collect();
    bad.extend([body(&[0.5], &[]), body(&[0.0; 129], &[]), body(&[0.0, 1.01], &[]), body(&[-0.01, 1.0], &[]), body(&[0.0, f64::NAN], &[])]);
    bad.push([good.clone(), vec![0]].concat());
    for b in bad {
        assert!(!t.h.load(&write_state(1, [], &b)), "{b:?}");
    }
    assert_eq!(t.h.save().unwrap(), saved);
    assert!(t.h.load(&write_state(1, [], &good)));
}

#[test]
fn hostile_events_allocate_nothing_and_stay_in_range() {
    let mut h = Harness::new(&clap_entry, c"org.oscairn.motion-sequencer", 48000.0, 64).unwrap();
    assert!(h.load(&write_state(1, [], &body(&[0.0, 1.0, 0.0], &[1.0, 0.0]))));
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let odd = [f64::NAN, f64::INFINITY, -1e300, 1e300, 0.0, -0.0, 5e-324];
    let mut input = [vec![0.0f32; 64]];
    for _ in 0..20000 {
        let mut events = [Send::Midi { time: 0, data: [0, 0, 0] }; 4];
        for e in &mut events {
            let (r, time) = (random(), (random() % 80) as u32);
            let value = if r & 0x300 == 0 { odd[(r % 7) as usize] } else { (r >> 40) as f64 / 65536.0 % 40.0 };
            let key = (r >> 12) as i16;
            *e = match r % 5 {
                0 => Send::NoteOn { time, id: -1, key, velocity: value },
                1 => Send::NoteOff { time, id: -1, key },
                2 => beat(value, value),
                3 => Send::Midi { time, data: [r as u8, (r >> 20) as u8, 0] },
                _ => Send::Param { time, id: (r >> 32) as u32 % 54, value },
            };
        }
        COUNTING.with(|c| c.set(true));
        let (status, _) = h.process(&mut input, &mut [], &events);
        COUNTING.with(|c| c.set(false));
        assert!(status == CLAP_PROCESS_CONTINUE || status == CLAP_PROCESS_SLEEP, "{status}: it panicked on {events:?}");
        let points = lanes(&h);
        assert!(points.iter().all(|(time, value)| (0.0..=1.0).contains(value) && *time < 64), "{points:?}");
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
}

/// plugins/README.md's table has every parameter: its id, name, range or labels, and default.
#[test]
fn the_readme_lists_every_parameter() {
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../README.md")).unwrap().replace("\r\n", "\n"); // a Windows checkout's line ends
    let section = readme.split("\n## Motion Sequencer\n").nth(1).expect("its section").split("\n## ").next().unwrap();
    let version = Motion::DESCRIPTOR.version.to_str().unwrap();
    assert!(section.contains(&format!("`org.oscairn.motion-sequencer` (`oscairn-motion-sequencer.clap`, {version})")), "its version");
    let mut rows = section.lines().filter(|l| l.starts_with("| ") && l.as_bytes()[2].is_ascii_digit());
    for (i, p) in Motion::PARAMS.iter().enumerate() {
        assert_eq!(p.id as usize, i + 1, "a saved state names a parameter by its id: never move one");
        if (VALUES + 1..TYPES).contains(&i) || i > TYPES {
            continue; // the first step's row says all 16
        }
        let values = if p.labels.is_empty() { format!("{} to {}", p.min, p.max) } else { p.labels.join(", ") };
        let (id, name) = match i {
            VALUES => ("19 to 34".into(), "Step 1 to Step 16".into()),
            TYPES => ("35 to 50".into(), "Step 1 Curve to Step 16 Curve".into()),
            _ => (p.id.to_string(), p.name.to_string()),
        };
        let row = format!("| {id} | {name} | {values} | {} | ", p.text(p.default));
        let got = rows.next().unwrap_or("nothing");
        assert!(got.starts_with(&row), "the README says\n{got}\nfor\n{row}");
    }
    assert_eq!(rows.next(), None, "a row for no parameter");
}

/// A block split into several calls brings the beat in the first alone, and a tempo that makes no sense is no beat.
#[test]
fn the_beat_goes_on_without_its_event() {
    let mut t = Take::new(&hold(&[0.1, 0.2], &[at(SYNC, 2.0)]), &[]);
    let mut block = |events: &[Send]| {
        t.h.process(&mut [vec![0.0; 480]], &mut [], events);
        lanes(&t.h)
    };
    let note = Send::NoteOn { time: 0, id: -1, key: 60, velocity: 0.8 };
    // 1,000 samples before beat 8: the third block's sample 40.
    assert_eq!(block(&[beat(8.0 - 1000.0 / 24000.0, 120.0), note]), [(0, 0.0)]);
    assert_eq!(block(&[beat(2.0, f64::NAN)]), []);
    assert_eq!(block(&[]), [(40, 0.1)]);
}

/// Loading state into a reused instance must re-emit its resting value on the next block (#1029), even when that
/// resting value equals what the instance sent before state restore.
#[test]
fn load_reemits_resting_value_on_reused_instance() {
    let mut t = Take::new(&[at(SWITCH, 1.0), at(POLARITY, 1.0), at(AMPLITUDE, 0.0)], &[]);
    t.h.process(&mut [vec![0.0; 128]], &mut [], &[]);
    assert_eq!(lanes(&t.h), [(0, 0.5)], "first block emits bipolar rest 0.5");
    t.h.process(&mut [vec![0.0; 128]], &mut [], &[]);
    assert_eq!(lanes(&t.h), [], "steady resting lane sends nothing extra");
    // Reload the same bipolar resting state without calling reset(), as a reused instance or DAW state restore can.
    let state = write_state(
        1,
        [at(SWITCH, 1.0), at(POLARITY, 1.0), at(AMPLITUDE, 0.0)].into_iter().map(|(p, v)| (Motion::PARAMS[p].id, v)),
        &[0, 0],
    );
    assert!(t.h.load(&state));
    t.h.process(&mut [vec![0.0; 128]], &mut [], &[]);
    assert_eq!(lanes(&t.h), [(0, 0.5)], "reloaded instance must re-emit bipolar rest 0.5 on its next block");
}

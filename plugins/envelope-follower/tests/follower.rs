// SPDX-License-Identifier: AGPL-3.0-or-later
//! The envelope follower through its CLAP entry: its sound unchanged, and what its lane says against the laws in src/lib.rs.
use oscairn_envelope_follower::*;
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

const RATE: f64 = 48000.0;

fn follower(params: &[(u32, f64)]) -> Harness {
    let mut h = Harness::new(&clap_entry, c"org.oscairn.envelope-follower", RATE, 512).unwrap();
    assert!(h.load(&write_state(1, params.iter().copied(), &[])));
    h
}
/// What the last block set on the lane: each sample and value. It sends nothing else.
fn lane(h: &Harness) -> Vec<(u32, f64)> {
    let value = |s: &Sent| match *s {
        Sent::Target { time, lane: 0, mode: TargetMode::Set, value, note: Note::ANY } => (time, value),
        _ => panic!("{s:?}"),
    };
    h.sent().iter().map(value).collect()
}
/// The lane at every sample of this sound, in blocks of `frames`; the sound comes out as it went in.
fn play(h: &mut Harness, sound: &[[f32; 2]], frames: usize) -> Vec<f64> {
    let (mut all, mut value) = (Vec::with_capacity(sound.len()), f64::NAN);
    for block in sound.chunks(frames) {
        let mut input = [0, 1].map(|c| block.iter().map(|x| x[c]).collect::<Vec<f32>>());
        let mut output = [vec![9.0; block.len()], vec![9.0; block.len()]];
        let expected = input.clone();
        h.process(&mut input, &mut output, &[]);
        assert_eq!(output, expected, "the sound is unchanged");
        let mut points = lane(h).into_iter().peekable();
        for i in 0..block.len() as u32 {
            while let Some((_, v)) = points.next_if(|p| p.0 == i) {
                value = v;
            }
            all.push(value);
        }
        assert!(points.next().is_none(), "out of order");
    }
    all
}
/// The value for a level, as the README says it.
fn value(level: f64, gain: f64) -> f64 {
    ((20.0 * level.log10() + gain + 76.0) / 96.0).clamp(0.0, 1.0)
}
#[track_caller]
fn near(got: f64, want: f64) {
    assert!((got - want).abs() < 1e-5, "{got}, not {want}");
}
fn ms(t: f64) -> usize {
    (t * RATE / 1000.0) as usize
}

#[test]
fn a_steady_level_in_decibels() {
    // Both channels, one alone, out of phase; each Gain; past both ends of the range.
    for (sound, level) in [([0.25, 0.25], 0.5), ([0.5, 0.0], 0.5), ([0.0, -0.5], 0.5), ([0.25, -0.25], 0.5), ([0.001, 0.0], 0.001)] {
        for gain in [-24.0, 0.0, 6.0, 24.0] {
            let x = play(&mut follower(&[(GAIN, gain), (ATTACK, 1.0)]), &[sound; 9600], 512);
            near(x[9599], value(level, gain));
        }
    }
    let ends = |sound: f32| *play(&mut follower(&[]), &[[sound; 2]; 48000], 512).last().unwrap();
    assert_eq!((ends(0.0), ends(1e-5), ends(8.0)), (0.0, 0.0, 1.0));
}

#[test]
fn attack_and_release_are_time_constants() {
    for (attack, release) in [(1.0, 10.0), (26.0, 75.0), (40.0, 680.0)] {
        let mut h = follower(&[(ATTACK, attack), (RELEASE, release)]);
        let on = play(&mut h, &[[0.5, 0.5]; 24000], 512);
        for i in [SPACING as usize, 320, ms(attack).next_multiple_of(32), 9600] {
            near(on[i], value(1.0 - (-(i as f64) * 1000.0 / (attack * RATE)).exp(), 0.0));
        }
        // The first silent sample is at a point: 24,000 is 750 of them.
        let off = play(&mut h, &[[0.0, 0.0]; 24000], 512);
        for i in [32, 320, ms(release).next_multiple_of(32).min(23968)] {
            near(off[i], value((-(i as f64) * 1000.0 / (release * RATE)).exp(), 0.0));
        }
    }
}

/// The recorded values of a sine, as differences from the first row's: the peak in dB, attack, release, the lane's 96 dB.
#[test]
fn sines_as_measured_on_the_reference() {
    let sine = |peak: f64, hz: f64, attack: f64, release: f64| {
        let sound: Vec<_> = (0..48000).map(|i| [(peak * (std::f64::consts::TAU * hz * f64::from(i) / RATE).sin()) as f32, 0.0]).collect();
        let x = play(&mut follower(&[(ATTACK, attack), (RELEASE, release)]), &sound, 512);
        x[38400..].iter().sum::<f64>() / 9600.0 * 96.0
    };
    for (peak, hz, attack, release, measured) in [
        (0.2970, 880.0, 26.0, 75.0, 63.6),
        (0.1840, 880.0, 26.0, 75.0, 59.7),
        (0.0461, 880.0, 26.0, 75.0, 46.7),
        (0.0115, 880.0, 26.0, 75.0, 34.8),
        (0.1842, 880.0, 1.0, 75.0, 60.3),
        (0.1842, 880.0, 40.0, 75.0, 58.7),
        (0.1846, 880.0, 26.0, 10.0, 55.7),
        (0.1841, 880.0, 26.0, 35.0, 58.7),
        (0.1844, 880.0, 26.0, 680.0, 59.7),
        (0.1901, 55.0, 26.0, 75.0, 59.7),
        (0.1901, 55.0, 40.0, 680.0, 59.7),
    ] {
        let got = sine(peak, hz, attack, release);
        assert!((got - measured).abs() < 1.1, "a sine of {peak} at {hz} Hz, {attack} and {release} ms: {got} dB, not {measured}");
    }
}

#[test]
fn the_same_at_any_block_size() {
    let sound: Vec<[f32; 2]> = (0..20000).map(|i| [(i as f32 * 0.03).sin() * (i % 7000) as f32 / 7000.0, 0.1]).collect();
    let whole = play(&mut follower(&[]), &sound, 512);
    for frames in [1, 37, 64] {
        assert!(whole == play(&mut follower(&[]), &sound, frames), "blocks of {frames}");
    }
    let changes: Vec<_> = (1..whole.len()).filter(|&i| whole[i] != whole[i - 1]).collect();
    assert!(changes.len() > 400 && changes.iter().all(|i| i % SPACING as usize == 0), "a point every 32 samples");
}

#[test]
fn it_sleeps_in_silence_only() {
    let mut h = follower(&[(RELEASE, 10.0)]);
    let mut block = |sound: f32, events: &[Send]| {
        let status = h.process(&mut [vec![sound; 480], vec![sound; 480]], &mut [vec![0.0; 480], vec![0.0; 480]], events).0;
        (status, lane(&h))
    };
    assert_eq!(block(0.0, &[]), (CLAP_PROCESS_SLEEP, vec![(0, 0.0)]));
    assert_eq!(block(0.0, &[]), (CLAP_PROCESS_SLEEP, vec![]), "said once");
    for _ in 0..20 {
        assert_eq!(block(0.5, &[]).0, CLAP_PROCESS_CONTINUE);
    }
    // It goes on until the level has fallen, 120 dB at 8.7 a time constant.
    let falling = (0..100).take_while(|_| block(0.0, &[]).0 == CLAP_PROCESS_CONTINUE).count();
    assert!((13..=14).contains(&falling), "{falling} blocks of 10 ms");
    // A parameter moves the value at its own sample.
    (0..50).for_each(|_| drop(block(0.5, &[])));
    let (_, points) = block(0.5, &[Send::Param { time: 101, id: GAIN, value: -24.0 }]);
    let at = points.iter().find(|p| p.0 == 101).expect("a point at the event");
    near(at.1, value(1.0, -24.0));
    // Reset, it starts from silence.
    let reset = h.plugin().reset.unwrap();
    // SAFETY: the harness's plugin, active, on this thread.
    unsafe { reset(h.plugin()) };
    h.process(&mut [vec![0.0; 32], vec![0.0; 32]], &mut [vec![0.0; 32], vec![0.0; 32]], &[]);
    assert_eq!(lane(&h), [(0, 0.0)]);
}

#[test]
fn hostile_sound_and_events_allocate_nothing_and_stay_in_range() {
    let mut h = follower(&[]);
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let odd = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1e300, 1e300, 0.0, -0.0, 5e-324];
    let (mut input, mut output) = ([vec![0.0f32; 64], vec![0.0; 64]], [vec![0.0f32; 64], vec![0.0; 64]]);
    for _ in 0..20000 {
        for x in input.iter_mut().flatten() {
            *x = f32::from_bits(random() as u32); // every kind of number
        }
        let events = [0; 3].map(|_| {
            let r = random();
            let value = if r & 0x300 == 0 { odd[(r % 8) as usize] } else { (r >> 40) as f64 / 65536.0 % 800.0 };
            Send::Param { time: (r % 80) as u32, id: (r >> 32) as u32 % 5, value }
        });
        COUNTING.with(|c| c.set(true));
        let (status, _) = h.process(&mut input, &mut output, &events);
        COUNTING.with(|c| c.set(false));
        assert_eq!(status, CLAP_PROCESS_CONTINUE, "it panicked on {events:?}");
        let points = lane(&h);
        assert!(points.iter().all(|(time, value)| (0.0..=1.0).contains(value) && *time < 64), "{points:?}");
    }
    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
    // It comes back: the loudest it holds is 60 dB over, gone in some 16 time constants.
    let events = [Send::Param { time: 0, id: RELEASE, value: 10.0 }, Send::Param { time: 0, id: GAIN, value: 0.0 }];
    h.process(&mut input, &mut output, &events);
    assert_eq!(play(&mut h, &[[0.0, 0.0]; 9600], 512).last(), Some(&0.0));
}

/// plugins/README.md's table has every parameter: its id, name, range, and default; and the laws its text gives.
#[test]
fn the_readme_lists_every_parameter() {
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../README.md")).unwrap().replace("\r\n", "\n"); // a Windows checkout's line ends
    let section = readme.split("\n## Envelope Follower\n").nth(1).expect("its section").split("\n## ").next().unwrap();
    let version = Follower::DESCRIPTOR.version.to_str().unwrap();
    assert!(section.contains(&format!("`org.oscairn.envelope-follower` (`oscairn-envelope-follower.clap`, {version})")), "its version");
    assert!(
        section.contains(&format!("0 at {FLOOR_DB} dB, 1 at +{} dB", FLOOR_DB + RANGE_DB)) && section.contains(&format!("every {SPACING} samples")),
        "its laws"
    );
    let mut rows = section.lines().filter(|l| l.starts_with("| ") && l.as_bytes()[2].is_ascii_digit());
    for (i, p) in Follower::PARAMS.iter().enumerate() {
        assert_eq!(p.id as usize, i + 1, "a saved state names a parameter by its id: never move one");
        let row = format!("| {} | {} | {} to {} | {} | ", p.id, p.name, p.min, p.max, p.text(p.default));
        let got = rows.next().unwrap_or("nothing");
        assert!(got.starts_with(&row), "the README says\n{got}\nfor\n{row}");
    }
    assert_eq!(rows.next(), None, "a row for no parameter");
}

/// Loading state into a reused instance must re-emit its resting value on the next block (#1029).
#[test]
fn load_reemits_resting_value_on_reused_instance() {
    let mut h = Harness::new(&clap_entry, c"org.oscairn.envelope-follower", 48000.0, 512).unwrap();
    h.process(&mut [vec![0.0; 128], vec![0.0; 128]], &mut [vec![0.0; 128], vec![0.0; 128]], &[]);
    assert_eq!(lane(&h), [(0, 0.0)], "first block emits resting 0.0");
    h.process(&mut [vec![0.0; 128], vec![0.0; 128]], &mut [vec![0.0; 128], vec![0.0; 128]], &[]);
    assert_eq!(lane(&h), [], "steady resting follower sends nothing extra");
    let state = oscairn_plugin::write_state(1, [(GAIN, 0.0)], &[]);
    assert!(h.load(&state));
    h.process(&mut [vec![0.0; 128], vec![0.0; 128]], &mut [vec![0.0; 128], vec![0.0; 128]], &[]);
    assert_eq!(lane(&h), [(0, 0.0)], "reloaded instance must re-emit resting 0.0 on its next block");
}

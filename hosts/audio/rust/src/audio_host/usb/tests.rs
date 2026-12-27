// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;
use std::f64::consts::TAU;

const RATE: f64 = 48000.0;

/// The callback's end, and the input's, which says 48000 or 44100 Hz and runs at `rate`, in blocks of `block`: a sine of `hz`, its right side negative and half.
struct Rig {
    usb: UsbAudio,
    line: Arc<Line>,
    rate: f64,
    block: usize,
    hz: f64,
    sent: u64,
    due: f64,
}
impl Rig {
    fn new(rate: f64, block: usize, hz: f64) -> Self {
        let config = AudioConfiguration { usb_audio: "USB".into(), ..Default::default() };
        let usb = UsbAudio::new(&config).expect("configured");
        let line = usb.line();
        line.rate.set((rate / 300.0).round() * 300.0);
        line.frames.store(block as u32, Relaxed);
        Rig { usb, line, rate, block, hz, sent: 0, due: 0.0 }
    }
    /// One callback of `frames`, after the input's blocks that came before it (none: the computer `stopped`).
    fn callback(&mut self, frames: usize, stopped: bool) -> [Vec<f32>; 2] {
        self.due += frames as f64 * self.rate / RATE;
        while self.due >= self.block as f64 {
            self.due -= self.block as f64;
            let samples: Vec<f32> = (self.sent..self.sent + self.block as u64)
                .map(|i| 0.5 * (TAU * self.hz * i as f64 / self.rate).sin() as f32)
                .flat_map(|x| [x, -0.5 * x])
                .collect();
            self.sent += self.block as u64;
            if !stopped {
                self.line.ring.write(samples.into_iter());
            }
        }
        let mut out = [Vec::new(), Vec::new()];
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(MAX_FRAMES as usize);
            let read = self.usb.read(n, frames as u32, RATE);
            out.iter_mut().zip(read).for_each(|(out, x)| out.extend_from_slice(x));
            done += n;
        }
        out
    }
    fn play(&mut self, frames: usize, callbacks: usize) -> [Vec<f32>; 2] {
        let mut out = [Vec::new(), Vec::new()];
        for _ in 0..callbacks {
            out.iter_mut().zip(self.callback(frames, false)).for_each(|(out, x)| out.extend(x));
        }
        out
    }
}

/// How far `x` is from the sine of `hz` that fits it best, against that sine, in dB.
fn off_a_sine(x: &[f32], hz: f64) -> f64 {
    let (mut s, mut c) = (0.0, 0.0);
    let wave = |i: usize| (TAU * hz * i as f64 / RATE).sin_cos();
    for (i, &x) in x.iter().enumerate() {
        let (sin, cos) = wave(i);
        (s, c) = (s + f64::from(x) * sin, c + f64::from(x) * cos);
    }
    let scale = 2.0 / x.len() as f64;
    let (s, c) = (s * scale, c * scale);
    let error: f64 = x.iter().enumerate().map(|(i, &x)| (f64::from(x) - s * wave(i).0 - c * wave(i).1).powi(2)).sum::<f64>() / x.len() as f64;
    10.0 * (error / ((s * s + c * c) / 2.0)).log10()
}

fn roughest(x: &[f32]) -> f32 {
    x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
}

#[test]
fn a_computers_clock_that_drifts_plays_on_without_a_gap() {
    // The input's block, the callback's, and how far the clock is off (parts in a million; USB allows 500 at high speed).
    for (block, frames, off) in [(128, 128, 500.0), (128, 128, -500.0), (48, 128, 300.0), (512, 64, -300.0), (256, 1300, 200.0), (128, 128, 0.0)] {
        let mut rig = Rig::new(RATE * (1.0 + off / 1e6), block, 440.0);
        rig.play(frames, 48000 / frames);
        // Without the speed following, 500 in a million runs it dry or over within 30 s.
        let callbacks = if off.abs() == 500.0 { 40 } else { 10 } * 48000 / frames;
        let mut most = 0.0f32;
        for _ in 0..callbacks {
            let [left, right] = rig.callback(frames, false);
            assert!(rig.usb.playing, "{block} {frames} {off}: ran dry");
            most = most.max(roughest(&left));
            assert!(left.iter().zip(&right).all(|(l, r)| (r + 0.5 * l).abs() < 1e-6), "the sides stay apart and in step");
        }
        // The steepest step of the sine itself is 0.0288.
        assert!(most < 0.0292, "{block} {frames} {off}: a step of {most}");
        let waiting = rig.line.ring.available() / 2;
        // It settles a quarter off what is wanted at 500 in a million; the input's block comes and goes on top.
        let wanted = 3 * frames + 2 * block;
        assert!((wanted / 2..wanted * 3 / 2).contains(&waiting), "{block} {frames} {off}: {waiting} frames behind");
    }
}

#[test]
fn a_tone_comes_through_clean_at_the_engines_rate_and_another() {
    for (rate, hz, least) in [(48000.0, 1000.0, -70.0), (48000.0, 10000.0, -60.0), (44100.0, 1000.0, -70.0), (44100.0, 10000.0, -60.0)] {
        let mut rig = Rig::new(rate, 128, hz);
        rig.play(128, 4000); // the speed settled
        let [left, _] = rig.play(128, 15); // whole cycles, too short for the speed's last small error to show as one of shape
        let off = off_a_sine(&left, hz);
        assert!(off < least, "{rate} {hz}: {off} dB");
        let peak = left.iter().fold(0.0f32, |a, x| a.max(x.abs()));
        assert!((peak - 0.5).abs() < 0.01, "{rate} {hz}: {peak}");
    }
}

#[test]
fn it_fades_where_the_computer_stops_and_begins_again() {
    let mut rig = Rig::new(RATE, 128, 440.0);
    rig.play(128, 400);
    let mut stopping = rig.play(128, 1)[0].clone();
    for _ in 0..40 {
        stopping.extend(rig.callback(128, true)[0].iter());
    }
    assert!(roughest(&stopping) < 0.035, "a click of {}", roughest(&stopping));
    assert!(stopping[stopping.len() - 1024..].iter().all(|&x| x == 0.0), "then silent");
    let [again, _] = rig.play(128, 400);
    assert!(roughest(&again) < 0.035 && off_a_sine(&again[9600..], 440.0) < -60.0, "and back, without a click: {}", roughest(&again));
}

#[test]
fn after_the_engine_stood_still_it_is_no_later_than_before() {
    let mut rig = Rig::new(RATE, 128, 440.0);
    rig.play(128, 400);
    let before = rig.line.ring.available();
    rig.due += 40000.0; // the computer went on
    let [after, _] = rig.play(128, 400);
    assert!(rig.line.ring.available() <= before + 2 * 256, "{} {before}", rig.line.ring.available());
    assert!(off_a_sine(&after[9600..], 440.0) < -60.0);
}

#[test]
fn whatever_the_input_says_of_itself_it_neither_fails_nor_makes_noise() {
    for rate in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e300, 1.0, 192000.0] {
        for block in [0, 1, u32::MAX] {
            let mut rig = Rig::new(RATE, 128, 440.0);
            rig.line.rate.set(rate);
            rig.line.frames.store(block, Relaxed);
            for _ in 0..200 {
                let [left, _] = rig.callback(1300, false);
                assert!(left.iter().all(|x| x.is_finite() && x.abs() < 1.0), "{rate} {block}");
            }
            for engine in [f64::NAN, 0.0, 1.0, 1e300] {
                assert!(rig.usb.read(9999, u32::MAX, engine)[0].iter().all(|x| x.is_finite()));
            }
        }
    }
}

#[test]
fn a_sample_that_is_no_sound_is_silence() {
    let mut rig = Rig::new(RATE, 128, 440.0);
    rig.play(128, 100);
    for bad in [f32::NAN, f32::INFINITY, f32::MIN] {
        rig.line.ring.write([bad; 64].into_iter());
        let [left, right] = rig.play(128, 40);
        assert!(left.iter().chain(&right).all(|x| x.abs() < 1.0), "{bad}");
    }
}

#[test]
fn the_direct_path_leaves_and_returns_over_5_ms() {
    let mut rig = Rig::new(RATE, 128, 440.0);
    let mut play = |heard: bool, channels: usize| {
        rig.usb.out.iter_mut().for_each(|out| out.fill(0.5));
        let mut outs = vec![vec![0.25f32; 512]; channels];
        rig.usb.play_direct(&mut outs.iter_mut().map(|o| &mut o[..]).collect::<Vec<_>>(), heard, 1.0, RATE);
        outs
    };
    let outs = play(false, 4);
    assert!(outs[..2].iter().flatten().all(|&x| x == 0.75) && outs[2..].iter().flatten().all(|&x| x == 0.25), "added to the main pair alone");
    let gone = play(true, 2);
    assert!((gone[0][119] - 0.5).abs() < 0.01 && gone[1][241..].iter().all(|&x| x == 0.25) && roughest(&gone[0]) < 0.003);
    assert!(play(true, 2).iter().flatten().all(|&x| x == 0.25));
    let back = play(false, 1);
    assert!((back[0][119] - 0.5).abs() < 0.01 && back[0][241..].iter().all(|&x| x == 0.75) && roughest(&back[0]) < 0.003, "a mono output has both");
}

#[test]
fn the_direct_paths_level_moves_without_a_step() {
    let mut rig = Rig::new(RATE, 128, 440.0);
    let mut play = |level: f32| {
        rig.usb.out.iter_mut().for_each(|out| out.fill(0.5));
        let mut outs = vec![vec![0.25f32; 512]; 2];
        rig.usb.play_direct(&mut outs.iter_mut().map(|o| &mut o[..]).collect::<Vec<_>>(), false, level, RATE);
        outs
    };
    let half = play(0.5);
    assert!((half[0][59] - 0.625).abs() < 0.01 && half[1][121..].iter().all(|&x| x == 0.5) && roughest(&half[0]) < 0.003, "halved over 2.5 ms");
    assert!(play(f32::NAN).iter().flatten().all(|&x| x == 0.5), "a level that is no number changes nothing");
    let silent = play(-1.0);
    assert!(silent[0][121..].iter().all(|&x| x == 0.25) && roughest(&silent[0]) < 0.003, "held to 0");
    assert!(play(0.0).iter().flatten().all(|&x| x == 0.25));
    let whole = play(7.0);
    assert!(whole[0][241..].iter().all(|&x| x == 0.75) && roughest(&whole[0]) < 0.003, "held to 1, over 5 ms from silence");
}

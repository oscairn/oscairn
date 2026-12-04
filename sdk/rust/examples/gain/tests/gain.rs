// SPDX-License-Identifier: MIT
use oscairn_example_gain::clap_entry;
use oscairn_plugin::clap_sys::process::{CLAP_PROCESS_CONTINUE, CLAP_PROCESS_SLEEP};
use oscairn_plugin::testing::{Harness, Send};

fn tone(frames: usize) -> Vec<Vec<f32>> {
    let wave: Vec<f32> = (0..frames).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
    vec![wave.clone(), wave]
}

#[test]
fn gain_scales_its_input_and_sleeps_on_silence() {
    let mut h = Harness::new(&clap_entry, c"org.oscairn.example.gain", 48000.0, 512).unwrap();
    let mut out = vec![vec![0.0; 512]; 2];
    // At 0 dB (the default is -6) the input passes unchanged, once the 5 ms glide from full scale has passed.
    h.process(&mut tone(512), &mut out, &[Send::Param { time: 0, id: 1, value: 0.0 }]);
    assert_eq!(h.process(&mut tone(512), &mut out, &[]).0, CLAP_PROCESS_CONTINUE);
    assert_eq!(out, tone(512));
    // At -6.02 dB it halves, once the 5 ms glide has passed.
    let half = -20.0 * 2f64.log10();
    h.process(&mut tone(512), &mut out, &[Send::Param { time: 0, id: 1, value: half }]);
    h.process(&mut tone(512), &mut out, &[]);
    for (o, i) in out[0].iter().zip(&tone(512)[0]) {
        assert!((o - i * 0.5).abs() < 1e-5, "{o} vs {i}");
    }
    // Silent input: asleep.
    let mut silent = vec![vec![0.0; 512]; 2];
    assert_eq!(h.process(&mut silent, &mut out, &[]).0, CLAP_PROCESS_SLEEP);
    assert!(out.iter().flatten().all(|&x| x == 0.0));
    // The value is in its state.
    let saved = oscairn_plugin::read_state(&h.save().unwrap()).unwrap().unwrap().values;
    assert!((saved[0].1 - half).abs() < 1e-12);
}

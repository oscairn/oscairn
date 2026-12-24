// SPDX-License-Identifier: AGPL-3.0-or-later
//! Split and Join in the engine's Graph, as core/engine/tests/splitters.cpp drove them: a Split followed by a Join in the same
//! mode gives back the input; summed bands are flat; one band keeps its frequencies and rejects the others.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, GraphRig, Home, Res};
use oscairn_engine_core::graph::{Connection, GRAPH_INPUT, GRAPH_OUTPUT};

const RATE: f64 = 48000.0;
const FRAMES: usize = 256;

/// Graph input -> Split -> (the given lanes) -> Join -> output.
struct Chain {
    g: GraphRig,
    split: u32,
    t: u64,
}
struct Result {
    difference: f64,
    input: f64,
    output: f64,
}
impl Chain {
    fn new(plugin: &str, split_mode: u32, join_mode: u32, lanes: &[u32], bands: u32, crossover: f64) -> Res<Chain> {
        let mut g = GraphRig::with_input(RATE, FRAMES as u32, 2)?;
        let (split, join) = (g.graph.add(plugin, "org.oscairn.split")?, g.graph.add(plugin, "org.oscairn.join")?);
        let wire = |g: &mut GraphRig, from: (u32, u32, u32), to: (u32, u32, u32)| g.graph.connect_audio(&Connection { from, to, channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned());
        wire(&mut g, (GRAPH_INPUT, 0, 0), (split, 0, 0))?;
        for k in lanes {
            wire(&mut g, (split, *k, 0), (join, *k, 0))?;
        }
        wire(&mut g, (join, 0, 0), (GRAPH_OUTPUT, 0, 0))?;
        let (s, j) = (g.host(split), g.host(join));
        s.set_parameter(1, f64::from(split_mode));
        s.set_parameter(2, f64::from(bands));
        s.set_parameter(3, crossover);
        j.set_parameter(1, f64::from(join_mode));
        g.graph.commit(true).map_err(|r| r.0.to_owned())?;
        Ok(Chain { g, split, t: 0 })
    }
    /// Renders `blocks` of `signal`; the largest difference from the input after `settle` blocks, and the RMS of input and
    /// output over the same span.
    fn run(&mut self, signal: impl Fn(f64) -> (f64, f64), blocks: usize, settle: usize) -> Result {
        let (mut difference, mut si, mut so, mut n) = (0f64, 0f64, 0f64, 0u64);
        for b in 0..blocks {
            let mut input = vec![vec![0f32; FRAMES]; 2];
            #[allow(clippy::needless_range_loop)]
            for i in 0..FRAMES {
                let (l, r) = signal(self.t as f64 / RATE);
                (input[0][i], input[1][i]) = (l as f32, r as f32);
                self.t += 1;
            }
            let (ok, ol, or) = self.g.block_in(&input);
            assert!(ok, "render");
            if b < settle {
                continue;
            }
            for i in 0..FRAMES {
                difference = difference.max((f64::from(ol[i]) - f64::from(input[0][i])).abs()).max((f64::from(or[i]) - f64::from(input[1][i])).abs());
                si += f64::from(input[0][i]).powi(2) + f64::from(input[1][i]).powi(2);
                so += f64::from(ol[i]).powi(2) + f64::from(or[i]).powi(2);
                n += 1;
            }
        }
        Result { difference, input: (si / n as f64).sqrt(), output: (so / n as f64).sqrt() }
    }
    fn split_parameter(&self, id: u32, value: f64) {
        self.g.host(self.split).set_parameter(id, value);
    }
}
fn db(ratio: f64) -> f64 {
    20.0 * ratio.log10()
}
fn tone(f: f64) -> impl Fn(f64) -> (f64, f64) {
    move |t| {
        let x = 0.5 * (2.0 * std::f64::consts::PI * f * t).sin();
        (x, x)
    }
}

#[test]
fn split_and_join_give_back_the_input_and_bands_sum_flat_and_separate() -> Res {
    let Some([plugin]) = fixtures(["OSCAIRN_TEST_SPLITTERS"]) else { return Ok(()) };
    let _home = Home::new("graph-splitters")?;
    place("", 0);
    let pi2 = 2.0 * std::f64::consts::PI;
    let music = |t: f64| (0.5 * (pi2 * 440.0 * t).sin() + 0.2 * (pi2 * 3100.0 * t).sin(), 0.3 * (pi2 * 1234.0 * t).sin() - 0.25 * (pi2 * 97.0 * t).sin());
    for (mode, name) in [(0, "left/right"), (1, "mid/side")] {
        let r = Chain::new(&plugin, mode, mode, &[0, 1], 2, 1000.0)?.run(music, 20, 0);
        assert!(r.difference < 1e-6, "a {name} split and join give back the input: {}", r.difference);
    }
    // Left/right lanes carry one channel each: with the right lane missing, the right is silent.
    let mut c = Chain::new(&plugin, 0, 0, &[0], 2, 1000.0)?;
    let (_, l, r) = c.g.block_in(&[vec![0.5; FRAMES], vec![0.25; FRAMES]]);
    assert!(l[10] == 0.5 && r[10] == 0.0, "the left lane is the left channel");
    // Mid/side: without the side lane, the output is mono.
    let mut c = Chain::new(&plugin, 1, 1, &[0], 2, 1000.0)?;
    let (_, l, r) = c.g.block_in(&[vec![0.5; FRAMES], vec![0.25; FRAMES]]);
    assert!((l[10] - 0.375).abs() < 1e-7 && l[10] == r[10], "mid alone is the mono sum");
    // Bands summed back: flat at every frequency, for two to four bands.
    for bands in [2, 3, 4] {
        for f in [40.0, 300.0, 1000.0, 2500.0, 9000.0, 16000.0] {
            let mut c = Chain::new(&plugin, 2, 2, &[0, 1, 2, 3], bands, 1000.0)?;
            c.split_parameter(4, 4000.0);
            c.split_parameter(5, 150.0); // out of order: sorted by the plugin
            let r = c.run(tone(f), 60, 30);
            assert!(db(r.output / r.input).abs() < 0.05, "{bands} bands summed are flat at {f} Hz: {} dB", db(r.output / r.input));
        }
    }
    // Crossovers given out of order are sorted: the lowest band is below the lowest one.
    let mut c = Chain::new(&plugin, 2, 2, &[0], 4, 1000.0)?;
    c.split_parameter(4, 4000.0);
    c.split_parameter(5, 150.0);
    let r = c.run(tone(2000.0), 60, 30);
    assert!(db(r.output / r.input) < -60.0, "2 kHz is far above the lowest band (below 150 Hz): {} dB", db(r.output / r.input));
    // One band of two: its own frequencies pass, the other band's are rejected.
    for (f, expect) in [(100.0, 0.0), (10000.0, -60.0)] {
        let r = Chain::new(&plugin, 2, 2, &[0], 2, 1000.0)?.run(tone(f), 60, 30);
        let level = db(r.output / r.input);
        assert!(if expect == 0.0 { level.abs() < 0.1 } else { level < expect }, "the low band at {f} Hz: {level} dB");
    }
    Ok(())
}

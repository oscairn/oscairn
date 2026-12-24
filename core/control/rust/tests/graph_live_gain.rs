// SPDX-License-Identifier: AGPL-3.0-or-later
//! A live gain ramped over many blocks on the audio thread (the Performance switch's fade), heard sample by sample, as
//! core/engine/tests/live_gain_ramp.cpp checked it. The route carries a constant 1 through slot 1, so the output is the gain.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{GraphRig, Res};
use oscairn_engine_core::graph::{Connection, GRAPH_INPUT, GRAPH_OUTPUT};

const BLOCK: usize = 128;
fn near(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-6
}

struct Rig {
    g: GraphRig,
    heard: Vec<f32>, // every sample rendered
    routed: bool,
}
fn route() -> Connection {
    Connection { from: (GRAPH_INPUT, 0, 0), to: (GRAPH_OUTPUT, 0, 0), channels: 1, gain: 1.0, live: [1, 0, 0, 0] }
}
impl Rig {
    fn new() -> Res<Rig> {
        let mut g = GraphRig::with_input(48000.0, BLOCK as u32, 1)?;
        g.graph.connect_audio(&route()).map_err(|r| r.0.to_owned())?;
        g.graph.commit(false).map_err(|r| r.0.to_owned())?;
        Ok(Rig { g, heard: Vec::new(), routed: true })
    }
    /// One block; checks it ends on the slot's gain.
    fn run(&mut self) -> Vec<f32> {
        let (ok, out, _) = self.g.block_in(&[vec![1.0; BLOCK]]);
        assert!(ok, "render");
        assert!(!self.routed || near(out[BLOCK - 1], self.g.audio.live_gain_to(1)), "a block ends on the slot's gain");
        self.heard.extend(&out);
        out
    }
    fn to(&self) -> f32 {
        self.g.audio.live_gain_to(1)
    }
    /// The largest change between neighboring samples since `from`.
    fn largest_step(&self, from: usize) -> f32 {
        (from + 1..self.heard.len()).map(|i| (self.heard[i] - self.heard[i - 1]).abs()).fold(0.0, f32::max)
    }
}

// 1 to 0 over 600 samples: four full blocks and 88 samples of a fifth. Each block ends where a straight line from 1 to 0 stands, and
// no two samples differ by more than that line's slope.
#[test]
fn a_ramp_over_many_blocks_has_no_step_past_its_slope_and_reaches_zero_when_its_block_ends() -> Res {
    let mut r = Rig::new()?;
    r.run();
    assert!(near(r.to(), 1.0), "starts at 1");
    let start = r.heard.len();
    r.g.graph.ramp_live_gain(1, 1.0, 0.0, 600);
    for k in 1..=6 {
        r.run();
        let expect = (1.0 - (k * BLOCK) as f32 / 600.0).max(0.0);
        assert!(near(r.to(), expect), "ramp across blocks, block {k}: {} against {expect}", r.to());
    }
    assert!(r.largest_step(start - 1) <= 1.0 / 600.0 + 1e-6, "no step larger than the ramp's slope: {}", r.largest_step(start - 1));
    let zero = r.heard[start..].iter().position(|v| *v <= 0.0).unwrap_or(r.heard.len());
    assert_eq!(zero, 639, "reaches 0 at the end of the block the ramp ends in");
    Ok(())
}

// A ramp requested while another runs takes over from its own `from`, without a step.
#[test]
fn a_second_ramp_takes_over_without_a_step() -> Res {
    let mut r = Rig::new()?;
    r.g.graph.ramp_live_gain(1, 1.0, 0.0, 1000);
    r.run();
    r.run();
    let at = r.to();
    assert!(near(at, 1.0 - 256.0 / 1000.0), "the first ramp is under way");
    let start = r.heard.len();
    r.g.graph.ramp_live_gain(1, at, 0.5, 256);
    r.run();
    assert!(near(r.to(), at + (0.5 - at) * 0.5), "the second ramp is half way after one block");
    r.run();
    assert!(near(r.to(), 0.5), "the second ramp is done after two");
    r.run();
    assert!(near(r.to(), 0.5), "and stays");
    assert!(r.largest_step(start - 1) <= (at - 0.5) / 256.0 + 1e-6, "no step at the hand-over");
    Ok(())
}

// A zero-length ramp is a one-block ramp from where the slot stands, never a jump.
#[test]
fn a_zero_length_ramp_is_a_one_block_ramp() -> Res {
    let mut r = Rig::new()?;
    r.run();
    let start = r.heard.len();
    r.g.graph.ramp_live_gain(1, 1.0, 0.0, 0);
    r.run();
    assert!(near(r.to(), 0.0), "a zero-length ramp lands in one block");
    assert!(r.largest_step(start - 1) <= 1.0 / BLOCK as f32 + 1e-6, "and does not jump");
    Ok(())
}

// A route taken off the slot mid-ramp: the ramp is the slot's, so it runs on with no route, and a route put back hears it where it
// stands on schedule. set_live_gain mid-ramp ends the ramp with a one-block ramp to its gain.
#[test]
fn the_ramp_is_the_slots_and_runs_on_without_its_route() -> Res {
    let mut r = Rig::new()?;
    r.g.graph.ramp_live_gain(1, 1.0, 0.0, 1024);
    r.run();
    r.g.graph.disconnect_route(&route()).map_err(|e| e.0.to_owned())?;
    r.g.graph.commit(false).map_err(|e| e.0.to_owned())?;
    r.routed = false;
    let out = r.run();
    r.routed = true;
    assert!(out[0] == 0.0 && out[BLOCK - 1] == 0.0, "no route, no sound");
    assert!(near(r.to(), 1.0 - 256.0 / 1024.0), "the slot's ramp runs on without a route");
    r.g.graph.connect_audio(&route()).map_err(|e| e.0.to_owned())?;
    r.g.graph.commit(false).map_err(|e| e.0.to_owned())?;
    r.run();
    assert!(near(r.to(), 1.0 - 384.0 / 1024.0), "a route put back hears the ramp on schedule");
    let at = r.to();
    let start = r.heard.len();
    r.g.graph.set_live_gain(1, 0.9, true);
    r.run();
    assert!(near(r.to(), 0.9), "set_live_gain ends the ramp in one block");
    assert!(r.largest_step(start - 1) <= (0.9 - at) / BLOCK as f32 + 1e-6, "without a step");
    r.run();
    assert!(near(r.to(), 0.9), "and the old ramp does not come back");
    Ok(())
}

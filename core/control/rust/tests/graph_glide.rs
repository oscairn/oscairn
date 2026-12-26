// SPDX-License-Identifier: AGPL-3.0-or-later
//! `Graph::glide_parameter` (#497) heard sample by sample: the fixture plays exactly its gain while a note is held.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, GraphRig, Res};
use oscairn_engine_core::Event;

const BLOCK: usize = 128;
const GAIN: u32 = 7;

fn held(gain: f64) -> Res<Option<(GraphRig, u32)>> {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(None) };
    let mut g = GraphRig::new(48000.0, BLOCK as u32)?;
    let n = g.graph.add(&fixture, "org.kick.test.synth")?;
    g.wire(n, oscairn_engine_core::graph::GRAPH_OUTPUT)?;
    g.feed(n, None)?;
    g.commit()?;
    assert!(g.graph.queue_parameter(n, GAIN, gain));
    g.render(BLOCK, 4, &[Event::midi(0x90, 60, 100, 0)]);
    Ok(Some((g, n)))
}
fn largest_step(out: &[f32]) -> f64 {
    out.windows(2).map(|w| f64::from((w[1] - w[0]).abs())).fold(0.0, f64::max)
}
fn near(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() < 1e-6
}

#[test]
fn a_glide_moves_in_small_steps_and_ends_on_its_value() -> Res {
    let Some((mut g, n)) = held(0.2)? else { return Ok(()) };
    assert!(g.graph.glide_parameter(n, GAIN, 0.2, 0.8));
    let out = g.render(BLOCK, 5, &[]);
    // 32 of the glide's 480 frames at a time.
    assert!(largest_step(&out) <= 0.6 * 32.0 / 480.0 + 1e-6, "a step of {}", largest_step(&out));
    assert!(out.windows(2).all(|w| w[1] >= w[0]), "it only rises");
    assert!(out[0] < 0.25 && out[200] > 0.4 && out[200] < 0.5, "{} then {}", out[0], out[200]);
    assert!(near(out[480], 0.8) && near(out[out.len() - 1], 0.8), "ends at {}", out[480]);
    Ok(())
}

#[test]
fn a_new_value_on_the_way_goes_on_from_where_the_glide_is_and_a_plain_one_ends_it() -> Res {
    let Some((mut g, n)) = held(0.2)? else { return Ok(()) };
    assert!(g.graph.glide_parameter(n, GAIN, 0.2, 0.8));
    let mut out = g.render(BLOCK, 2, &[]);
    assert!(g.graph.glide_parameter(n, GAIN, 0.2, 0.3)); // its start is where the first one is, not 0.2
    out.extend(g.render(BLOCK, 5, &[]));
    assert!(largest_step(&out) <= 0.6 * 32.0 / 480.0 + 1e-6, "a step of {}", largest_step(&out));
    assert!(near(out[out.len() - 1], 0.3));
    assert!(g.graph.glide_parameter(n, GAIN, 0.3, 0.8));
    g.render(BLOCK, 1, &[]);
    assert!(g.graph.queue_parameter(n, GAIN, 0.4));
    let out = g.render(BLOCK, 5, &[]);
    assert!(out.iter().all(|&v| near(v, 0.4)), "the plain value stays");
    Ok(())
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine's output guard with the voice fixture, as core/engine/tests/output_guard.cpp drove it: a plugin's block holding 1e9
//! is not heard and is counted on its node, a loud block and one carrying data pass, the plugin plays on, a worker unrestarted.
//! In the engine and in workers.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixture_env, fixtures, place, placements, GraphRig, Home, Res};
use oscairn_engine_core::Event;

const FRAMES: usize = 128;

struct Played {
    worst: f32,
    loud: f32,
    data: f32,
    after: f32,
    finite: bool,
    blocks: u64,
    in_a_row: u32,
    restarts: u64,
    longest_run: u32,
}
/// The fixture's output as OSCAIRN_FIXTURE_OUTPUT says ("41:1e9,61:15,71:4095": call:value, calls from 1), for `blocks` blocks.
fn play(plugin: &str, output: &str, blocks: usize) -> Res<Played> {
    fixture_env("OSCAIRN_FIXTURE_OUTPUT", Some(output));
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let added = g.plug(plugin, "", &[]);
    fixture_env("OSCAIRN_FIXTURE_OUTPUT", None);
    let a = added?;
    let mut r = Played { worst: 0.0, loud: 0.0, data: 0.0, after: 0.0, finite: true, blocks: 0, in_a_row: 0, restarts: 0, longest_run: 0 };
    for block in 0..blocks {
        let events = if block == 2 { vec![Event::note(true, 60, 1.0, 0, 0, 0)] } else { vec![] };
        let (_, left, _) = g.block(FRAMES, &events);
        for v in &left {
            r.finite &= v.is_finite();
            let slot = match block {
                60 => &mut r.loud,
                70 => &mut r.data,
                _ => &mut r.worst,
            };
            *slot = slot.max(v.abs());
            if block >= 80 {
                r.after = r.after.max(v.abs());
            }
        }
        r.longest_run = r.longest_run.max(g.graph.output_guard(a).1);
    }
    (r.blocks, r.in_a_row) = g.graph.output_guard(a);
    r.restarts = g.host(a).statistics().restarts;
    Ok(r)
}

#[test]
fn a_runaway_block_is_not_heard_and_a_loud_one_is() -> Res {
    let Some([plugin]) = fixtures(["OSCAIRN_TEST_VOICES"]) else { return Ok(()) };
    let _home = Home::new("graph-output-guard")?;
    for (name, worker, hosts) in placements().into_iter().filter(|p| p.2 == 0) {
        place(&worker, hosts);
        let where_ = format!("in {name}");
        // Calls from 1: block b is call b+1. 1e9 in block 40, a loud 15 in block 60.
        let r = play(&plugin, "41:1e9,61:15,71:4095", 100)?;
        assert_eq!(r.blocks, 1, "{where_}: the 1e9 block is not heard");
        assert!(r.finite && r.worst <= 1.0, "{where_}: nothing past +120 dBFS reaches the mix: {}", r.worst);
        assert!((r.loud - 15.0).abs() < 1e-3, "{where_}: a legitimately loud block is heard: {}", r.loud);
        assert!((r.data - 4095.0).abs() < 1e-3, "{where_}: a block carrying data is heard: {}", r.data);
        assert!(r.restarts == 0 && r.in_a_row == 0 && r.after > 0.05, "{where_}: the plugin plays on, unrestarted, its run over: {}", r.after);
        // From block 20 on, 2.7e8 in every block for 200 (the runaway seen): a run of 200, the plugin not restarted.
        let s = play(&plugin, "21:2.7e8:200", 260)?;
        assert!(s.longest_run == 200 && s.blocks == 200 && s.restarts == 0 && s.worst <= 1.0, "{where_}: 200 runaway blocks in a row show as a run of 200: {}", s.longest_run);
        // NaN and Inf are stopped by the CLAP host before the guard; nothing not finite reaches the mix.
        for bad in ["21:nan", "21:inf"] {
            let x = play(&plugin, bad, 60)?;
            assert!(x.finite && x.worst <= 1.0, "{where_}: {bad}: nothing not finite reaches the mix");
        }
    }
    place("", 0);
    Ok(())
}

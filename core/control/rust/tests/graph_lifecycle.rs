// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine's Graph under overflow and failure, with the lifecycle fixture, as core/engine/tests/graph_lifecycle.cpp drove it:
//! a late note-off surviving saturated sources, the drops counted, and a retiring node whose plugin fails every block.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, GraphRig, Home, Res};
use oscairn_engine_core::graph::{Connection, GRAPH_INPUT, GRAPH_OUTPUT};

const RATE: f64 = 48000.0;

fn connect(g: &mut GraphRig, from: u32, to: u32) -> Res {
    g.graph.connect_audio(&Connection { from: (from, 0, 0), to: (to, 0, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())
}

#[test]
fn a_late_note_off_survives_saturated_sources_and_the_discarded_burst_is_counted() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_LIFECYCLE"]) else { return Ok(()) };
    let _home = Home::new("graph-lifecycle-overflow")?;
    place("", 0);
    for parameters in [false, true] {
        let mut g = GraphRig::new(RATE, 64)?;
        let [early, early2, early3, late, sink] = [(); 5].map(|()| g.graph.add(&fixture, ""));
        let (early, early2, early3, late, sink) = (early?, early2?, early3?, late?, sink?);
        for source in [early, early2, early3] {
            if parameters {
                g.graph.map_param_target(source, 0, sink, 2).map_err(|r| r.0.to_owned())?;
            } else {
                g.graph.connect_notes(source, sink, &[]).map_err(|r| r.0.to_owned())?;
            }
        }
        g.graph.connect_notes(late, sink, &[]).map_err(|r| r.0.to_owned())?;
        connect(&mut g, sink, GRAPH_OUTPUT)?;
        g.graph.commit(true).map_err(|r| r.0.to_owned())?;
        let mode = |g: &GraphRig, node: u32, value: f64| g.host(node).set_parameter(1, value);
        mode(&g, late, 1.0);
        let (ok, l, _) = g.block(64, &[]);
        assert!(ok && l[0] == 1.0, "a held note before the overflow");
        let burst = if parameters { -512.0 } else { 512.0 };
        [early, early2, early3].iter().for_each(|n| {
            mode(&g, *n, burst);
        });
        mode(&g, late, -1.0);
        let (ok, l, _) = g.block(64, &[]);
        assert!(ok && l[0] == 0.0, "the late note-off survives the saturated earlier sources through the emergency release");
        // Notes: three full sources and the late release, past the process's events; parameters: the 1,024 lane points past the target's 512, thinned.
        assert_eq!(g.graph.event_drops(), if parameters { 1024 } else { 1537 }, "the discarded burst is counted (parameters: {parameters})");
        mode(&g, late, 1.0);
        let (ok, l, _) = g.block(64, &[]);
        assert!(ok && l[0] == 1.0, "new notes play after the overflow");
    }
    Ok(())
}

// A retiring node whose plugin fails every block (a worker that died and did not restart) is never rendered. Only rendered blocks
// once counted toward its limit, so it was never idle and the engine carried the dead plugin for its whole life.
#[test]
fn a_retiring_node_whose_plugin_fails_every_block_becomes_idle_at_its_limit() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_LIFECYCLE"]) else { return Ok(()) };
    let _home = Home::new("graph-lifecycle-retiring")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 64)?;
    let s = g.graph.add(&fixture, "")?;
    g.graph.connect_notes(GRAPH_INPUT, s, &[]).map_err(|r| r.0.to_owned())?;
    connect(&mut g, s, GRAPH_OUTPUT)?;
    g.graph.commit(true).map_err(|r| r.0.to_owned())?;
    g.graph.set_retiring(s, true);
    g.host(s).set_parameter(1, 4.0);
    g.graph.commit(true).map_err(|r| r.0.to_owned())?;
    for _ in 0..10 {
        assert!(!g.block(64, &[]).0, "a plugin that errs refuses every block");
    }
    assert!(!g.graph.idle(s, u64::MAX, 64 * 11, u64::MAX), "not idle before its limit has passed");
    assert!(g.graph.idle(s, u64::MAX, 64 * 8, u64::MAX), "an unrendered block counts toward the limit as silence does");
    Ok(())
}

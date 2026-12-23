// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine's Graph alone, as core/engine/tests drove it: the smallest check, of the harness the other graph_*.rs use.
mod common;
use common::{fixtures, place, GraphRig, Home, Res};
use oscairn_engine_core::Event;
use oscairn_engine_core::graph::{Connection, GRAPH_INPUT, GRAPH_OUTPUT};

#[test]
fn a_note_sounds() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-harness")?;
    place("", 0);
    let mut g = GraphRig::new(48000.0, 128)?;
    let n = g.graph.add(&synth, "")?;
    g.graph.connect_notes(GRAPH_INPUT, n, &[]).map_err(|r| r.0.to_owned())?;
    g.graph.connect_audio(&Connection { from: (n, 0, 0), to: (GRAPH_OUTPUT, 0, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())?;
    g.graph.commit(true).map_err(|r| r.0.to_owned())?;
    let (_, quiet, _) = g.block(128, &[]);
    let (ok, l, _) = g.block(128, &[Event::note(true, 60, 0.8, 0, 0, 0)]);
    assert!(ok && quiet.iter().all(|v| *v == 0.0) && l.iter().any(|v| *v != 0.0));
    Ok(())
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! A panic inside a block of the graph (#851, #868): it comes out of the block, for the host to catch, and the graph plays on.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, peak, place, placements, GraphRig, Home, Res};
use oscairn_engine_core::graph::{Listener, MidiTap, GRAPH_INPUT};
use oscairn_engine_core::Event;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Told a node's events, it panics: where the graph calls out in the middle of a block, through the core's table of calls.
struct Panics;
impl Listener for Panics {
    fn events(&mut self, _: u32, _: &[Event], _: bool) {
        panic!("a panic in a block, for this test");
    }
}

#[test]
fn a_panic_in_a_block_costs_that_block_and_leaves_no_note_hanging() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-panic")?;
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let mut g = GraphRig::new(48000.0, 128)?;
        g.graph.set_offline(true)?; // every block waits for its worker
        g.graph.set_midi_taps(&[MidiTap { key: 1, from: GRAPH_INPUT, zones: vec![], ports: 1, channel: 0, destination: 0 }]).map_err(|r| r.0.to_owned())?;
        g.plug(&synth, "", &[])?;
        g.block_midi(128, &[Event::note(true, 60, 1.0, 0, 0, 0)]);
        assert!(peak(&g.render(128, 20, &[])) > 0.0, "{name}: the note sounds");
        // The key comes up in the block that panics: its release is lost with it.
        let up = [Event::note(false, 60, 0.0, 0, 0, 0)];
        catch_unwind(AssertUnwindSafe(|| g.block_listening(128, &up, &mut Panics))).map(|_| ()).expect_err("the panic comes out of the block");
        // As the Session does for a block that failed (fail_block): every note let go in the next one.
        g.audio.panic_input();
        g.audio.panic_notes();
        let midi = g.block_midi(128, &[]);
        assert!(midi.iter().any(|m| m.0 & 0xF0 == 0x80), "{name}: the hardware's note is let go too: {midi:?}");
        g.render(128, 750, &[]); // 2 s: past the synth's release
        assert_eq!(peak(&g.render(128, 20, &[])), 0.0, "{name}: no note hangs");
        assert!(peak(&g.render(128, 20, &[Event::note(true, 64, 1.0, 0, 0, 0)])) > 0.0, "{name}: and it plays on");
    }
    Ok(())
}

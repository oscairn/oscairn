// SPDX-License-Identifier: AGPL-3.0-or-later
//! A host that resets its plugin on its own (a panic, an event overflow) ends every note it sent: CLAP's reset has no output
//! events, so the plugin sends no NOTE_END for them. The graph must forget them, or a held note it kept would keep a retiring node
//! from going, hold a place under the note limit, and count as a live note in the shared budget. As
//! core/engine/tests/reset_notes.cpp drove it: the tail fixture ends its voice on reset without NOTE_END; its host is reset behind
//! the graph's back in the engine, through a prepared instrument, in a worker, and a Basic Synth two nodes share.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, GraphRig, Home, Res};
use oscairn_engine_core::context::SoundContext;
use oscairn_engine_core::graph::{Connection, Listener, Zone, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::plugin::Plugin;
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::Event;
use std::sync::Arc;

const RATE: f64 = 48000.0;
const FRAMES: usize = 128;
const NEVER: u64 = 1 << 40;

/// What a node was sent: chokes and volume expressions, the graph giving a note up.
#[derive(Default)]
struct Heard {
    chokes: u32,
    fades: u32,
}
impl Listener for Heard {
    fn events(&mut self, _: u32, events: &[Event], emitted: bool) {
        if emitted {
            return;
        }
        self.chokes += events.iter().filter(|e| e.kind() == 2).count() as u32;
        self.fades += events.iter().filter(|e| e.kind() == 4 && e.i32_at(16) == 0).count() as u32; // CLAP_NOTE_EXPRESSION_VOLUME
    }
}
fn render(g: &mut GraphRig, events: &[Event]) {
    assert!(g.block(FRAMES, events).0, "rendered");
}
fn out(from: u32) -> Connection {
    Connection { from: (from, 0, 0), to: (GRAPH_OUTPUT, 0, 0), channels: 1, gain: 1.0, live: [0; 4] }
}

/// `node` plays `host`, which is also what resets: the plugin's own host, which the graph does not know.
fn single(name: &str, host: Arc<Host>) -> Res {
    let mut g = GraphRig::new(RATE, FRAMES as u32)?;
    let n = g.graph.add_host(host.clone())?;
    let mut one = Zone::new([0, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0);
    one.max_notes = 1;
    g.graph.connect_notes(GRAPH_INPUT, n, &[one]).map_err(|r| r.0.to_owned())?;
    g.graph.connect_audio(&out(n)).map_err(|r| r.0.to_owned())?;
    g.graph.set_retiring(n, true);
    g.graph.commit(false).map_err(|r| r.0.to_owned())?;
    g.graph.set_voice_budget(1e6); // far above what it takes: nothing is given up, but its notes are counted
    (0..10).for_each(|_| render(&mut g, &[]));
    render(&mut g, &[Event::note(true, 60, 0.8, 0, 0, 0)]);
    (0..10).for_each(|_| render(&mut g, &[]));
    assert_eq!(g.graph.sounding(n), 1, "{name}: the held note sounds");
    let measured = g.graph.note_cost(n).ok_or("a cost")?.per_note;
    assert!(measured >= 0.0, "{name}: its cost per note is measured");
    host.panic();
    (0..20).for_each(|_| render(&mut g, &[]));
    assert_eq!(g.graph.sounding(n), 0, "{name}: the reset note no longer sounds");
    assert!(g.graph.idle(n, 1024, NEVER, NEVER), "{name}: the node may go, silent with no note sounding");
    assert_eq!(g.graph.note_cost(n).ok_or("a cost")?.per_note, measured, "{name}: no block counted a live note since the reset");
    let mut heard = Heard::default();
    assert!(g.block_listening(FRAMES, &[Event::note(true, 64, 0.8, 0, 0, 0)], &mut heard).0, "{name}: rendered");
    assert!(heard.chokes == 0 && heard.fades == 0, "{name}: the next note takes no place a reset note held");
    Ok(())
}

#[test]
fn a_reset_behind_the_graphs_back_ends_the_notes_it_sent() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("graph-reset-notes")?;
    let tail = "org.kick.test.tail";
    let load = || Plugin::load(&fixture, tail, RATE, FRAMES as u32, false, 0, None).map_err(|f| f.message);
    place("", 0);
    single("in the engine", Arc::new(Host::direct(load()?)))?;
    single("through a prepared instrument", Arc::new(Host::wrap(load()?, RATE, FRAMES as u32)))?;
    for (name, worker) in [("in a worker", false), ("through a prepared instrument, in a worker", true)] {
        let Some(path) = std::env::var("OSCAIRN_VERSIONS_WORKER").ok().filter(|p| !p.is_empty()) else { break };
        place(&path, 0);
        let plugin = load()?;
        assert!(matches!(plugin, Plugin::Worker(_)), "the fixture in a worker");
        single(name, Arc::new(if worker { Host::wrap(plugin, RATE, FRAMES as u32) } else { Host::direct(plugin) }))?;
    }
    place("", 0);
    Ok(())
}

#[test]
fn a_reset_of_an_instance_two_nodes_share_ends_both_nodes_notes() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-reset-notes-shared")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, FRAMES as u32)?;
    let plugin = Arc::new(Host::wrap(Plugin::load(&synth, "", RATE, FRAMES as u32, false, 0, None).map_err(|f| f.message)?, RATE, FRAMES as u32));
    let engine = SoundContext::lead(&plugin).ok_or("the Basic Synth can share")?;
    let sound = |name| plugin.prepare_sound(name, &[], "", "", "", "", "").map_err(|f| f.message);
    let (sa, sb) = (sound("A")?, sound("B")?);
    let a = g.graph.add_host(Arc::new(Host::Context(SoundContext::new(engine.clone(), 0, 1, Some(sa), false)?)))?;
    let b = g.graph.add_host(Arc::new(Host::Context(SoundContext::new(engine, 1, 2, Some(sb), false)?)))?;
    let low = Zone::new([0, 63], [0.0, 1.0], 0xffff, 0, 1.0, 0.0);
    let high = Zone::new([64, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0);
    g.graph.connect_notes(GRAPH_INPUT, a, &[low]).map_err(|r| r.0.to_owned())?;
    g.graph.connect_notes(GRAPH_INPUT, b, &[high]).map_err(|r| r.0.to_owned())?;
    let stereo = |n| Connection { channels: 2, ..out(n) };
    g.graph.connect_audio(&stereo(a)).map_err(|r| r.0.to_owned())?;
    g.graph.connect_audio(&stereo(b)).map_err(|r| r.0.to_owned())?;
    g.graph.set_retiring(a, true);
    g.graph.set_retiring(b, true);
    g.graph.commit(false).map_err(|r| r.0.to_owned())?;
    (0..4).for_each(|_| render(&mut g, &[]));
    render(&mut g, &[Event::note(true, 40, 0.8, 0, 0, 0), Event::note(true, 90, 0.8, 0, 0, 0)]);
    (0..10).for_each(|_| render(&mut g, &[]));
    assert!(g.graph.sounding(a) == 1 && g.graph.sounding(b) == 1, "shared: each node's held note sounds");
    plugin.panic();
    (0..40).for_each(|_| render(&mut g, &[]));
    assert!(g.graph.sounding(a) == 0 && g.graph.sounding(b) == 0, "shared: neither node's reset note sounds: {} and {}", g.graph.sounding(a), g.graph.sounding(b));
    assert!(g.graph.idle(a, 1024, NEVER, NEVER) && g.graph.idle(b, 1024, NEVER, NEVER), "shared: both nodes may go");
    Ok(())
}

//! The graph's replacement plan (graph.cpp's prepareReplacement, carryOver, publishReplacement, silent): a node carried
//! over stays in use and retires with fresh counters, one left behind goes to the removed list, and the audio thread
//! takes a published replacement as a new Performance (beginBlock's true).
use oscairn_engine_core::graph::{Connection, Graph, GRAPH_INPUT, GRAPH_OUTPUT};
use std::collections::BTreeSet;

fn wire(g: &mut Graph, node: u32) -> Result<(), String> {
    g.connect_notes(GRAPH_INPUT, node, &[]).map_err(|r| r.0.to_string())?;
    let to_output = Connection { from: (node, 0, 0), to: (GRAPH_OUTPUT, 0, 0), channels: 2, gain: 1.0, live: [0; 4] };
    g.connect_audio(&to_output).map_err(|r| r.0.to_string())
}

#[test]
fn replacement_carries_over_and_removes() -> Result<(), String> {
    // ctest's control-rust passes a fixture plugin; a bare cargo test has none to load.
    let Some(path) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
        eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
        return Ok(());
    };
    let (mut g, mut audio) = Graph::new(48000.0, 64).map_err(|r| r.0.to_string())?;
    let (mut left, mut right) = (vec![0f32; 64], vec![0f32; 64]);
    let mut block = |audio: &mut oscairn_engine_core::graph::GraphAudio| {
        let replaced = audio.begin_block();
        audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 64, None, &[], None);
        replaced
    };
    let a = g.add(&path, "")?;
    wire(&mut g, a)?;
    g.commit(false).map_err(|r| r.0.to_string())?;
    assert!(!block(&mut audio), "a commit is no replacement");

    // A replacement with a new node beside the old one, carried over.
    let mut next = g.prepare_replacement().map_err(|r| r.0.to_string())?;
    let b = next.add(&path, "")?;
    assert_eq!(b, a + 1, "its IDs go on from the current graph's");
    wire(&mut next, b)?;
    next.carry_over(&g, &BTreeSet::from([a])).map_err(|r| r.0.to_string())?;
    assert_eq!(next.carry_over(&g, &BTreeSet::from([a])).map_err(|r| r.0), Err("a carried-over node ID is taken"));
    assert!(!next.silent(a, 0), "a node carried over is not idle until it has been counted again");
    let same = |x: &Graph, y: &Graph| x.node(a).zip(y.node(a)).is_some_and(|(m, n)| std::sync::Arc::ptr_eq(&m.host, &n.host));
    assert!(same(&next, &g), "the same plugin");
    let from_a = |x: &Graph| x.audio_routes().iter().filter(|r| r.from.0 == a).map(|r| r.channels).sum::<u32>();
    assert_eq!(from_a(&next), from_a(&g), "its routes to the output come along");
    assert!(from_a(&g) > 0);
    // A mapping made on the replacement is the graph's once published (Graph::publishReplacement's paramTargets_).
    next.map_param_target(b, 1, a, 1).map_err(|r| r.0.to_string())?;
    let mut published = false;
    g.publish_replacement(&mut next, || published = true).map_err(|r| r.0.to_string())?;
    assert!(published);
    assert_eq!(g.mappings().len(), 1, "the replacement's mappings come with it");
    assert!(g.planned(a) && g.planned(b), "its nodes are the planned ones (notePlanned)");
    drop(next); // it holds the old graph's tables and nodes now, as the C++ open's does until it returns
    assert_eq!(g.held_removed(), 0, "a node carried over is not removed");
    assert!(g.contains(a) && g.contains(b));
    assert!(block(&mut audio), "the audio thread takes it as a replacement");
    assert!(!block(&mut audio));

    // The next replacement leaves both behind: both go to the removed list, once each.
    let mut next = g.prepare_replacement().map_err(|r| r.0.to_string())?;
    let c = next.add(&path, "")?;
    assert_eq!(c, b + 1);
    g.publish_replacement(&mut next, || {}).map_err(|r| r.0.to_string())?;
    drop(next);
    assert!(g.mappings().is_empty(), "the last Performance's mapping goes with it");
    assert!(g.planned(c) && !g.planned(a));
    assert_eq!(g.held_removed(), 2, "the nodes left behind, held while the old plan may still play them");
    assert!(!g.contains(a) && g.contains(c));
    for _ in 0..4 {
        block(&mut audio);
        g.collect();
    }
    assert_eq!(g.held_removed(), 0, "freed once the old plan is let go");
    assert!(g.silent(a, 0), "a node not here is silent");

    // A replacement for another device layout is refused before anything changes.
    let (mut other, _) = Graph::new(44100.0, 64).map_err(|r| r.0.to_string())?;
    assert_eq!(g.publish_replacement(&mut other, || {}).map_err(|r| r.0), Err("Replacement device layout mismatch"));
    assert!(g.contains(c));
    Ok(())
}

/// Graph::ringOut when one of the outgoing chain's plugins was taken over by the incoming Performance (performance_switch.cpp):
/// the synth plays into a Delay that rings out and into another plugin taken over (not carried, added again under a new ID).
/// The way into the Delay still rings out of the ring-out buffer (two channels), the other is left out and counted; before,
/// one such way left none at all.
#[test]
fn a_way_into_a_plugin_taken_over_is_left_out_of_the_ring_out() -> Result<(), String> {
    let (Some(synth), Some(delay)) = (std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()), std::env::var("OSCAIRN_TEST_EFFECT").ok().filter(|p| !p.is_empty()))
    else {
        eprintln!("OSCAIRN_TEST_PLUGIN or OSCAIRN_TEST_EFFECT not set: skipped");
        return Ok(());
    };
    let why = |r: oscairn_engine_core::graph::Refused| r.0.to_string();
    let (mut g, _audio) = Graph::new(48000.0, 128).map_err(why)?;
    let (s, fx, taken) = (g.add(&synth, "")?, g.add(&delay, "")?, g.add(&delay, "")?);
    let audio = |from, to| Connection { from: (from, 0, 0), to: (to, 0, 0), channels: 2, gain: 1.0, live: [0; 4] };
    for (from, to) in [(s, fx), (fx, GRAPH_OUTPUT), (s, taken), (taken, GRAPH_OUTPUT)] {
        g.connect_audio(&audio(from, to)).map_err(why)?;
    }
    g.commit(false).map_err(why)?;
    let (mut next, _) = Graph::new(48000.0, 128).map_err(why)?;
    next.carry_over(&g, &BTreeSet::from([fx])).map_err(why)?;
    let host = |id| g.node(id).map(|n| n.host.clone()).ok_or("no node");
    let now = next.add_host(host(s)?)?;
    next.add_host(host(taken)?)?;
    let lost = next.ring_out(&g, s, now).map_err(why)?;
    assert!(next.ring_out_routes(now) == 2 && lost == 2, "a way into a plugin taken over is left out, the others ring: {} routes, {lost} left out", next.ring_out_routes(now));
    Ok(())
}

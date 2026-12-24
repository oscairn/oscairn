// SPDX-License-Identifier: AGPL-3.0-or-later
//! The engine's Graph with the sequencer, the Basic Synth, the Delay and the kick fixture, as core/engine/tests' graph_test and
//! param_target drove it: fan-out and summing, note merging, live editing from another thread, and a parameter-target lane.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, GraphRig, Home, Res};
use oscairn_engine_core::graph::{Connection, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::Event;

const RATE: f64 = 48000.0;
const BLOCK: usize = 256;

fn audio(from: u32, to: u32) -> Connection {
    Connection { from: (from, 0, 0), to: (to, 0, 0), channels: 2, gain: 1.0, live: [0; 4] }
}
/// The kick fixture's one output channel to the left.
fn mono(g: &mut GraphRig, from: u32) -> Res {
    g.graph.connect_audio(&Connection { channels: 1, ..audio(from, GRAPH_OUTPUT) }).map_err(|r| r.0.to_owned())
}
fn commit(g: &mut GraphRig) -> Res {
    g.graph.commit(true).map_err(|r| r.0.to_owned())
}
fn notes(g: &mut GraphRig, from: u32, to: u32) -> Res {
    g.graph.connect_notes(from, to, &[]).map_err(|r| r.0.to_owned())
}
fn route(g: &mut GraphRig, from: u32, to: u32) -> Res {
    g.graph.connect_audio(&audio(from, to)).map_err(|r| r.0.to_owned())
}
/// Both channels of `seconds` of blocks, as the C++ test interleaved them.
fn render(g: &mut GraphRig, seconds: f64, mut events_at: impl FnMut(usize) -> Vec<Event>) -> Vec<f32> {
    let mut out = Vec::new();
    for pos in (0..(seconds * RATE) as usize).step_by(BLOCK) {
        let events = events_at(pos);
        let (ok, l, r) = g.block(BLOCK, &events);
        assert!(ok, "process");
        out.extend(l);
        out.extend(r);
    }
    out
}

#[test]
fn two_synths_into_one_delay_are_exactly_twice_the_single_chain() -> Res {
    let Some([sequencer, synth, delay]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("graph-basics-fan-out")?;
    place("", 0);
    let mut one = GraphRig::new(RATE, BLOCK as u32)?;
    let (seq, syn, fx) = (one.graph.add(&sequencer, "")?, one.graph.add(&synth, "")?, one.graph.add(&delay, "")?);
    notes(&mut one, seq, syn)?;
    route(&mut one, syn, fx)?;
    route(&mut one, fx, GRAPH_OUTPUT)?;
    commit(&mut one)?;
    let single = render(&mut one, 2.0, |_| vec![]);

    let mut two = GraphRig::new(RATE, BLOCK as u32)?;
    let (seq, a, b, fx) = (two.graph.add(&sequencer, "")?, two.graph.add(&synth, "")?, two.graph.add(&synth, "")?, two.graph.add(&delay, "")?);
    notes(&mut two, seq, a)?;
    notes(&mut two, seq, b)?;
    route(&mut two, a, fx)?;
    route(&mut two, b, fx)?;
    route(&mut two, fx, GRAPH_OUTPUT)?;
    commit(&mut two)?;
    let layered = render(&mut two, 2.0, |_| vec![]);

    assert!(single.iter().any(|v| *v != 0.0), "the fan-out test rendered silence");
    for (i, (l, s)) in layered.iter().zip(&single).enumerate() {
        assert!(*l == 2.0 * s, "sample {i}: {l}, expected 2 x {s}");
    }
    Ok(())
}

#[test]
fn external_and_sequencer_notes_merge_at_their_samples() -> Res {
    let Some([sequencer, fixture]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("graph-basics-merge")?;
    place("", 0);
    // The fixture instrument outputs a constant while a note is held. The sequencer holds a note from each step for half a step
    // (3000 samples at 120 BPM), so 4000..5999 is silent unless the external note-on at 4000 is merged in.
    let mut g = GraphRig::new(RATE, BLOCK as u32)?;
    let (seq, inst) = (g.graph.add(&sequencer, "")?, g.graph.add(&fixture, "")?);
    notes(&mut g, seq, inst)?;
    notes(&mut g, GRAPH_INPUT, inst)?;
    mono(&mut g, inst)?;
    commit(&mut g)?;
    let external = Event::note(true, 64, 1.0, (4000 % BLOCK) as u32, 0, 0);
    let out = render(&mut g, 0.15, |pos| if pos == (4000 / BLOCK) * BLOCK { vec![external] } else { vec![] });
    let left_at = |frame: usize| out[(frame / BLOCK) * 2 * BLOCK + frame % BLOCK];
    assert!(left_at(100) != 0.0 && left_at(3500) == 0.0, "the sequencer's own notes did not play as expected");
    assert!(left_at(3999) == 0.0 && left_at(4000) != 0.0 && left_at(5900) != 0.0, "the external note was not merged in at its sample");
    Ok(())
}

#[test]
fn a_cycle_is_refused_and_the_previous_plan_keeps_playing_and_invalid_connections_are_refused() -> Res {
    let Some([sequencer, synth, delay]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("graph-basics-cycle")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, BLOCK as u32)?;
    let (seq, syn, d1, d2) = (g.graph.add(&sequencer, "")?, g.graph.add(&synth, "")?, g.graph.add(&delay, "")?, g.graph.add(&delay, "")?);
    notes(&mut g, seq, syn)?;
    route(&mut g, syn, d1)?;
    route(&mut g, d1, GRAPH_OUTPUT)?;
    commit(&mut g)?;
    route(&mut g, d1, d2)?;
    route(&mut g, d2, d1)?;
    assert!(g.graph.commit(true).is_err(), "a cycle was accepted");
    let out = render(&mut g, 0.2, |_| vec![]);
    assert!(out.iter().any(|v| *v != 0.0), "the previous plan stopped playing after a rejected commit");
    assert!(g.graph.connect_audio(&audio(seq, GRAPH_OUTPUT)).is_err(), "a sequencer has no audio");
    assert!(g.graph.connect_notes(syn, d1, &[]).is_err(), "a synth sends no notes");
    assert!(g.graph.connect_notes(GRAPH_INPUT, seq, &[]).is_err(), "the sequencer takes no notes");
    assert!(g.graph.connect_audio(&audio(syn, 9999)).is_err(), "no such node");
    Ok(())
}

#[test]
fn eighty_commits_while_another_thread_renders_fail_no_block() -> Res {
    let Some([sequencer, synth, delay]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
    let _home = Home::new("graph-basics-live")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, BLOCK as u32)?;
    let (seq, syn) = (g.graph.add(&sequencer, "")?, g.graph.add(&synth, "")?);
    notes(&mut g, seq, syn)?;
    route(&mut g, syn, GRAPH_OUTPUT)?;
    commit(&mut g)?;
    let (running, failed, blocks, last_peak) = (AtomicBool::new(true), AtomicBool::new(false), AtomicU32::new(0), AtomicU32::new(0));
    let GraphRig { mut audio, mut graph, mut transport, .. } = g;
    std::thread::scope(|scope| -> Res {
        scope.spawn(|| {
            let (mut l, mut r) = (vec![0f32; BLOCK], vec![0f32; BLOCK]);
            while running.load(SeqCst) {
                let t = transport.current();
                audio.begin_block();
                if !audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], BLOCK as u32, Some(&t), &[], None) {
                    failed.store(true, SeqCst);
                }
                last_peak.store(l.iter().fold(0f32, |p, v| p.max(v.abs())).to_bits(), SeqCst);
                transport.advance(BLOCK as u32);
                blocks.fetch_add(1, SeqCst);
            }
        });
        // Insert a delay after the synth, then remove it again, many times over.
        let edit = (|| -> Res {
            for _ in 0..40 {
                let fx = graph.add(&delay, "")?;
                graph.disconnect_nodes(syn, GRAPH_OUTPUT);
                graph.connect_audio(&audio_route(syn, fx)).map_err(|r| r.0.to_owned())?;
                graph.connect_audio(&audio_route(fx, GRAPH_OUTPUT)).map_err(|r| r.0.to_owned())?;
                graph.commit(true).map_err(|r| r.0.to_owned())?;
                std::thread::sleep(std::time::Duration::from_millis(2));
                graph.remove(fx);
                graph.connect_audio(&audio_route(syn, GRAPH_OUTPUT)).map_err(|r| r.0.to_owned())?;
                graph.commit(true).map_err(|r| r.0.to_owned())?;
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            while blocks.load(SeqCst) < 400 {
                std::thread::yield_now(); // let the sequence play on for a while
            }
            Ok(())
        })();
        running.store(false, SeqCst);
        edit
    })?;
    graph.collect();
    assert!(!failed.load(SeqCst), "a block failed while the graph was being edited");
    assert!(f32::from_bits(last_peak.load(SeqCst)) != 0.0, "the synth stopped playing after the edits");
    Ok(())
}
fn audio_route(from: u32, to: u32) -> Connection {
    audio(from, to)
}

// param_target.cpp: the sequencer's lane 0 ("Lock A") mapped to the gain (parameter 7) of the kick fixture's instrument, whose
// output while a note is held is exactly its gain. Each step's output equals that step's lock value from the step's first sample.
#[test]
fn a_lane_mapped_to_a_parameter_applies_each_lock_from_its_steps_first_sample() -> Res {
    let Some([sequencer, fixture]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("graph-basics-param-target")?;
    place("", 0);
    // The sequencer's Lock A values (plugins/step-sequencer/step_sequencer.cpp).
    let locks = [0.8, 0.2, 0.5, 0.35, 0.8, 0.2, 0.5, 0.35, 0.65, 0.15, 0.4, 0.25, 0.65, 0.15, 0.4, 0.25f64];
    let go = |block: usize, map: bool| -> Res<Vec<f32>> {
        let mut g = GraphRig::new(RATE, block as u32)?;
        let (seq, inst) = (g.graph.add(&sequencer, "")?, g.graph.add(&fixture, "")?);
        notes(&mut g, seq, inst)?;
        mono(&mut g, inst)?;
        if map {
            g.graph.map_param_target(seq, 0, inst, 7).map_err(|r| r.0.to_owned())?;
        }
        commit(&mut g)?;
        let mut out = Vec::new();
        for _ in 0..(RATE as usize).div_ceil(block) {
            let (ok, l, _) = g.block(block, &[]);
            assert!(ok, "process");
            out.extend(l);
        }
        Ok(out)
    };
    let (step, gate) = (6000usize, 3000usize); // a sixteenth at 120 BPM, and its gate
    for block in [256, 37] {
        let out = go(block, true)?;
        for k in 0..out.len() / step {
            let expected = locks[k % locks.len()] as f32;
            let start = k * step;
            assert!(
                out[start] == expected && out[start + gate - 1] == expected && out[start + gate] == 0.0,
                "block {block}, step {k}: first sample {}, last gated {}, after gate {}; expected {expected}",
                out[start],
                out[start + gate - 1],
                out[start + gate]
            );
            assert!(start == 0 || out[start - 1] == 0.0, "step {k} began early");
        }
    }
    let unmapped = go(256, false)?;
    assert!(unmapped[0] == 0.5 && unmapped[step] == 0.5, "without a mapping the gain stays at its default 0.5");
    Ok(())
}

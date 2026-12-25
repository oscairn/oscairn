// SPDX-License-Identifier: AGPL-3.0-or-later
//! How the engine's Graph ends notes, and the free-running beat, with the fixture plugins: core/engine/tests' note_end_legato,
//! note_end_watchdog and free_beat.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixture_env, fixtures, place, placements, GraphRig, Home, Res};
use oscairn_engine_core::graph::{Listener, Zone};
use oscairn_engine_core::Event;

const RATE: f64 = 48000.0;

// note_end_legato.cpp: a mono synth gliding one voice ends a new note's id while its key is still down (Surge's legato sends
// NOTE_END at once). The key's release must still reach the plugin, or it keeps a voice for a key it believes is held.
#[test]
fn a_note_ended_by_the_plugin_while_its_key_is_down_still_gets_its_release() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("graph-note-end-legato")?;
    place("", 0);
    fixture_env("KICK_FIXTURE_LEGATO", Some("1"));
    for low_first in [true, false] {
        let mut g = GraphRig::new(RATE, 128)?;
        g.plug(&fixture, "org.kick.test.tail", &[])?;
        let mut last = Vec::new();
        let mut play = |events: &[Event]| {
            let (ok, l, _) = g.block(128, events);
            assert!(ok);
            last = l;
        };
        play(&[Event::note(true, 60, 1.0, 0, 0, 0)]);
        play(&[Event::note(true, 67, 1.0, 0, 0, 0)]);
        let (first, second) = if low_first { (60, 67) } else { (67, 60) };
        play(&[Event::note(false, first, 0.0, 0, 0, 0)]);
        play(&[Event::note(false, second, 0.0, 0, 0, 0)]);
        (0..20).for_each(|_| play(&[])); // past the 1024-frame tail
        assert!(last[127] == 0.0, "released {} first, the legato voice still sounds: {}", if low_first { "the low key" } else { "the high key" }, last[127]);
    }
    fixture_env("KICK_FIXTURE_LEGATO", None);
    Ok(())
}

/// The keys of the chokes that reached a node.
#[derive(Default)]
struct Chokes(Vec<i16>);
impl Listener for Chokes {
    fn events(&mut self, _: u32, events: &[Event], emitted: bool) {
        if !emitted {
            self.0.extend(events.iter().filter(|e| e.kind() == 2).map(|e| e.address(16).3));
        }
    }
}

// note_end_watchdog.cpp: an instrument that never sends NOTE_END (the voice fixture with OSCAIRN_FIXTURE_NO_END, its release 1 s)
// through a connection with a note limit of one. A released note keeps its slot while its release sounds: a new note then steals it.
// Once the plugin has been silent for the graph's note-end quiet (2 s), the slot is free.
#[test]
fn a_note_no_plugin_ended_is_let_go_once_its_plugin_is_silent_and_not_while_it_sounds() -> Res {
    let Some([voices]) = fixtures(["OSCAIRN_TEST_VOICES"]) else { return Ok(()) };
    let _home = Home::new("graph-note-end-watchdog")?;
    place("", 0);
    fixture_env("OSCAIRN_FIXTURE_NO_END", Some("1"));
    let mut g = GraphRig::new(RATE, 128)?;
    let mut one = Zone::new([0, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0);
    one.max_notes = 1;
    g.plug(&voices, "", &[one])?;
    let mut chokes = Chokes::default();
    let play = |g: &mut GraphRig, chokes: &mut Chokes, seconds: f64, events: &[Event]| {
        for i in 0..(seconds * RATE / 128.0) as usize {
            assert!(g.block_listening(128, if i == 0 { events } else { &[] }, chokes).0);
        }
    };
    // Sounding: released at once, a new note half a second into its 1 s release steals it.
    play(&mut g, &mut chokes, 0.1, &[Event::note(true, 60, 1.0, 0, 0, 0)]);
    play(&mut g, &mut chokes, 0.5, &[Event::note(false, 60, 0.0, 0, 0, 0)]);
    play(&mut g, &mut chokes, 0.1, &[Event::note(true, 62, 1.0, 0, 0, 0)]);
    assert_eq!(chokes.0, [60], "a release still sounding keeps its slot: the next note steals it");
    // Silent: 62 released, its 1 s release over, then the quiet window of silence; a new note steals nothing.
    play(&mut g, &mut chokes, 0.1, &[Event::note(false, 62, 0.0, 0, 0, 0)]);
    play(&mut g, &mut chokes, 1.2 + 2.0 + 0.2, &[]);
    chokes.0.clear();
    play(&mut g, &mut chokes, 0.1, &[Event::note(true, 64, 1.0, 0, 0, 0)]);
    assert!(chokes.0.is_empty(), "a dead note's slot is freed once its plugin is silent: nothing stolen, got {:?}", chokes.0);
    fixture_env("OSCAIRN_FIXTURE_NO_END", None);
    Ok(())
}

// free_beat.cpp: with the transport stopped at 120 BPM, the follower fixture's beat runs at two beats a second from the graph's
// start; a follower added 100 ms later has the same position at the same sample, so both reach beat 1 on the same sample.
// The transport event's own position stays put. In the engine and in a worker, at 256- and 37-sample blocks.
#[test]
fn the_free_running_beat_runs_while_stopped_the_same_for_plugins_added_at_different_times() -> Res {
    let Some([follower]) = fixtures(["OSCAIRN_TEST_FOLLOWER"]) else { return Ok(()) };
    let _home = Home::new("graph-free-beat")?;
    for (name, worker, hosts) in placements().into_iter().filter(|p| p.2 == 0) {
        place(&worker, hosts);
        for block in [256usize, 37] {
            let at = format!("{name}, {block}-sample blocks: ");
            let (later, length) = (4800usize, 30000usize); // 100 ms; past beat 1 at sample 24000
            let mut g = GraphRig::new(RATE, block as u32)?;
            g.graph.set_offline(true)?;
            let first = g.graph.add(&follower, "")?;
            g.graph.commit(true).map_err(|r| r.0.to_owned())?;
            let mut second = None;
            g.transport.set_playing(false);
            let stopped = g.transport.current().song_pos_beats;
            let (mut a, mut b) = (Vec::new(), Vec::new());
            for pos in (0..length).step_by(block) {
                if second.is_none() && pos >= later {
                    second = Some(g.graph.add(&follower, "")?);
                    g.graph.commit(true).map_err(|r| r.0.to_owned())?;
                }
                assert!(g.transport.current().song_pos_beats == stopped, "{at}the stopped transport's position stays put");
                assert!(g.block(block, &[]).0, "{at}process");
                for (node, into) in [(Some(first), &mut a), (second, &mut b)] {
                    match node.and_then(|n| g.audio.audio_output(n, 2, block as u32)) {
                        Some(seen) => into.extend_from_slice(seen),
                        None => into.extend(std::iter::repeat_n(-1.0f32, block)),
                    }
                }
            }
            assert!((0..length).all(|i| (a[i] - (i as f64 * 2.0 / RATE) as f32).abs() < 1e-4), "{at}the beat runs at the tempo while the transport is stopped");
            let start = later.div_ceil(block) * block; // the second follower's first block
            assert!(b[start - 1] == -1.0 && (start..length).all(|i| a[i] == b[i]), "{at}the follower added 100 ms later has the same beat at every sample");
            let crossing = |v: &[f32]| v.iter().position(|x| *x >= 1.0).unwrap_or(v.len());
            assert!(crossing(&a) == crossing(&b) && (crossing(&a) as i64 - 24000).abs() <= 1, "{at}both reach beat 1 on the same sample: {} and {}", crossing(&a), crossing(&b));
        }
    }
    Ok(())
}

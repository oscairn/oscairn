// SPDX-License-Identifier: AGPL-3.0-or-later
//! Note routes through the engine's Graph alone, as core/engine/tests/note_routing.cpp drove them with real plugins: who owns which
//! note, the physical input, the note limit's fade and lanes, draining and retiring, a MIDI part's taps, and a full block of notes.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, GraphRig, Home, Res};
use oscairn_engine_core::context::{Engine, SoundContext};
use oscairn_engine_core::graph::{Connection, MidiTap, Zone, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::plugin::Plugin;
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::Event;
use std::sync::Arc;

const RATE: f64 = 48000.0;

fn audio_out(g: &mut GraphRig, from: u32) -> Res {
    g.graph.connect_audio(&Connection { from: (from, 0, 0), to: (GRAPH_OUTPUT, 0, 0), channels: 2, gain: 1.0, live: [0; 4] }).map_err(|r| r.0.to_owned())
}
fn notes(g: &mut GraphRig, from: u32, to: u32, zones: &[Zone]) -> Res {
    g.graph.connect_notes(from, to, zones).map_err(|r| r.0.to_owned())
}
fn commit(g: &mut GraphRig) -> Res {
    g.graph.commit(false).map_err(|r| r.0.to_owned())
}
fn run(g: &mut GraphRig, frames: usize, events: &[Event]) -> (Vec<f32>, Vec<f32>) {
    let (ok, l, r) = g.block(frames, events);
    assert!(ok, "the graph renders");
    (l, r)
}
fn voices(g: &GraphRig, node: u32) -> u32 {
    g.host(node).sound_contexts()[0].active_voices
}
fn mode(g: &GraphRig, node: u32, value: f64) {
    g.host(node).set_parameter(1, value);
}
fn zone(keys: [u8; 2], channels: u16) -> Zone {
    Zone::new(keys, [0.0, 1.0], channels, 0, 1.0, 0.0)
}
fn limited(mut z: Zone, max_notes: u16, part: u32) -> Zone {
    (z.max_notes, z.part) = (max_notes, part);
    z
}
fn with_id(mut e: Event, id: i32) -> Event {
    e.set_i32(16, id);
    e
}

// Two sources emit the same channel, key and wildcard ID into one synth: each route owns its own notes, whatever happens to the other.
#[test]
fn routes_own_matching_notes_independently_and_a_late_or_malformed_release_changes_nothing() -> Res {
    let Some([synth, source]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_LIFECYCLE"]) else { return Ok(()) };
    let _home = Home::new("graph-routes-ownership")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 512)?;
    let (a, b, s) = (g.graph.add(&source, "")?, g.graph.add(&source, "")?, g.graph.add(&synth, "")?);
    for from in [a, b, GRAPH_INPUT] {
        notes(&mut g, from, s, &[])?;
    }
    audio_out(&mut g, s)?;
    commit(&mut g)?;
    let tail = |g: &mut GraphRig| (0..120).for_each(|_| drop(run(g, 512, &[])));
    mode(&g, a, 1.0);
    mode(&g, b, 1.0);
    run(&mut g, 512, &[]);
    assert_eq!(voices(&g, s), 2, "two routes own matching notes independently");
    g.graph.disconnect_notes(a, s);
    commit(&mut g)?;
    run(&mut g, 512, &[]);
    assert_eq!(voices(&g, s), 1, "disconnect chokes only the departing route");
    mode(&g, b, -1.0);
    run(&mut g, 512, &[]);
    tail(&mut g);
    assert_eq!(voices(&g, s), 0, "remaining route still releases its note");
    notes(&mut g, a, s, &[])?;
    commit(&mut g)?;
    mode(&g, a, 1.0);
    run(&mut g, 512, &[]);
    assert_eq!(voices(&g, s), 1, "reconnect starts fresh ownership");
    g.graph.remove(a);
    commit(&mut g)?;
    run(&mut g, 512, &[]);
    assert_eq!(voices(&g, s), 0, "removing source releases notes in surviving destination");

    let (on, off, down) = (Event::midi(0x90, 60, 127, 0), Event::midi(0x80, 60, 0, 0), Event::midi(0xb0, 64, 127, 0));
    run(&mut g, 512, &[on]);
    run(&mut g, 512, &[Event::midi_at(0x80, 60, 0, 999, 0)]);
    run(&mut g, 512, &[off]);
    tail(&mut g);
    assert_eq!(voices(&g, s), 0, "late release cannot corrupt FIFO ownership");
    run(&mut g, 512, &[on]);
    run(&mut g, 512, &[with_id(Event::note(false, 60, 0.0, 0, 0, 0), -2)]);
    tail(&mut g);
    assert_eq!(voices(&g, s), 1, "malformed ID cannot become a wildcard release");
    run(&mut g, 512, &[off]);
    tail(&mut g);
    assert_eq!(voices(&g, s), 0, "valid release still owns its note after malformed input");
    run(&mut g, 512, &[on]);
    run(&mut g, 512, &[down]);
    run(&mut g, 512, &[off]);
    tail(&mut g);
    assert_eq!(voices(&g, s), 1, "pedal holds route-owned note");
    g.graph.disconnect_notes(GRAPH_INPUT, s);
    commit(&mut g)?;
    commit(&mut g)?;
    run(&mut g, 512, &[]);
    assert_eq!(voices(&g, s), 0, "skipped plans still release pedal-held route notes");
    notes(&mut g, GRAPH_INPUT, s, &[])?;
    commit(&mut g)?;
    // More than a ledger's lifetime capacity must be reusable after NOTE_END.
    for _ in 0..600 {
        run(&mut g, 512, &[on]);
    }
    run(&mut g, 512, &[Event::midi(0xb0, 120, 0, 0)]);
    assert_eq!(g.graph.event_drops(), 0, "ended notes reclaim bounded ownership slots");
    run(&mut g, 512, &[on]);
    assert_eq!(voices(&g, s), 1, "held note before physical input overflow");
    g.audio.panic_input();
    run(&mut g, 512, &[]);
    assert_eq!(voices(&g, s), 0, "overflow recovery resets held notes and sustain");
    run(&mut g, 512, &[on]);
    run(&mut g, 512, &[off]);
    tail(&mut g);
    assert_eq!(voices(&g, s), 0, "overflow does not leave sustain engaged");
    Ok(())
}

// A per-note parameter lane and its note come out in one block: the lane follows the note's remapped ID.
#[test]
fn a_per_note_lane_follows_the_remapped_id_after_a_same_sample_note_on() -> Res {
    let Some([source]) = fixtures(["OSCAIRN_TEST_LIFECYCLE"]) else { return Ok(()) };
    let _home = Home::new("graph-routes-lane")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 512)?;
    let (from, target) = (g.graph.add(&source, "")?, g.graph.add(&source, "")?);
    notes(&mut g, from, target, &[])?;
    audio_out(&mut g, target)?;
    g.graph.map_param_target(from, 0, target, 2).map_err(|r| r.0.to_owned())?;
    commit(&mut g)?;
    mode(&g, from, -2.0);
    let (l, _) = run(&mut g, 512, &[]);
    assert_eq!(l[0], 1.0);
    Ok(())
}

// A destination that takes only MIDI: notes reach it as MIDI, and leaving it silences its channel even under another route's sustain.
#[test]
fn a_midi_only_route_sounds_and_its_retirement_sends_all_sound_off_under_another_routes_sustain() -> Res {
    let Some([source, target]) = fixtures(["OSCAIRN_TEST_LIFECYCLE", "OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("graph-routes-midi-only")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 512)?;
    let (from, to) = (g.graph.add(&source, "")?, g.graph.add(&target, "org.kick.test.midi")?);
    notes(&mut g, from, to, &[])?;
    notes(&mut g, GRAPH_INPUT, to, &[])?;
    audio_out(&mut g, to)?;
    commit(&mut g)?;
    mode(&g, from, 1.0);
    assert_eq!(run(&mut g, 512, &[]).0[0], 0.5, "MIDI-only route sounds");
    run(&mut g, 512, &[Event::midi(0xb0, 64, 127, 0)]);
    g.graph.disconnect_notes(from, to);
    commit(&mut g)?;
    assert_eq!(run(&mut g, 512, &[]).0[0], 0.0, "MIDI-only retirement uses channel all-sound-off even under another route's sustain");
    Ok(())
}

// Through the graph, in 64-frame blocks: a note limit of one keeps the old note through its 5 ms fade (240 frames), then chokes it.
#[test]
fn a_stolen_note_sounds_through_its_fade_in_the_graph_then_is_choked() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-routes-steal")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 64)?;
    let s = g.plug(&synth, "", &[limited(zone([0, 127], 0xffff), 1, 0)])?;
    run(&mut g, 64, &[Event::note(true, 60, 1.0, 0, 0, 0)]);
    run(&mut g, 64, &[Event::note(true, 62, 1.0, 0, 0, 0)]);
    run(&mut g, 64, &[]);
    run(&mut g, 64, &[]);
    assert_eq!(voices(&g, s), 2, "the stolen note sounds through its fade");
    (0..4).for_each(|_| drop(run(&mut g, 64, &[]))); // the choke, then the synth's own 3 ms choke fade
    assert_eq!(voices(&g, s), 1, "and is choked after it");
    Ok(())
}

// A part's lanes share one count: two instruments split at middle C, a limit of two for the part; a third note in the upper lane chokes the lower lane's oldest.
#[test]
fn two_lanes_of_a_part_share_one_note_limit() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-routes-lanes")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 64)?;
    let (low, high) = (g.graph.add(&synth, "")?, g.graph.add(&synth, "")?);
    let (below, above) = (limited(zone([0, 59], 0xffff), 2, 7), limited(zone([60, 127], 0xffff), 2, 7));
    notes(&mut g, GRAPH_INPUT, low, &[below])?;
    notes(&mut g, GRAPH_INPUT, high, &[above])?;
    audio_out(&mut g, low)?;
    audio_out(&mut g, high)?;
    commit(&mut g)?;
    for key in [48, 50, 72] {
        run(&mut g, 64, &[Event::note(true, key, 1.0, 0, 0, 0)]);
    }
    (0..12).for_each(|_| drop(run(&mut g, 64, &[])));
    assert_eq!((voices(&g, low), voices(&g, high)), (1, 1), "two notes across the lanes, the oldest choked");
    Ok(())
}

// Draining and retiring, for seamless scene and Performance changes: a draining connection takes no new note while the notes it holds still
// release, sustain included; a retiring node is idle once nothing sounds through it and it has been silent long enough.
#[test]
fn a_draining_connection_takes_no_new_note_and_a_retiring_node_is_idle_once_silent() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-routes-draining")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 512)?;
    let s = g.plug(&synth, "", &[])?;
    let (on, off, down) = (Event::midi(0x90, 60, 127, 0), Event::midi(0x80, 60, 0, 0), Event::midi(0xb0, 64, 127, 0));
    let (other, up) = (Event::midi(0x90, 64, 127, 0), Event::midi(0xb0, 64, 0, 0));
    run(&mut g, 512, &[on]);
    assert_eq!(voices(&g, s), 1, "a note held before draining");
    g.graph.set_draining(GRAPH_INPUT, s, true);
    g.graph.set_retiring(s, true);
    commit(&mut g)?;
    run(&mut g, 512, &[]);
    run(&mut g, 512, &[other]);
    assert_eq!(voices(&g, s), 1, "a draining connection takes no new note");
    let max = u64::MAX;
    assert!(!g.graph.idle(s, 0, max, max), "a held note keeps a retiring node busy");
    run(&mut g, 512, &[down]);
    run(&mut g, 512, &[off]);
    run(&mut g, 512, &[]);
    assert!(!g.graph.idle(s, 0, max, max), "so does a note the pedal sustains");
    run(&mut g, 512, &[up]);
    assert!(!g.graph.idle(s, 512 * 4, max, max), "still busy while the release rings out");
    (0..120).for_each(|_| drop(run(&mut g, 512, &[])));
    assert_eq!(voices(&g, s), 0, "the held note still released through the draining connection");
    assert!(g.graph.idle(s, 512 * 4, max, max), "then idle once silent or asleep");
    g.graph.set_draining(GRAPH_INPUT, s, false);
    commit(&mut g)?;
    run(&mut g, 512, &[other]);
    assert_eq!(voices(&g, s), 1, "undrained, it takes notes again");
    // Removing a node takes its draining flags with it, as disconnecting does.
    let mut d = GraphRig::new(RATE, 512)?;
    let n = d.graph.add(&synth, "")?;
    notes(&mut d, GRAPH_INPUT, n, &[])?;
    d.graph.set_draining(GRAPH_INPUT, n, true);
    assert_eq!(d.graph.draining(), [(GRAPH_INPUT, n)]);
    d.graph.remove(n);
    assert!(d.graph.draining().is_empty(), "a removed node leaves no draining edge behind");
    Ok(())
}

// A retiring instrument that says it is asleep (CLAP_PROCESS_SLEEP) is idle as soon as its notes end, without the silence window.
#[test]
fn a_retiring_sleeping_instrument_is_idle_as_soon_as_its_notes_end() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let _home = Home::new("graph-routes-sleep")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 512)?;
    let s = g.plug(&fixture, "org.kick.test.sleep", &[])?;
    run(&mut g, 512, &[Event::note(true, 60, 1.0, 0, 0, 0)]);
    g.graph.set_draining(GRAPH_INPUT, s, true);
    g.graph.set_retiring(s, true);
    commit(&mut g)?;
    run(&mut g, 512, &[]);
    assert!(!g.graph.idle(s, u64::MAX, u64::MAX, u64::MAX), "busy while its note is held");
    run(&mut g, 512, &[Event::note(false, 60, 0.0, 0, 0, 0)]);
    run(&mut g, 512, &[]);
    run(&mut g, 512, &[]);
    assert!(g.graph.idle(s, u64::MAX, u64::MAX, u64::MAX), "asleep once released: idle without waiting for silence");
    Ok(())
}

// A part's MIDI out: moving the tap while a key is down releases it on the old port and channel; a renumbered device keeps it.
#[test]
fn a_moved_tap_releases_on_its_old_port_and_a_renumbered_device_or_a_zone_change_keeps_the_held_note() -> Res {
    let mut g = GraphRig::new(RATE, 512)?;
    let out = |g: &mut GraphRig, events: &[Event]| -> Vec<String> { g.block_midi(512, events).iter().map(|(byte, ports)| format!("{byte} {ports}")).collect() };
    let tap = |key, zones: Vec<Zone>, ports, channel, destination| MidiTap { key, from: GRAPH_INPUT, zones, ports, channel, destination };
    let (on, off) = (Event::midi(0x90, 60, 127, 0), Event::midi(0x80, 60, 0, 0));
    g.graph.set_midi_taps(&[tap(7, vec![], 2, 1, 0)]).map_err(|r| r.0.to_owned())?;
    commit(&mut g)?;
    assert_eq!(out(&mut g, &[on]), ["144 2"], "the tap sends a held note-on on its port and channel");
    g.graph.set_midi_taps(&[tap(7, vec![], 4, 2, 1)]).map_err(|r| r.0.to_owned())?; // the part chose another destination
    commit(&mut g)?;
    assert_eq!(out(&mut g, &[]), ["128 2"], "moving the tap releases the held note with the old port and channel");
    assert!(out(&mut g, &[off]).is_empty(), "and the release itself reaches only the new tap, which holds no note");
    // The same choice resolving to another port (a device plugged in again under a new number) keeps the held note.
    assert_eq!(out(&mut g, &[on]), ["145 4"], "a note on the new destination");
    g.graph.set_midi_taps(&[tap(7, vec![], 8, 2, 1)]).map_err(|r| r.0.to_owned())?;
    commit(&mut g)?;
    assert!(out(&mut g, &[]).is_empty(), "a renumbered device keeps its held note");
    assert_eq!(out(&mut g, &[off]), ["129 8"], "and its release goes to the device's new port");
    // The part's input moving to another channel while a key is down: the new zones would not pass the release, but it ends the note the tap holds.
    g.graph.set_midi_taps(&[tap(9, vec![zone([0, 127], 1)], 2, 0, 3)]).map_err(|r| r.0.to_owned())?;
    commit(&mut g)?;
    assert_eq!(out(&mut g, &[on]), ["144 2"], "a held note through channel 1's zone");
    g.graph.set_midi_taps(&[tap(9, vec![zone([0, 127], 2)], 2, 0, 3)]).map_err(|r| r.0.to_owned())?;
    commit(&mut g)?;
    assert!(out(&mut g, &[]).is_empty(), "a zone change keeps the tap's held note");
    assert_eq!(out(&mut g, &[off]), ["128 2"], "its release still reaches the synth");
    assert!(out(&mut g, &[off]).is_empty() && out(&mut g, &[on]).is_empty(), "a release of nothing held, and a new note on channel 1, stay out");
    Ok(())
}

// A block that fills every event slot: 512 notes must all reach the plugin, with the block's free-running beat riding along.
#[test]
fn a_block_of_512_notes_and_a_block_of_512_releases_reach_the_plugin_without_drops() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("graph-routes-full-block")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 512)?;
    g.plug(&synth, "", &[])?;
    let events = |on: bool| (0..512).map(|k| Event::note(on, k % 128, if on { 1.0 } else { 0.0 }, 0, 0, 0)).collect::<Vec<_>>();
    run(&mut g, 512, &events(true));
    assert_eq!(g.graph.event_drops(), 0, "a full block of 512 notes reaches the plugin without drops");
    run(&mut g, 512, &events(false));
    assert_eq!(g.graph.event_drops(), 0, "a full block of releases does too");
    Ok(())
}

/// What `node` hears of the three pedals, as (controller, channel, value), in the block after an edit.
struct PedalsHeard(u32, Vec<(u8, u8, u8)>);
impl oscairn_engine_core::graph::Listener for PedalsHeard {
    fn events(&mut self, node: u32, events: &[Event], emitted: bool) {
        if node == self.0 && !emitted {
            let midi = events.iter().filter(|e| e.space() == 0 && e.kind() == 10).map(|e| e.midi_bytes().1);
            self.1.extend(midi.filter(|b| b[0] & 0xf0 == 0xb0 && matches!(b[1], 64 | 66 | 67)).map(|b| (b[1], b[0] & 15, b[2])));
        }
    }
}
fn pedals_heard(g: &mut GraphRig, node: u32) -> Vec<(u8, u8, u8)> {
    let mut heard = PedalsHeard(node, Vec::new());
    assert!(g.block_listening(512, &[], &mut heard).0, "the graph renders");
    heard.1.sort_unstable();
    heard.1
}
fn all_pedals_down() -> [Event; 3] {
    [(64, 127), (66, 100), (67, 90)].map(|(controller, value)| Event::midi(0xb0, controller, value, 0))
}

// #881: a plugin that stays while a connection to it goes, as in a Performance switch, has the sustain, sostenuto and soft pedals where the
// connections that stay hold them: here one that takes the sostenuto alone.
#[test]
fn a_plugin_kept_has_every_pedal_where_the_connections_that_stay_hold_it() -> Res {
    let Some([synth, transpose]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_TRANSPOSE"]) else { return Ok(()) };
    let _home = Home::new("graph-routes-pedals")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 512)?;
    let (between, s) = (g.graph.add(&transpose, "")?, g.graph.add(&synth, "")?);
    notes(&mut g, GRAPH_INPUT, between, &[zone([0, 127], 0xffff).hearing(!0, 0b01_00_01, 0)])?; // no sustain, no soft
    notes(&mut g, between, s, &[])?;
    notes(&mut g, GRAPH_INPUT, s, &[])?;
    audio_out(&mut g, s)?;
    commit(&mut g)?;
    run(&mut g, 512, &all_pedals_down());
    g.graph.disconnect_notes(GRAPH_INPUT, s);
    commit(&mut g)?;
    assert_eq!(pedals_heard(&mut g, s), [(64, 0, 0), (66, 0, 100), (67, 0, 0)]);
    g.graph.disconnect_notes(between, s);
    commit(&mut g)?;
    assert_eq!(pedals_heard(&mut g, s), [(66, 0, 0)], "the last one lets go of what it held");
    Ok(())
}

// Two sounds on one engine, each on its channel: a pedal one of them holds is not what the other's channel is set to.
#[test]
fn a_pedal_let_go_on_a_shared_engine_is_its_own_channels() -> Res {
    let Some([synth, transpose]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_TRANSPOSE"]) else { return Ok(()) };
    let _home = Home::new("graph-routes-pedals-shared")?;
    place("", 0);
    let mut g = GraphRig::new(RATE, 512)?;
    let plugin = Arc::new(Host::wrap(Plugin::load(&synth, "", RATE, 512, false, 0, None).map_err(|f| f.message)?, RATE, 512));
    let engine = Engine::new(plugin.clone(), SoundContext::bus_parameter(&plugin).ok_or("the Basic Synth cannot share")?);
    plugin.set_active_outputs(0b111);
    let mut node = |channel, bus| -> Res<u32> {
        let sound = plugin.prepare_sound("Sound", &[], "", "", "", "", "").map_err(|f| f.message)?;
        g.graph.add_host(Arc::new(Host::Context(SoundContext::new(engine.clone(), channel, bus, Some(sound), false)?)))
    };
    let (a, b) = (node(0, 1)?, node(1, 2)?);
    let between = g.graph.add(&transpose, "")?;
    notes(&mut g, GRAPH_INPUT, a, &[])?;
    notes(&mut g, GRAPH_INPUT, between, &[])?;
    notes(&mut g, between, b, &[])?;
    audio_out(&mut g, a)?;
    audio_out(&mut g, b)?;
    commit(&mut g)?;
    run(&mut g, 512, &all_pedals_down());
    g.graph.disconnect_notes(GRAPH_INPUT, a);
    commit(&mut g)?;
    let heard = pedals_heard(&mut g, a);
    assert_eq!(heard, [(64, 0, 0), (66, 0, 0), (67, 0, 0)], "b's pedals, on channel 1, stay down");
    Ok(())
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Zones on note connections, as core/engine/tests/note_zones.cpp drove them: the notes a zone passes reach a transpose plugin set to
//! 0 semitones, whose output shows exactly what arrived.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, GraphRig, Home, Res};
use oscairn_engine_core::graph::{Zone, GRAPH_INPUT};
use oscairn_engine_core::Event;

const UNTAGGED: u8 = 0xff; // an event no device sent
const NOTE_ON: u16 = 0;
const NOTE_OFF: u16 = 1;

fn zone(keys: [u8; 2], velocities: [f64; 2], channels: u16, transpose: i8, curve: f64, fixed: f64) -> Zone {
    Zone::new(keys, velocities, channels, transpose, curve, fixed)
}
fn plain() -> Zone {
    zone([0, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.0)
}
/// (is a note-on, key, channel, velocity) of each note that reached the node.
type Arrived = Vec<(bool, i16, i16, f64)>;
struct Probe {
    g: GraphRig,
    node: u32,
}
impl Probe {
    fn new(plugin: &str, zones: &[Zone]) -> Res<Probe> {
        let mut g = GraphRig::new(48000.0, 128)?;
        let node = g.graph.add(plugin, "")?;
        g.graph.connect_notes(GRAPH_INPUT, node, zones).map_err(|r| r.0.to_owned())?;
        g.graph.commit(false).map_err(|r| r.0.to_owned())?;
        Ok(Probe { g, node })
    }
    fn commit(&mut self) -> Res {
        self.g.graph.commit(false).map_err(|r| r.0.to_owned())
    }
    fn play(&mut self, events: &[Event], sources: &[u8]) -> Arrived {
        assert!(self.g.block_tagged(128, events, sources), "render");
        let host = self.g.host(self.node);
        host.output_events()
            .iter()
            .filter(|e| e.space() == 0 && matches!(e.kind(), NOTE_ON | NOTE_OFF))
            .map(|e| {
                let (_, _, channel, key) = e.address(16);
                (e.kind() == NOTE_ON, key, channel, e.f64_at(32))
            })
            .collect()
    }
}
fn keys(a: &Arrived, on: bool) -> Vec<i16> {
    a.iter().filter(|x| x.0 == on).map(|x| x.1).collect()
}

#[test]
fn note_zones_split_layer_shape_velocity_filter_channels_and_devices_and_keep_releases() -> Res {
    let Some([transpose]) = fixtures(["OSCAIRN_TEST_TRANSPOSE"]) else { return Ok(()) };
    let _home = Home::new("graph-zones")?;
    place("", 0);
    let on = |key, v, time| Event::note(true, key, v, time, 0, 0);
    let off = |key, time| Event::note(false, key, 0.0, time, 0, 0);
    {
        // A split: only the low keys pass, and the high key's release is dropped with it.
        let mut p = Probe::new(&transpose, &[zone([0, 59], [0.0, 1.0], 0xffff, 0, 1.0, 0.0)])?;
        let a = p.play(&[on(48, 0.8, 0), on(72, 0.8, 1)], &[]);
        assert_eq!(keys(&a, true), [48], "the low zone passes 48 and drops 72");
        let a = p.play(&[off(48, 0), off(72, 1)], &[]);
        assert_eq!(keys(&a, false), [48], "only the passed note is released");
    }
    {
        // Two zones layer one instrument an octave apart; one release ends both.
        let mut p = Probe::new(&transpose, &[plain(), zone([0, 127], [0.0, 1.0], 0xffff, 12, 1.0, 0.0)])?;
        let a = p.play(&[on(60, 0.5, 0)], &[]);
        assert_eq!(keys(&a, true), [60, 72], "a key plays in each zone");
        let a = p.play(&[off(60, 0)], &[]);
        assert_eq!(keys(&a, false), [60, 72], "its release ends both");
        // MIDI notes too, with the oldest-first release per zone.
        let a = p.play(&[Event::midi(0x90, 64, 100, 0), Event::midi_at(0x90, 64, 100, 1, 0)], &[]);
        assert_eq!(keys(&a, true), [64, 76, 64, 76], "MIDI note-ons layer");
        let a = p.play(&[Event::midi(0x80, 64, 0, 0)], &[]);
        assert_eq!(keys(&a, false), [64, 76], "one MIDI release ends the oldest note in each zone");
        let a = p.play(&[Event::midi(0x80, 64, 0, 0)], &[]);
        assert_eq!(keys(&a, false), [64, 76], "the second ends the other");
    }
    {
        // Velocity range, curve and fixed velocity.
        let mut p = Probe::new(&transpose, &[zone([0, 127], [0.5, 1.0], 0xffff, 0, 2.0, 0.0), zone([100, 127], [0.0, 1.0], 0xffff, 0, 1.0, 0.7)])?;
        let a = p.play(&[on(60, 0.4, 0), on(62, 0.8, 1), on(100, 0.1, 2)], &[]);
        assert!(a.len() == 2 && a[0].1 == 62 && (a[0].3 - 0.64).abs() < 1e-9, "below the range dropped; .8 curved to .64: {a:?}");
        assert!(a.len() == 2 && a[1].1 == 100 && (a[1].3 - 0.7).abs() < 1e-9, "a fixed velocity zone: {a:?}");
    }
    {
        // MIDI channel filter.
        let mut p = Probe::new(&transpose, &[zone([0, 127], [0.0, 1.0], 1 << 1, 0, 1.0, 0.0)])?;
        let a = p.play(&[Event::note(true, 60, 0.8, 0, 0, 0), Event::note(true, 61, 0.8, 1, 1, 0), Event::midi(0x90, 62, 100, 0), Event::midi_at(0x91, 63, 100, 2, 0)], &[]);
        assert_eq!(keys(&a, true), [61, 63], "only channel 2 passes, CLAP and MIDI notes");
    }
    {
        // Sources: a zone hears only its devices; untagged events pass.
        let devices = plain().hearing(1 << 0 | 1 << 1 | 1 << 3, 0, 0);
        let mut p = Probe::new(&transpose, &[devices])?;
        let a = p.play(&[on(60, 0.8, 0), on(61, 0.8, 1), on(62, 0.8, 2), Event::midi_at(0x90, 63, 100, 3, 0), on(64, 0.8, 4)], &[1, 2, UNTAGGED, 2, 0]);
        assert_eq!(keys(&a, true), [60, 62, 64], "sources 1 and 0 and untagged pass; source 2 does not, CLAP or MIDI");
        // The same key from two devices: each device's release ends only its own note.
        let a = p.play(&[off(60, 0), on(60, 0.8, 1)], &[1, 3]);
        assert!(keys(&a, false) == [60] && keys(&a, true) == [60], "release from 1, then 60 from 3");
        let a = p.play(&[off(60, 0)], &[1]);
        assert!(keys(&a, false).is_empty(), "source 1 has no 60 left; 3's stays held");
        let a = p.play(&[off(60, 0)], &[3]);
        assert_eq!(keys(&a, false), [60], "source 3 releases its own");
    }
    {
        // Editing the zone while a note is held still releases the key it played.
        let mut p = Probe::new(&transpose, &[zone([0, 127], [0.0, 1.0], 0xffff, 12, 1.0, 0.0)])?;
        let a = p.play(&[on(60, 0.8, 0)], &[]);
        assert_eq!(keys(&a, true), [72], "transposed up an octave");
        p.g.graph.connect_notes(GRAPH_INPUT, p.node, &[]).map_err(|r| r.0.to_owned())?;
        p.commit()?;
        let a = p.play(&[off(60, 0), on(60, 0.8, 1)], &[]);
        assert!(keys(&a, false) == [72] && keys(&a, true) == [60], "the held note's release finds 72; new notes play unchanged");
        assert!(p.g.graph.note_zones(GRAPH_INPUT, p.node).is_empty(), "no zones described once removed");
    }
    {
        // Moving the zone off a held MIDI key's channel: its release still ends the note it played.
        let mut p = Probe::new(&transpose, &[zone([0, 127], [0.0, 1.0], 1 << 0, 0, 1.0, 0.0)])?;
        let a = p.play(&[Event::midi(0x90, 60, 100, 0), Event::midi_at(0x90, 62, 100, 1, 0)], &[1, 2]);
        assert_eq!(keys(&a, true), [60, 62], "two keys on channel 1, from two devices");
        p.g.graph.connect_notes(GRAPH_INPUT, p.node, &[zone([0, 127], [0.0, 1.0], 1 << 1, 0, 1.0, 0.0)]).map_err(|r| r.0.to_owned())?;
        p.commit()?;
        let a = p.play(&[Event::midi(0x80, 62, 0, 0), Event::midi_at(0x80, 60, 0, 1, 0)], &[1, 2]);
        assert!(keys(&a, false).is_empty(), "a device's release does not end another device's key");
        let a = p.play(&[Event::midi(0x80, 60, 0, 0), Event::midi_at(0xb0, 123, 0, 1, 0), Event::midi_at(0x90, 64, 100, 2, 0)], &[1, 2, 1]);
        assert!(keys(&a, false) == [60, 62] && keys(&a, true).is_empty(), "past the new zone: each release ends its own key; new notes stay out: {a:?}");
    }
    {
        // A wire between two nodes filters and changes notes as a part's input does.
        let mut p = Probe::new(&transpose, &[])?;
        let second = p.g.graph.add(&transpose, "")?;
        p.g.graph.connect_notes(p.node, second, &[zone([0, 59], [0.0, 1.0], 0xffff, 12, 1.0, 0.0)]).map_err(|r| r.0.to_owned())?;
        p.commit()?;
        p.node = second; // read what reached the second node
        let a = p.play(&[on(48, 0.8, 0), on(72, 0.8, 1)], &[]);
        assert_eq!(keys(&a, true), [60], "node to node: 48 passes as 60, 72 is dropped");
        let a = p.play(&[off(48, 0), off(72, 1)], &[]);
        assert_eq!(keys(&a, false), [60], "node to node: only the passed note is released");
    }
    {
        // Invalid zones are refused.
        let mut g = GraphRig::new(48000.0, 128)?;
        let n = g.graph.add(&transpose, "")?;
        assert!(g.graph.connect_notes(GRAPH_INPUT, n, &[zone([80, 40], [0.0, 1.0], 0xffff, 0, 1.0, 0.0)]).is_err(), "an inverted key range is refused");
        assert!(g.graph.connect_notes(GRAPH_INPUT, n, &[plain(); 9]).is_err(), "more than eight zones are refused");
    }
    Ok(())
}

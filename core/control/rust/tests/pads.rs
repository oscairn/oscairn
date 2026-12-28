// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! pads.cpp on the Rust Session: a pad played through zones and channels, a bank change leaving a held pad's release, pad
//! pressure none, poly and channel, input.aftertouch (poly passes a key's pressure per note, channel folds it, a part that
//! does not receive aftertouch gets neither, a pad's 0xA0 folds only in channel mode, the Performance file names the mode only
//! when it is channel), and a pad map that is not the default round-tripping a Performance. Pad fills and note names are
//! not in the Rust Session (the pad editor is not built). Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, NoteZone, Pad, PadMap, PartInput, WireKind, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::Event;

const FRAMES128: usize = 128;
const GAIN: u32 = 7;
const NONE: u8 = 0;
const POLY: u8 = 1;
const CHANNEL: u8 = 2;
const AFTERTOUCH_NONE: u16 = 1 << 12; // the aftertouch class's two bits, "none": RECEIVE_NAMES' index 1 at FUNCTION_NAMES' 6

/// A block with a service tick before it and `events` in it, under the allocation guard; the left channel.
fn run(s: &mut Rig, events: &[Event]) -> Res<Vec<f32>> {
    s.service()?;
    let (mut l, mut r) = (vec![0f32; FRAMES128], vec![0f32; FRAMES128]);
    assert!(forbid_allocation(|| s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES128 as u32, events, &[], &[])), "render");
    Ok(l)
}
fn near(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() < 1e-6
}

// Zones tell which synth a pad's note and channel reached: low keys play `low`, channel 3 plays `third`.
#[test]
fn a_pad_plays_through_zones_and_channels() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("pads-play")?;
    place("", 0);
    let mut s = session(FRAMES128)?;
    let (low, high, third) = (s.add("low", &fixture, "org.kick.test.synth")?, s.add("high", &fixture, "org.kick.test.synth")?, s.add("third", &fixture, "org.kick.test.synth")?);
    s.set_parameter(low, GAIN, 0.125)?;
    s.set_parameter(high, GAIN, 0.25)?;
    s.set_parameter(third, GAIN, 0.5)?;
    let zones = [
        (low, NoteZone { high_key: 59, channels: 1, ..NoteZone::default() }),
        (high, NoteZone { low_key: 60, channels: 1, ..NoteZone::default() }),
        (third, NoteZone { channels: 1 << 2, ..NoteZone::default() }),
    ];
    for (node, _) in &zones {
        s.connect_notes(GRAPH_INPUT, *node)?;
    }
    for (node, zone) in zones {
        let wire = s.wires().iter().find(|w| w.kind == WireKind::Notes && w.to == node).map(|w| w.id).ok_or("no note wire")?;
        s.set_zones(wire, vec![zone])?;
        s.connect_audio(node, GRAPH_OUTPUT)?;
    }
    s.commit()?;
    let mut map = PadMap::default();
    map.banks[0][0].note = 40; // follows the player's channel
    map.banks[0][1] = Pad { note: 72, channel: 2, ..map.banks[0][1] }; // always channel 3
    map.banks[1][0].note = 80;
    s.set_pad_map(map)?;
    run(&mut s, &[])?;
    s.pad(0, true, 0.8, 0)?;
    assert!(near(run(&mut s, &[])?[0], 0.125), "pad 1 plays 40 on the player's channel");
    s.pad(1, true, 0.8, 0)?;
    assert!(near(run(&mut s, &[])?[0], 0.625), "pad 2 plays 72 on channel 3 only");
    map.bank = 1;
    s.set_pad_map(map)?;
    s.pad(0, false, 0.0, 0)?;
    assert!(near(run(&mut s, &[])?[0], 0.5), "after a bank change, pad 1's release still ends 40");
    s.pad(0, true, 0.8, 0)?;
    assert!(near(run(&mut s, &[])?[0], 0.75), "bank B's pad 1 plays 80");
    s.pad(0, false, 0.0, 0)?;
    s.pad(1, false, 0.0, 0)?;
    assert!(near(run(&mut s, &[])?[0], 0.0), "everything released");
    assert!(*s.pad_map() == map, "the map reads back");
    assert!(s.pad(16, true, 1.0, 0).is_err(), "pad 17 is refused");
    Ok(())
}

// Poly and channel pressure brighten Basic Synth; "none" leaves it as without pressure.
#[test]
fn pad_pressure_reaches_the_synth_unless_none() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("pads-pressure")?;
    place("", 0);
    let render = |mode: u8, press: bool| -> Res<Vec<f32>> {
        let mut s = session(FRAMES128)?;
        let n = s.add("synth", &synth, "")?;
        s.connect_notes(GRAPH_INPUT, n)?;
        s.connect_audio(n, GRAPH_OUTPUT)?;
        s.commit()?;
        let mut map = PadMap::default();
        map.banks[0][0] = Pad { note: 60, pressure: mode, ..map.banks[0][0] };
        s.set_pad_map(map)?;
        let mut all = Vec::new();
        s.pad(0, true, 0.8, 0)?;
        for i in 0..100 {
            if press && i == 10 {
                s.pad_pressure(0, 1.0)?;
            }
            all.extend(run(&mut s, &[])?);
        }
        Ok(all)
    };
    let plain = render(POLY, false)?;
    assert!(render(NONE, true)? == plain, "a pad set to no pressure sends none");
    assert!(render(POLY, true)? != plain, "poly pressure reaches the synth");
    assert!(render(CHANNEL, true)? != plain, "channel pressure reaches the synth");
    Ok(())
}

// input.aftertouch: poly (the default) passes a key's pressure per note, so only the held key's brightens the held note; channel
// makes a key's pressure its channel's, so pressure on a key not held still does. A part whose receive setting leaves out aftertouch
// gets neither. The pressure comes as a keyboard's does (a pressure expression), or as a pad's (MIDI 0xA0).
fn play(s: &mut Rig, key: i16, pad: bool) -> Res<Vec<f32>> {
    if pad {
        let mut map = PadMap::default();
        map.banks[0][0] = Pad { note: key as u8, pressure: POLY, ..map.banks[0][0] };
        s.set_pad_map(map)?;
    }
    let mut all = Vec::new();
    s.note(true, 57, 0.8, 0)?;
    if pad {
        s.pad(0, true, 0.01, 0)?; // nearly silent: what changes is the held note
    }
    let event = Event::pressure(0, 0, 0, key, 127);
    for i in 0..100 {
        if key >= 0 && i == 10 && pad {
            s.pad_pressure(0, 1.0)?;
        }
        let block = if key >= 0 && i == 10 && !pad { run(s, &[event])? } else { run(s, &[])? };
        if i > 20 {
            all.extend(block);
        }
    }
    Ok(all)
}
#[test]
fn aftertouch_is_per_note_or_channel_and_a_part_may_not_receive_it() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("pads-aftertouch")?;
    place("", 0);
    let part_session = |s: &mut Rig| -> Res<u32> {
        let n = s.add("synth", &synth, "org.oscairn.basic-synth")?;
        let p = s.add_part("A", PartInput::default(), None)?;
        s.insert_into_part(p, 0, n, ChainPlace::default())?;
        s.commit()?;
        Ok(p)
    };
    let render = |poly: bool, key: i16, receive: bool, pad: bool| -> Res<Vec<f32>> {
        let mut s = session(FRAMES128)?;
        let p = part_session(&mut s)?;
        if !receive {
            let input = PartInput { functions: AFTERTOUCH_NONE, ..s.parts()[0].input.clone() };
            s.set_part_input(p, input)?;
            s.commit()?;
        }
        s.set_poly_aftertouch(poly);
        assert_eq!(s.poly_aftertouch(), poly, "the mode reads back");
        play(&mut s, key, pad)
    };
    // A Performance as a file: saved with the mode left alone (nothing written) or set to channel, then opened in a new session.
    let opened = |channel: bool, key: i16| -> Res<Vec<f32>> {
        let folder = home.path(&format!("aftertouch-{}{key}", if channel { "channel" } else { "default" }));
        {
            let mut s = session(FRAMES128)?;
            part_session(&mut s)?;
            if channel {
                s.set_poly_aftertouch(false);
                s.commit()?;
            }
            s.save_performance(&folder)?;
        }
        let document = std::fs::read_to_string(std::path::Path::new(&folder).join("performance.json")).map_err(|e| e.to_string())?;
        assert!(
            document.contains(r#""input":{"aftertouch":"channel"}"#) == channel && document.contains(r#""input":{"aftertouch""#) == channel,
            "the file names the mode only when it is channel"
        );
        let mut t = session(FRAMES128)?;
        t.load_performance(&folder, false)?;
        assert_eq!(t.poly_aftertouch(), !channel, "a Performance without the field opens as poly, one that says channel as channel");
        play(&mut t, key, false)
    };
    let file = opened(false, -1)?;
    assert!(opened(false, 64)? == file && opened(false, 57)? != file, "a Performance without input.aftertouch passes key pressure per note");
    assert!(opened(true, 64)? != opened(true, -1)?, "a Performance whose input.aftertouch is channel folds: a key not held pressed brightens the held note");
    let plain = render(false, -1, true, false)?;
    assert!(render(false, 64, true, false)? != plain, "channel: a key not held pressed brightens the held note");
    assert!(render(true, 64, true, false)? == plain, "poly: a key not held pressed changes nothing");
    assert!(render(true, 57, true, false)? != plain, "poly: the held key pressed brightens it");
    assert!(render(true, 57, false, false)? == plain && render(false, 64, false, false)? == plain, "a part not receiving aftertouch gets neither");
    assert!(
        render(false, 64, true, true)? != render(true, 64, true, true)?,
        "a pad's key pressure (MIDI 0xA0) is its channel's too, so it brightens the held note only in channel mode"
    );
    Ok(())
}

#[test]
fn a_pad_map_round_trips_a_performance() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("pads-saving")?;
    place("", 0);
    let mut s = session(FRAMES128)?;
    s.add("synth", &fixture, "org.kick.test.synth")?;
    s.commit()?;
    let mut map = PadMap::default();
    for (i, pad) in map.banks[2].iter_mut().enumerate() {
        pad.note = 36 + i as u8 * 2;
    }
    map.bank = 2;
    map.banks[2][5] = Pad { note: 46, channel: 9, velocity: 0.5, pressure: CHANNEL };
    s.set_pad_map(map)?;
    let folder = home.path("saved");
    s.save_performance(&folder)?;
    let mut t = session(FRAMES128)?;
    t.load_performance(&folder, false)?;
    assert!(*t.pad_map() == map, "the pad map round-trips through a Performance");
    Ok(())
}

// Issue 959: an undo that puts back another pad map does not forget a held pad, so its release still ends its note.
#[test]
fn a_pad_held_through_an_undo_of_the_pad_map_ends_its_note() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let _home = Home::new("pads-undo")?;
    place("", 0);
    let mut s = session(FRAMES128)?;
    let n = s.add("synth", &synth, "")?;
    s.connect_notes(GRAPH_INPUT, n)?;
    s.connect_audio(n, GRAPH_OUTPUT)?;
    s.commit()?;
    s.record_edits();
    let mut map = PadMap::default();
    map.banks[0][0].note = 60;
    s.set_pad_map(map)?;
    s.record_edits();
    s.pad(0, true, 0.8, 0)?;
    assert!(run(&mut s, &[])?.iter().chain(&run(&mut s, &[])?).any(|v| v.abs() > 1e-3), "the pad sounds");
    assert!(s.undo()?, "the pad map's change undone");
    assert!(*s.pad_map() != map, "the undo put the last pad map back");
    s.pad(0, false, 0.0, 0)?;
    let mut last = Vec::new();
    for _ in 0..48000 / FRAMES128 {
        last = run(&mut s, &[])?;
    }
    assert!(last.iter().all(|v| v.abs() < 1e-5), "the pad's release ended its note");
    Ok(())
}

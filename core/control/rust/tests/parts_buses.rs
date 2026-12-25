// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! parts.cpp's checks of buses, empty buses, zones and scenes' zones on the Rust Session: parts built into a split and a shared
//! reverb render exactly as the same graph wired by hand, a part muted behind merged ways comes back unmuted, muted empty buses
//! pass nothing (with a scene recalled), the level, pan, mute, Mix and meters of buses that have no box, zones on a wire inside a
//! chain, and a scene storing and recalling each part's zones. Its own test binary: the environment and the data folder are the
//! process's.
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, InputKind, NoteZone, PartInput, Session, Wire, WireKind, GRAPH_INPUT, GRAPH_OUTPUT};

const GAIN: u32 = 7;
const SYNTH: &str = "org.kick.test.synth";
// Scene scopes (scenes.rs): Mix, and every kind.
const MIX: u32 = 4;
const EVERYTHING: u32 = 63;

fn near(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() < 1e-6
}
fn near6(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}
fn bus() -> PartInput {
    PartInput { kind: InputKind::Bus, ..PartInput::default() }
}
fn notes(zone: NoteZone) -> PartInput {
    PartInput { zones: vec![zone], ..PartInput::default() }
}
/// A block; its first and last samples of the left channel.
fn run(s: &mut Rig) -> Res<(f32, f32)> {
    let (l, _) = block(s, FRAMES)?;
    Ok((l[0], l[FRAMES - 1]))
}
fn runs(s: &mut Rig, count: usize) -> Res<(f32, f32)> {
    let mut last = (0.0, 0.0);
    for _ in 0..count {
        last = run(s)?;
    }
    Ok(last)
}
fn settle(s: &mut Rig) -> Res {
    blocks(s, FRAMES, 800)?;
    s.service() // takes the last block's peaks once: the meters are read after it, not after a tick of their own
}
fn meter(s: &Rig, part: u32) -> Res<f64> {
    Ok(s.part_meters().iter().find(|m| m.part == part).map_or(-1.0, |m| m.peak))
}
fn zones_of(s: &Session, from: u32, to: u32) -> Res<Vec<NoteZone>> {
    s.wires().iter().find(|w| w.from == from && w.to == to && w.kind == WireKind::Notes).map(|w| w.zones.clone()).ok_or_else(|| "missing wire".into())
}
fn to_main(s: &Session, from: u32) -> usize {
    s.wires().iter().filter(|w| w.from == from && w.to == GRAPH_OUTPUT).count()
}

// RFC 0011 step 2's gate: a two-layer split and a shared reverb (a delay here) built with part edits only render exactly as the
// same graph wired by hand.
#[test]
fn a_split_and_a_shared_reverb_built_from_parts_render_as_wired_by_hand() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("parts-buses")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    place("", 0);
    let mut s = session(FRAMES)?;
    let (low, high, reverb) = (s.add("low", &fixture, SYNTH)?, s.add("high", &fixture, SYNTH)?, s.add("reverb", &delay, "")?);
    s.set_parameter(low, GAIN, 0.25)?;
    s.set_parameter(high, GAIN, 0.5)?;
    let below = NoteZone { high_key: 59, ..NoteZone::default() };
    let above = NoteZone { low_key: 60, ..NoteZone::default() };
    let room = s.add_part("Room", bus(), None)?;
    s.insert_into_part(room, 0, reverb, ChainPlace::default())?;
    let (bass, lead) = (s.add_part("Bass", notes(below), None)?, s.add_part("Lead", notes(above), None)?);
    s.insert_into_part(bass, 0, low, ChainPlace::default())?;
    s.insert_into_part(lead, 0, high, ChainPlace::default())?;
    s.set_send(bass, room, Some(0.5))?;
    s.set_send(lead, room, Some(0.3))?;
    s.commit()?;

    // The same graph, wired by hand with user wires.
    let mut g = session(FRAMES)?;
    let (gl, gh, gr) = (g.add("low", &fixture, SYNTH)?, g.add("high", &fixture, SYNTH)?, g.add("reverb", &delay, "")?);
    g.set_parameter(gl, GAIN, 0.25)?;
    g.set_parameter(gh, GAIN, 0.5)?;
    for (node, zone, send) in [(gl, below, 0.5), (gh, above, 0.3)] {
        g.connect_ports(Wire { kind: WireKind::Notes, from: GRAPH_INPUT, to: node, zones: vec![zone], ..Wire::default() })?;
        g.connect_audio(node, GRAPH_OUTPUT)?;
        g.connect_audio(node, gr)?;
        let id = g.wires().iter().find(|w| w.from == node && w.to == gr).map(|w| w.id).ok_or("no send wire")?;
        g.set_mix(id, send, 0.0, false, false)?;
    }
    g.connect_audio(gr, GRAPH_OUTPUT)?;
    g.commit()?;

    let (mut same, mut wet) = (true, 0.0f64);
    for at in 0..400 {
        for key in [40, 72] {
            if at == 1 {
                s.note(true, key, 1.0, 0)?;
                g.note(true, key, 1.0, 0)?;
            }
            if at == 30 {
                s.note(false, key, 1.0, 0)?;
                g.note(false, key, 1.0, 0)?;
            }
        }
        let (x, y) = (block(&mut s, FRAMES)?, block(&mut g, FRAMES)?);
        same = same && x == y;
        if at > 40 {
            wet += x.0.iter().map(|v| f64::from(v.abs())).sum::<f64>();
        }
    }
    assert!(same, "the split and shared reverb built from parts render exactly as wired by hand");
    assert!(wet > 0.0, "the reverb's tail sounds after the notes end");

    // Through the bus: the lead's dry sound goes only through the reverb.
    s.set_part_output(lead, room, None)?;
    s.commit()?;
    assert_eq!(to_main(&s, high), 0, "playing through the bus leaves no wire to Main");
    // Loops are refused, and removing a bus returns its parts to Main.
    let other = s.add_part("Other", bus(), None)?;
    s.set_part_output(other, room, None)?;
    assert_eq!(s.set_send(room, other, Some(1.0)), Err("that would loop the bus into itself".into()), "a bus may not loop into itself");
    s.remove_part(room)?;
    s.commit()?;
    assert!(s.parts().iter().all(|p| p.sends.is_empty() && p.bus == 0), "removing the bus ends its sends and outputs");
    assert_eq!(to_main(&s, high), 1, "the lead plays to Main again");
    Ok(())
}

// A part whose wire is baked into the plan (merged ways through different faders: C into an empty bus that plays to Main and sends
// to another empty bus on Main) comes back when unmuted.
#[test]
fn a_part_muted_behind_merged_ways_comes_back_unmuted() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-unmute-baked")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    place("", 0);
    let mut s = session(FRAMES)?;
    let synth = s.add("synth", &fixture, SYNTH)?;
    s.set_parameter(synth, GAIN, 0.25)?;
    let c = s.add_part("C", PartInput::default(), None)?;
    let (e1, e2) = (s.add_part("E1", bus(), None)?, s.add_part("E2", bus(), None)?);
    s.insert_into_part(c, 0, synth, ChainPlace::default())?;
    s.set_part_output(c, e1, None)?;
    s.set_send(e1, e2, Some(1.0))?;
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    let before = runs(&mut s, 5)?.1;
    assert!(before > 0.4, "C plays through E1 and E2: {before}");
    s.set_part_level(c, 1.0, true)?;
    s.commit()?;
    let muted = runs(&mut s, 5)?.1;
    assert!(muted == 0.0, "muted, C is silent: {muted}");
    s.set_part_level(c, 1.0, false)?;
    s.commit()?;
    let again = runs(&mut s, 5)?.1;
    assert!(near(again, f64::from(before)), "unmuted, C plays again: {again} for {before}");
    Ok(())
}

// A converted Performance: parts with sends to buses that have no box, muted, past them a Master with one box. The muted buses pass
// nothing, before and after a scene (whose list has only the parts, in the scope of Enabled too) is recalled; unmuted, the sends
// arrive at send x part x bus.
#[test]
fn muted_empty_buses_pass_nothing_before_and_after_a_scene() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("parts-muted-buses")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    place("", 0);
    let mut s = session(FRAMES)?;
    let mut keys = Vec::new();
    for i in 0..5 {
        let n = s.add(&format!("synth{i}"), &fixture, SYNTH)?;
        s.set_parameter(n, GAIN, 0.05)?;
        keys.push(s.add_part(&format!("P{}", i + 1), PartInput::default(), None)?);
        s.insert_into_part(keys[i], 0, n, ChainPlace::default())?;
    }
    s.commit()?;
    let scene = s.add_scene("One")?; // lists the five parts only, as the converter's scenes do
    let (master, reverb, variation) = (s.add_part("Master", bus(), None)?, s.add_part("Reverb", bus(), None)?, s.add_part("Variation", bus(), None)?);
    let eq = s.add("eq", &delay, "")?;
    s.set_parameter(eq, 3, 0.0)?;
    s.insert_into_part(master, 0, eq, ChainPlace::default())?;
    for &k in &keys {
        s.set_part_output(k, master, None)?;
        s.set_send(k, reverb, Some(0.462))?;
        s.set_send(k, variation, Some(0.323))?;
    }
    s.set_part_output(reverb, master, None)?;
    s.set_part_output(variation, master, None)?;
    s.set_part_level(reverb, 0.8, true)?;
    s.set_part_level(variation, 0.5, true)?;
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    let heard = runs(&mut s, 5)?.1;
    assert!(near(heard, 0.25), "muted empty buses: the main signals only: {heard}");
    s.select_scene(scene)?;
    let heard = runs(&mut s, 5)?.1;
    assert!(near(heard, 0.25), "after a scene of the parts (enabled in scope): still only the main signals: {heard}");
    s.set_part_solo(keys[0], true)?;
    s.commit()?;
    let heard = runs(&mut s, 5)?.1;
    assert!(near(heard, 0.05), "with P1 soloed: P1 alone, nothing from the muted buses: {heard}");
    s.set_part_solo(keys[0], false)?;
    s.commit()?;
    s.set_part_level(reverb, 0.8, false)?;
    s.commit()?;
    let wanted = 0.25 + 0.25 * 0.462 * 0.8;
    let heard = runs(&mut s, 5)?.1;
    assert!(near(heard, wanted), "Reverb unmuted: send x part x bus arrives: {heard}");
    s.select_scene(scene)?;
    let heard = runs(&mut s, 5)?.1;
    assert!(near(heard, wanted), "and a scene leaves it as it was: {heard}");
    s.set_part_level(variation, 0.5, false)?;
    s.commit()?;
    let heard = runs(&mut s, 5)?.1;
    assert!(near(heard, wanted + 0.25 * 0.323 * 0.5), "both unmuted: {heard}");
    Ok(())
}

/// The keys part's wire to Main past `send` (0: its dry one), by id.
fn keys_wire(s: &Session, keys: u32, synth: u32, send: u32) -> Res<u32> {
    s.wires().iter().find(|w| w.part == keys && w.from == synth && w.to == GRAPH_OUTPUT && w.send == send).map(|w| w.id).ok_or_else(|| "no keys wire".into())
}
/// The keys part's dry wire to Main, as it is now.
fn dry(s: &Session, keys: u32, synth: u32) -> Res<Wire> {
    s.wires().iter().find(|w| w.part == keys && w.from == synth && w.to == GRAPH_OUTPUT && w.send == 0).cloned().ok_or_else(|| "no keys wire".into())
}

// A bus with no box still applies its fader: sends and parts into it play at its level, muted with it, panned with it; its own
// sends carry too; a Routing level on a wire through it sets what was asked; it meters what passes it.
#[test]
fn an_empty_bus_applies_its_fader_sends_mix_and_meter() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-empty-bus")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    place("", 0);
    let mut s = session(FRAMES)?;
    let synth = s.add("synth", &fixture, SYNTH)?;
    s.set_parameter(synth, GAIN, 0.25)?;
    let (keys, room) = (s.add_part("Keys", PartInput::default(), None)?, s.add_part("Room", bus(), None)?);
    s.insert_into_part(keys, 0, synth, ChainPlace::default())?;
    s.set_send(keys, room, Some(1.0))?;
    s.set_part_level(room, 1.0, true)?;
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.25), "a send into a muted empty bus adds nothing: {heard}");
    s.set_part_level(room, 0.5, false)?;
    s.commit()?;
    let heard = run(&mut s)?.1;
    assert!(near(heard, 0.375), "at level 0.5 it adds half (a live gain: by the block's end): {heard}");
    s.set_part_pan(room, -1.0)?;
    s.commit()?;
    let (l, r) = block(&mut s, FRAMES)?;
    assert!(r[0] < l[0], "panned left with it");
    s.set_part_pan(room, 0.0)?;
    s.set_send(keys, room, None)?;
    s.set_part_output(keys, room, None)?;
    s.commit()?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.125), "a part playing into it plays at its level: {heard}");
    s.set_master(0.5, 0.0)?;
    s.commit()?;
    let heard = run(&mut s)?.1;
    assert!(near(heard, 0.0625), "the master level applies once after it: {heard}");
    s.set_part_level(room, 0.5, true)?;
    s.commit()?;
    let heard = run(&mut s)?.1;
    assert!(near(heard, 0.0), "and is muted with it: {heard}");
    // Its own sends carry too: an empty bus sends what plays into it, after its level and mute.
    s.set_master(1.0, 0.0)?;
    s.set_part_level(room, 1.0, false)?;
    s.commit()?;
    let heard = run(&mut s)?.1;
    assert!(near(heard, 0.25), "the keys play through the bus at unity: {heard}");
    let hall = s.add_part("Hall", bus(), None)?;
    s.set_send(room, hall, Some(1.0))?;
    s.commit()?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.5), "the bus's own send plays beside it: {heard}");
    s.set_part_level(hall, 0.5, false)?;
    s.commit()?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.375), "the send's bus plays at its own level: {heard}");
    s.set_part_level(hall, 1.0, false)?;
    s.set_part_level(room, 1.0, true)?;
    s.commit()?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.0), "muting the bus mutes its send too: {heard}");

    // A Routing level on a wire through a bus with a fader sets what was asked: the wire also carries the bus's gain, so the part
    // takes the asked level divided by it.
    s.set_send(room, hall, None)?;
    s.set_part_level(room, 0.5, false)?;
    s.set_part_level(keys, 0.5, false)?;
    s.commit()?;
    let id = keys_wire(&s, keys, synth, 0)?;
    s.set_mix(id, 0.5, 0.0, false, false)?;
    s.commit()?;
    let heard = run(&mut s)?.1;
    let level = dry(&s, keys, synth)?.level;
    assert!(near6(level, 0.5) && near6(s.parts()[0].level, 1.0) && near(heard, 0.125), "asked .5 past the bus's half: the wire shows .5: {level}");
    let id = keys_wire(&s, keys, synth, 0)?;
    s.set_mix(id, 0.5, 0.0, false, false)?;
    s.commit()?;
    run(&mut s)?;
    let again = dry(&s, keys, synth)?.level;
    assert!(near6(again, 0.5), "asking again lands in the same place: {again}");
    // A pan past the edge: the part's .8 and the bus's .5 sum past 1, so the wire shows 1. Asked .9, the part takes .4 at once, the
    // wire's share of the bus kept.
    s.set_part_pan(keys, 0.8)?;
    s.set_part_pan(room, 0.5)?;
    s.commit()?;
    let id = keys_wire(&s, keys, synth, 0)?;
    s.set_mix(id, 0.5, 0.9, false, false)?;
    s.commit()?;
    let pan = dry(&s, keys, synth)?.pan;
    assert!(near6(pan, 0.9) && near6(s.parts()[0].pan, 0.4), "a pan asked past a clamped sum lands at once: wire {pan} part {}", s.parts()[0].pan);
    s.set_part_pan(keys, 0.0)?;
    s.set_part_pan(room, 0.0)?;
    s.commit()?;
    // A send wire's level: the send keeps its own share of the asked level, past its bus's fader.
    s.set_part_level(hall, 0.5, false)?;
    s.set_send(keys, hall, Some(1.0))?;
    s.commit()?;
    let id = keys_wire(&s, keys, synth, hall)?;
    s.set_mix(id, 0.4, 0.0, false, false)?;
    s.commit()?;
    let heard = run(&mut s)?.1;
    let send = s.parts().iter().find(|p| p.id == keys).and_then(|p| p.sends.iter().find(|sd| sd.bus == hall)).map_or(-1.0, |sd| sd.level);
    let on_wire = s.wires().iter().find(|w| w.part == keys && w.send == hall).map_or(-1.0, |w| w.level);
    assert!(near6(send, 0.8) && near6(on_wire, 0.4) && near(heard, 0.225), "the send wire shows the asked .4 past the bus's half: send {send} wire {on_wire} l {heard}");

    // Sound passing through an empty bus meters on the bus.
    s.set_send(keys, hall, None)?;
    for part in [keys, room, hall] {
        s.set_part_level(part, 1.0, false)?;
    }
    s.commit()?;
    blocks(&mut s, FRAMES, 3)?;
    s.service()?;
    let (k, r) = (meter(&s, keys)?, meter(&s, room)?);
    assert!(near6(k, 0.25) && near6(r, 0.25), "the bus meters what plays through it: keys {k} room {r}");
    s.set_part_level(room, 1.0, true)?;
    s.commit()?;
    settle(&mut s)?;
    let r = meter(&s, room)?;
    assert!(r < 1e-3, "a muted empty bus meters nothing: {r}");
    // Each empty bus meters its own point on the way: Room what passes its fader, and Hall, fed by Room's send at .1, a tenth of
    // that, and nothing once Hall is muted.
    s.set_part_level(room, 1.0, false)?;
    s.set_send(room, hall, Some(0.1))?;
    s.commit()?;
    settle(&mut s)?;
    let (r, h) = (meter(&s, room)?, meter(&s, hall)?);
    assert!(near6(r, 0.25) && near6(h, 0.025), "a send at .1 meters a tenth on its bus: room {r} hall {h}");
    s.set_part_level(hall, 1.0, true)?;
    s.commit()?;
    settle(&mut s)?;
    let (r, h) = (meter(&s, room)?, meter(&s, hall)?);
    assert!(near6(r, 0.25) && h < 1e-3, "a muted bus past it meters nothing, the bus before it its own: room {r} hall {h}");
    // Nested: Keys into Room into Hall, at .5. Room shows its own level, Hall its half; muting Hall leaves Room's.
    s.set_send(room, hall, None)?;
    s.set_part_output(room, hall, None)?;
    s.set_part_level(hall, 0.5, false)?;
    s.commit()?;
    settle(&mut s)?;
    let (r, h, k) = (meter(&s, room)?, meter(&s, hall)?, meter(&s, keys)?);
    assert!(near6(r, 0.25) && near6(h, 0.125) && near6(k, 0.25), "nested empty buses each meter their own point: room {r} hall {h}");
    s.set_part_level(hall, 0.5, true)?;
    s.commit()?;
    settle(&mut s)?;
    let (r, h) = (meter(&s, room)?, meter(&s, hall)?);
    assert!(near6(r, 0.25) && h < 1e-3, "muting the outer bus leaves the inner one's meter: room {r} hall {h}");
    // A bus whose chain takes no sound (a synth on it) passes it on through its fader, and meters it.
    s.set_part_output(room, 0, None)?;
    s.set_part_level(hall, 1.0, false)?;
    let pad = s.add("pad", &fixture, SYNTH)?;
    s.insert_into_part(room, 0, pad, ChainPlace::default())?;
    s.commit()?;
    settle(&mut s)?;
    let r = meter(&s, room)?;
    assert!(near6(r, 0.25), "a bus whose box takes no sound meters what passes it: {r}");
    s.remove_from_part(room, pad)?;
    s.commit()?;

    // The Routing view sends a row's own pan and mute with each level drag: the bus's share in them stays the bus's.
    let drag = |s: &mut Rig, level: f64| -> Res {
        let w = dry(s, keys, synth)?;
        s.set_mix(w.id, level, w.pan, w.mute, w.solo)?;
        s.commit()
    };
    s.set_part_pan(room, 0.5)?;
    s.commit()?;
    drag(&mut s, 0.8)?;
    drag(&mut s, 0.6)?;
    let pan = dry(&s, keys, synth)?.pan;
    assert!(near6(pan, 0.5) && near6(s.parts()[0].pan, 0.0), "level drags keep the bus's pan out of the part: wire {pan} part {}", s.parts()[0].pan);
    let w = dry(&s, keys, synth)?;
    s.set_mix(w.id, w.level, 0.0, w.mute, w.solo)?;
    s.commit()?;
    let pan = dry(&s, keys, synth)?.pan;
    assert!(near6(pan, 0.0) && near6(s.parts()[0].pan, -0.5), "a pan asked of the wire lands on it: wire {pan} part {}", s.parts()[0].pan);
    s.set_part_pan(keys, 0.0)?;
    s.set_part_pan(room, 0.0)?;
    s.set_part_level(room, 1.0, true)?;
    s.commit()?;
    drag(&mut s, 0.8)?;
    assert!(!s.parts()[0].mute && dry(&s, keys, synth)?.mute, "a level drag through a muted bus leaves the part unmuted");
    s.set_part_level(room, 1.0, false)?;
    s.commit()?;
    assert!(!dry(&s, keys, synth)?.mute, "and it plays again with the bus");
    let w = dry(&s, keys, synth)?;
    s.set_mix(w.id, w.level, w.pan, true, w.solo)?;
    s.commit()?;
    assert!(s.parts()[0].mute, "muting the wire itself mutes the part");
    let w = dry(&s, keys, synth)?;
    s.set_mix(w.id, w.level, w.pan, false, w.solo)?;
    s.commit()?;
    assert!(!s.parts()[0].mute, "and unmuting it unmutes the part");

    // Keys into Room into Main, and Room's send into Hall into Main: two ways from the synth to Main, one wire, so turning it off,
    // scenes and undo, which know a wire by its ends, see one.
    for part in [keys, room, hall] {
        s.set_part_level(part, 1.0, false)?;
    }
    s.set_send(room, hall, Some(0.1))?;
    s.commit()?;
    let heard = run(&mut s)?.0;
    let ways = s.wires().iter().filter(|w| w.part == keys && w.from == synth && w.to == GRAPH_OUTPUT && w.fader).count();
    let sum = dry(&s, keys, synth)?.level;
    assert!(ways == 1 && near6(sum, 1.1) && near(heard, 0.275), "two ways to one place are one wire at their sum: {ways} {sum} {heard}");
    let id = dry(&s, keys, synth)?.id;
    s.set_wire_enabled(id, false)?;
    s.commit()?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.0), "turning it off silences both ways: {heard}");
    s.set_part_pan(keys, 0.0)?;
    s.set_part_level(keys, 1.0, false)?;
    s.commit()?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.0) && !dry(&s, keys, synth)?.enabled, "and it stays off through a rebuild: {heard}");
    let id = dry(&s, keys, synth)?.id;
    s.set_wire_enabled(id, true)?;
    s.commit()?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.275), "and plays again: {heard}");
    s.set_part_level(room, 1.0, true)?;
    s.commit()?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.0) && dry(&s, keys, synth)?.mute, "a muted bus mutes both ways: {heard}");
    s.set_part_level(room, 0.5, false)?;
    s.commit()?;
    settle(&mut s)?;
    let (k, r) = (meter(&s, keys)?, meter(&s, room)?);
    assert!(near6(k, 0.25) && near6(r, 0.125), "the part meters at its own fader, not the sum of its ways or the bus's level: keys {k} room {r}");
    Ok(())
}

// Zones on a wire inside a part's chain (note limits after a note plugin) survive a rebuild of the part's wires and a save and
// reload; a wire the rebuild drops takes its zones along.
#[test]
fn zones_on_a_wire_inside_a_chain_survive_edits_and_a_save() -> Res {
    let Some([fixture, transpose, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_TRANSPOSE", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("parts-inner-zones")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    place("", 0);
    let mut s = session(FRAMES)?;
    let (tr, synth, fx) = (s.add("transpose", &transpose, "")?, s.add("synth", &fixture, SYNTH)?, s.add("fx", &delay, "")?);
    let keys = s.add_part("Keys", PartInput::default(), None)?;
    s.insert_into_part(keys, 0, tr, ChainPlace::default())?;
    s.insert_into_part(keys, 1, synth, ChainPlace::default())?;
    let high = NoteZone { low_key: 60, ..NoteZone::default() };
    let id = s.wires().iter().find(|w| w.from == tr && w.to == synth && w.kind == WireKind::Notes).map(|w| w.id).ok_or("no wire")?;
    s.set_zones(id, vec![high])?;
    let kept = |t: &Session| -> Res<bool> {
        let chain = &t.parts()[0].chain;
        Ok(zones_of(t, chain[0], chain[1])? == [high])
    };
    s.set_part_pan(keys, 0.5)?;
    assert!(kept(&s)?, "a part setting keeps them");
    s.insert_into_part(keys, 2, fx, ChainPlace::default())?;
    s.commit()?;
    assert!(kept(&s)?, "inserting a node keeps them");
    let saved = home.path("inner-zones");
    s.save_performance(&saved)?;
    let mut t = session(FRAMES)?;
    t.load_performance(&saved, false)?;
    assert!(kept(&t)?, "saved and opened again");
    let part = t.parts()[0].id;
    t.set_part_pan(part, 0.0)?;
    assert!(kept(&t)?, "and kept by an edit there");
    s.move_part_node(keys, 1, 0, 1, ChainPlace::default())?;
    s.move_part_node(keys, 0, 1, 1, ChainPlace::default())?;
    assert!(zones_of(&s, tr, synth)?.is_empty(), "a wire the chain lost comes back without them");
    Ok(())
}

// A scene memorises a part's input zones: recalling it moves the key ranges, notes held keep sounding.
#[test]
fn a_scene_stores_and_recalls_each_parts_zones() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("parts-scene-zones")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    place("", 0);
    let mut s = session(FRAMES)?;
    let (low, high) = (s.add("low", &fixture, SYNTH)?, s.add("high", &fixture, SYNTH)?);
    s.set_parameter(low, GAIN, 0.25)?;
    s.set_parameter(high, GAIN, 0.5)?;
    let below = NoteZone { high_key: 59, ..NoteZone::default() };
    let above = NoteZone { low_key: 60, ..NoteZone::default() };
    let (bass, lead) = (s.add_part("Bass", notes(below), None)?, s.add_part("Lead", notes(above), None)?);
    s.insert_into_part(bass, 0, low, ChainPlace::default())?;
    s.insert_into_part(lead, 0, high, ChainPlace::default())?;
    s.commit()?;
    run(&mut s)?;
    let base = s.add_scene("Base")?; // bass 0-59, lead 60-127
    assert!(s.scenes()[0].parts[0].zones.as_ref().is_some_and(|z| z.len() == 1), "a scene stores each part's zones");
    let shifted = NoteZone { low_key: 80, transpose: 5, ..NoteZone::default() };
    s.set_part_input(bass, notes(shifted))?;
    s.commit()?;
    let moved = s.add_scene("Moved")?; // bass 80-127, lead 60-127
    s.select_scene(base)?;
    run(&mut s)?;
    assert!(s.parts()[0].input.zones.len() == 1 && s.parts()[0].input.zones[0].high_key == 59, "recalling puts the zones back");
    s.note(true, 40, 1.0, 0)?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.25), "base: a low key plays the bass: {heard}");
    s.select_scene(moved)?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.25), "the note held across the recall keeps sounding: {heard}");
    s.note(false, 40, 0.0, 0)?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.0), "and releases after the range moved away: {heard}");
    s.note(true, 40, 1.0, 0)?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.0), "moved: a note in the old range no longer sounds on the part: {heard}");
    s.note(true, 90, 1.0, 0)?;
    let heard = run(&mut s)?.0;
    assert!(near(heard, 0.75), "a note in the new range does: {heard}");
    s.note(false, 90, 0.0, 0)?;
    s.note(false, 40, 0.0, 0)?;
    run(&mut s)?;
    // A scene that does not apply zones leaves them alone.
    s.select_scene(base)?;
    s.set_scene_scope(moved, MIX)?;
    s.select_scene(moved)?;
    assert!(s.parts()[0].input.zones[0].high_key == 59, "a scene without zones in its scope leaves them");
    s.set_scene_scope(moved, EVERYTHING)?;
    // Store from the current state, then recall.
    let narrow = NoteZone { low_key: 68, high_key: 75, transpose: -7, ..NoteZone::default() };
    s.set_part_input(lead, notes(narrow))?;
    s.commit()?;
    s.store_scene(moved)?;
    s.set_part_input(lead, PartInput::default())?;
    s.commit()?;
    s.select_scene(base)?;
    s.select_scene(moved)?;
    let z = &s.parts()[1].input.zones;
    assert!(z.len() == 1 && z[0] == narrow, "store and recall round trip");
    // Save and load.
    let saved = home.path("scene-zones");
    s.save_performance(&saved)?;
    let mut t = session(FRAMES)?;
    t.load_performance(&saved, false)?;
    assert!(
        t.scenes() == s.scenes() && t.scenes()[1].parts[1].zones.as_ref().is_some_and(|z| z[0] == narrow),
        "the Performance round-trips the scenes' zones"
    );
    Ok(())
}

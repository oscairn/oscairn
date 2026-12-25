// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! parts.cpp's wiring checks on the Rust Session that no other test makes: which wires a part's edits leave to the user, the
//! channel rules of port-level routes and each source's Mix in a part's output, a plugin replaced keeping its wires, zones moving
//! under held notes, a part's fader, mute and name, device selectors resolved and kept by a session, the Mixer's solo, pan and
//! meters, and a note limit riding on the input wire's zone. Its own test binary: the environment and the data folder are the
//! process's.
mod common;
use common::*;
use oscairn_control::session::{
    resolve_devices, ChainPlace, DeviceRule, EndpointKind, InputKind, MidiEndpoint, NoteZone, PartInput, Wire, WireKind, WireOwner, GRAPH_INPUT, GRAPH_OUTPUT,
};
use oscairn_control::Session;
use oscairn_engine_core::graph::Port;
use oscairn_engine_core::Event;

const GAIN: u32 = 7;
const SYNTH: &str = "org.kick.test.synth";
const AUDIO_PORTS: &str = "org.oscairn.test.audio-ports";

fn near(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() < 1e-6
}
fn ids(s: &Rig, owner: WireOwner) -> Vec<u32> {
    s.wires().iter().filter(|w| w.owner == owner).map(|w| w.id).collect()
}
fn wire(s: &Rig, from: u32, to: u32, kind: WireKind) -> Res<Wire> {
    s.wires().iter().find(|w| w.from == from && w.to == to && w.kind == kind).cloned().ok_or_else(|| "missing wire".to_string())
}
/// A Session with `inputs` and `outputs` channels at Main (stereo in and out are the usual).
fn layout(inputs: u32, outputs: u32) -> Res<Rig> {
    let folders = session(FRAMES)?.bundled_plugins().to_vec();
    let mut s = Session::with_layout(48000.0, FRAMES as u32, vec![Port { id: 0, channels: inputs }], vec![Port { id: 0, channels: outputs }])?;
    s.set_bundled_plugins(folders);
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}
/// `blocks` blocks of a steady stereo input; the last block's output.
fn feed(s: &mut Rig, left: f32, right: f32, blocks: usize) -> Res<(Vec<f32>, Vec<f32>)> {
    let (il, ir) = (vec![left; FRAMES], vec![right; FRAMES]);
    let (mut l, mut r) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
    for _ in 0..blocks {
        s.service()?;
        assert!(forbid_allocation(|| s.audio.process_with(&[il.as_ptr(), ir.as_ptr()], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, &[], &[], &[])), "render");
    }
    Ok((l, r))
}

// Part edits change only part wires; a part's wires follow its chain.
#[test]
fn a_parts_edits_leave_the_user_wires_alone() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("wiring-ownership")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let synth = s.add("synth", &fixture, SYNTH)?;
    let (fx, send) = (s.add("fx", &delay, "")?, s.add("send", &delay, "")?);
    let keys = s.add_part("Keys", PartInput::default(), None)?;
    s.insert_into_part(keys, 0, synth, ChainPlace::default())?;
    assert!(
        wire(&s, GRAPH_INPUT, synth, WireKind::Notes)?.owner == WireOwner::Part && wire(&s, synth, GRAPH_OUTPUT, WireKind::Audio)?.owner == WireOwner::Part,
        "a new part listens to the keyboard and plays to Main"
    );
    s.connect_audio(synth, send)?;
    s.connect_audio(send, GRAPH_OUTPUT)?; // a send drawn in Routing
    let user = ids(&s, WireOwner::User);
    assert_eq!(user.len(), 2, "two user wires");
    s.insert_into_part(keys, 1, fx, ChainPlace::default())?;
    assert!(
        wire(&s, synth, fx, WireKind::Audio)?.owner == WireOwner::Part && wire(&s, fx, GRAPH_OUTPUT, WireKind::Audio)?.owner == WireOwner::Part,
        "inserting replaces synth to Main with synth to fx to Main"
    );
    assert!(!s.wires().iter().any(|w| w.from == synth && w.to == GRAPH_OUTPUT), "the old part wire is gone");
    assert_eq!(ids(&s, WireOwner::User), user, "inserting keeps the user wires");
    s.move_part_node(keys, 1, 0, 1, ChainPlace::default())?;
    assert_eq!(ids(&s, WireOwner::User), user, "reordering keeps the user wires");
    s.remove_from_part(keys, synth)?;
    assert_eq!(ids(&s, WireOwner::User), user, "removing from the chain keeps the user wires");
    s.insert_into_part(keys, 0, synth, ChainPlace::default())?;
    s.move_part_node(keys, 1, 0, 1, ChainPlace::default())?;
    s.move_part_node(keys, 0, 1, 1, ChainPlace::default())?;
    s.remove_part(keys)?;
    assert!(ids(&s, WireOwner::User) == user && ids(&s, WireOwner::Part).is_empty(), "removing the part keeps the user wires and its nodes");
    assert!(s.node_name(synth).is_some() && s.node_name(fx).is_some(), "the part's nodes stay");
    assert!(s.insert_into_part(keys, 0, synth, ChainPlace::default()).is_err(), "unknown part refused");
    // A node belongs to one part: in two it would play twice.
    let (a, b) = (s.add_part("A", PartInput::default(), None)?, s.add_part("B", PartInput::default(), None)?);
    s.insert_into_part(a, 0, synth, ChainPlace::default())?;
    assert!(s.insert_into_part(b, 0, synth, ChainPlace::default()).is_err() && s.parts().last().is_some_and(|p| p.chain.is_empty()), "a node already in another part is refused");
    s.commit()?;
    Ok(())
}

// Port-level routes: mono to stereo copied with pan, stereo to mono summed at -3 dB, explicit pairs, and anything else refused
// without a choice. Each input's implicit Mix: level, pan, mute and solo per source.
#[test]
fn port_routes_follow_the_channel_rules_and_each_sources_mix() -> Res {
    let Some([audio]) = fixtures(["OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let _home = Home::new("wiring-channels")?;
    place("", 0);
    let mut s = layout(2, 2)?;
    let a = s.add("a", &audio, AUDIO_PORTS)?;
    // The input's stereo into a's mono sidechain (port 20), a's mono aux (port 40) to Main.
    let side = Wire { from: GRAPH_INPUT, from_port: 0, to: a, to_port: 20, ..Wire::default() };
    let aux = Wire { from: a, from_port: 40, to: GRAPH_OUTPUT, to_port: 0, ..Wire::default() };
    s.connect_ports(side.clone())?;
    let aux_id = s.connect_ports(aux)?;
    s.commit()?;
    let (l, r) = feed(&mut s, 0.2, 0.6, 2)?;
    let summed = (0.2 + 0.6) * std::f64::consts::FRAC_1_SQRT_2;
    assert!(near(l[0], summed) && near(r[0], summed), "stereo to mono sums at -3 dB, mono to stereo copies: {}", l[0]);
    s.set_mix(aux_id, 1.0, -1.0, false, false)?;
    s.commit()?;
    let (l, r) = feed(&mut s, 0.2, 0.6, 2)?;
    assert!(near(l[0], summed) && near(r[0], 0.0), "pan left on a mono-to-stereo wire: {} {}", l[0], r[0]);
    // Explicit pairs: only the input's right channel into the sidechain.
    s.disconnect(WireKind::Audio, GRAPH_INPUT, a)?;
    s.connect_ports(Wire { channels: vec![(1, 0)], ..side })?;
    s.set_mix(aux_id, 1.0, 0.0, false, false)?;
    s.commit()?;
    let (l, r) = feed(&mut s, 0.2, 0.6, 2)?;
    assert!(near(l[0], 0.6) && near(r[0], 0.6), "an explicit channel pair: {} {}", l[0], r[0]);
    // A second source into Main makes a Mix: the input's stereo straight through.
    let direct = s.connect_ports(Wire { from: GRAPH_INPUT, from_port: 0, to: GRAPH_OUTPUT, to_port: 0, ..Wire::default() })?;
    s.commit()?;
    let (l, r) = feed(&mut s, 0.2, 0.6, 2)?;
    assert!(near(l[0], 0.8) && near(r[0], 1.2), "two sources sum in the Mix: {} {}", l[0], r[0]);
    for (mute, solo, left, right, what) in [
        (false, false, 0.7, 0.9, "a source's level"),
        (false, true, 0.1, 0.3, "solo silences the other sources"),
        (true, true, 0.0, 0.0, "a muted source stays silent when soloed, and its solo still silences the others"),
    ] {
        s.set_mix(direct, 0.5, 0.0, mute, solo)?;
        s.commit()?;
        let (l, r) = feed(&mut s, 0.2, 0.6, 2)?;
        assert!(near(l[0], left) && near(r[0], right), "{what}: {} {}", l[0], r[0]);
    }
    // Anything else needs a choice.
    let mut quad = layout(2, 4)?;
    let four = Wire { from: GRAPH_INPUT, to: GRAPH_OUTPUT, ..Wire::default() };
    assert!(quad.connect_ports(four.clone()).is_err(), "stereo to four channels needs an explicit choice");
    quad.connect_ports(Wire { channels: vec![(0, 0), (1, 1), (0, 2), (1, 3)], ..four })?;
    quad.commit()?;
    assert!(!quad.graph().audio_routes().is_empty(), "with pairs it connects");
    Ok(())
}

// Replacing a plugin keeps or flags every wire; removing a node can reconnect its user wires.
#[test]
fn a_replaced_plugin_keeps_its_wires() -> Res {
    let Some([audio, delay]) = fixtures(["OSCAIRN_TEST_AUDIO", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("wiring-replacement")?;
    place("", 0);
    let mut s = layout(2, 2)?;
    let a = s.add("a", &audio, AUDIO_PORTS)?;
    let guitar = s.add_part("Guitar", PartInput { kind: InputKind::Audio, ..PartInput::default() }, None)?;
    s.insert_into_part(guitar, 0, a, ChainPlace::default())?;
    s.connect_ports(Wire { from: GRAPH_INPUT, from_port: 0, to: a, to_port: 20, ..Wire::default() })?;
    s.commit()?;
    s.replace(a, &delay, "org.oscairn.delay", "").map_err(|e| format!("{e:?}"))?;
    assert_eq!(s.wires().len(), 3, "replacement keeps every wire");
    let connected = s.wires().iter().filter(|w| w.connected).count();
    assert!(connected == 2 && s.wires().len() - connected == 1, "the part wires move to the delay's main ports; the sidechain wire stays, unconnected");
    for w in s.wires().iter().filter(|w| !w.connected) {
        assert!(w.owner == WireOwner::User && w.to == a, "the flagged wire is the sidechain one");
    }
    let (l, _) = feed(&mut s, 0.5, 0.5, 4)?;
    assert!(l[FRAMES - 1] != 0.0, "the delay plays in the part");
    // Removing a node between two user wires, reconnecting them.
    let mut r = layout(2, 2)?;
    let b = r.add("b", &delay, "")?;
    r.connect_audio(GRAPH_INPUT, b)?;
    r.connect_audio(b, GRAPH_OUTPUT)?;
    r.commit()?;
    r.remove(b, true)?;
    r.commit()?;
    assert!(r.wires().len() == 1 && r.wires()[0].from == GRAPH_INPUT && r.wires()[0].to == GRAPH_OUTPUT && r.wires()[0].owner == WireOwner::User, "reconnected around the removed node");
    let (l, rr) = feed(&mut r, 0.25, 0.75, 2)?;
    assert!(near(l[0], 0.25) && near(rr[0], 0.75), "the input plays straight to Main: {} {}", l[0], rr[0]);
    Ok(())
}

// Two parts split the keyboard by zone; moving the split while notes are held strands none.
#[test]
fn moving_a_zone_strands_no_held_note_and_a_parts_fader_scales_it() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("wiring-zones")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (low, high) = (s.add("low", &fixture, SYNTH)?, s.add("high", &fixture, SYNTH)?);
    s.set_parameter(low, GAIN, 0.25)?;
    s.set_parameter(high, GAIN, 0.5)?;
    let (below, mut above) = (NoteZone { high_key: 59, ..NoteZone::default() }, NoteZone { low_key: 60, ..NoteZone::default() });
    let bass = s.add_part("Bass", PartInput { zones: vec![below], ..PartInput::default() }, None)?;
    let lead = s.add_part("Lead", PartInput { zones: vec![above], ..PartInput::default() }, None)?;
    s.insert_into_part(bass, 0, low, ChainPlace::default())?;
    s.insert_into_part(lead, 0, high, ChainPlace::default())?;
    s.commit()?;
    block(&mut s, FRAMES)?;
    let sound = |s: &mut Rig| -> Res<(f32, f32)> {
        let (l, _) = block(s, FRAMES)?;
        Ok((l[0], l[FRAMES - 1]))
    };
    s.note(true, 40, 1.0, 0)?;
    let heard = sound(&mut s)?.0;
    assert!(near(heard, 0.25), "a low key plays only the bass part: {heard}");
    s.note(true, 80, 1.0, 0)?;
    let heard = sound(&mut s)?.0;
    assert!(near(heard, 0.75), "a high key adds the lead part: {heard}");
    s.note(false, 40, 0.0, 0)?;
    let heard = sound(&mut s)?.0;
    assert!(near(heard, 0.5), "releasing the low key leaves the lead: {heard}");
    above.low_key = 30;
    s.set_part_input(lead, PartInput { zones: vec![above], ..PartInput::default() })?;
    s.commit()?;
    s.note(false, 80, 0.0, 0)?;
    let heard = sound(&mut s)?.0;
    assert!(near(heard, 0.0), "the lead's held note is released after its zone moved: {heard}");
    s.note(true, 40, 1.0, 0)?;
    let heard = sound(&mut s)?.0;
    assert!(near(heard, 0.75), "the moved split: 40 now plays both parts: {heard}");
    s.note(false, 40, 0.0, 0)?;
    let heard = sound(&mut s)?.0;
    assert!(near(heard, 0.0), "and releases both: {heard}");
    // A part's fader and mute.
    s.set_part_level(bass, 0.5, false)?;
    s.commit()?;
    s.note(true, 20, 1.0, 0)?;
    let heard = sound(&mut s)?.1;
    assert!(near(heard, 0.125), "the bass part at half level: {heard}");
    s.set_part_level(bass, 0.5, true)?;
    s.commit()?;
    let heard = sound(&mut s)?.1;
    assert!(near(heard, 0.0), "muted: {heard}");
    for w in s.wires().to_vec().iter().filter(|w| w.fader && w.part == bass) {
        s.set_mix(w.id, 1.0, 0.0, false, false)?;
    }
    s.commit()?;
    let heard = sound(&mut s)?.1;
    assert!(near(heard, 0.25) && s.parts()[0].level == 1.0 && !s.parts()[0].mute, "the output wire's Mix sets the part's fader: {heard}");
    s.note(false, 20, 0.0, 0)?;
    block(&mut s, FRAMES)?;
    s.set_part_name(bass, "Low end")?;
    assert_eq!(s.parts()[0].name, "Low end", "renamed");
    assert!(s.set_part_input(lead, PartInput { zones: vec![NoteZone { curve: 0.0, ..NoteZone::default() }], ..PartInput::default() }).is_err(), "an invalid zone is refused");
    Ok(())
}

fn rule(kind: usize, matching: usize, port: u32, pattern: &str) -> DeviceRule {
    let mut r = DeviceRule::default();
    (r.kind, r.matching, r.port, r.pattern) = (kind, matching, port, pattern.into());
    r
}
// DEVICE_RULE_KINDS' and DEVICE_MATCHES' indexes.
const BUILT_IN: usize = 0;
const EXTERNAL: usize = 1;
const ALL: usize = 2;
const PORT: usize = 3;
const USB_NAMED: usize = 5;
const NETWORK: usize = 6;
const EQUALS: usize = 0;
const CONTAINS: usize = 1;
const REGEX: usize = 2;
fn usb(source: u8, name: &str) -> MidiEndpoint {
    MidiEndpoint { kind: EndpointKind::Usb, source, name: name.into(), port: 0 }
}
/// A block with one MIDI event from `source`; the left channel.
fn play(s: &mut Rig, on: bool, key: u8, source: u8) -> Res<Vec<f32>> {
    let e = [Event::midi(if on { 0x90 } else { 0x80 }, key, if on { 127 } else { 0 }, 0)];
    s.service()?;
    let (mut l, mut r) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
    assert!(forbid_allocation(|| s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, &e, &[], &[source])), "render with sources");
    Ok(l)
}

// Device selectors resolve against the host's MIDI inputs.
#[test]
fn device_rules_resolve_to_the_inputs_they_choose() {
    let table = [
        usb(1, "Arturia KeyLab 61"),
        usb(2, "nanoKONTROL2"),
        MidiEndpoint { kind: EndpointKind::Port, source: 3, name: "MIDI 2".into(), port: 2 },
        MidiEndpoint { kind: EndpointKind::Network, source: 4, name: "Session 1".into(), port: 0 },
    ];
    let mask = |rules: Vec<DeviceRule>| resolve_devices(&rules, &table);
    assert!(mask(vec![]) == !0 && mask(vec![rule(ALL, CONTAINS, 0, "")]) == !0, "no rules, or All: everything");
    assert_eq!(mask(vec![rule(BUILT_IN, CONTAINS, 0, "")]), 1, "built in: the panel's own notes");
    assert_eq!(mask(vec![rule(EXTERNAL, CONTAINS, 0, "")]), 0b11110, "all external");
    assert_eq!(mask(vec![rule(USB_NAMED, CONTAINS, 0, "keylab")]), 0b10, "USB named, containing a text, ignoring case");
    assert_eq!(mask(vec![rule(USB_NAMED, REGEX, 0, "^nano")]), 0b100, "USB named by a regular expression");
    assert_eq!(mask(vec![rule(USB_NAMED, EQUALS, 0, "Arturia KeyLab")]), 0, "equals is the whole name");
    assert!(mask(vec![rule(PORT, CONTAINS, 2, "")]) == 0b1000 && mask(vec![rule(PORT, CONTAINS, 1, "")]) == 0, "a numbered port");
    assert_eq!(mask(vec![rule(NETWORK, CONTAINS, 0, ""), rule(BUILT_IN, CONTAINS, 0, "")]), 0b10001, "network sessions, and a list of rules");
    assert!(!rule(USB_NAMED, REGEX, 0, "(").valid() && !rule(USB_NAMED, CONTAINS, 0, "").valid(), "a bad pattern, or none, is invalid");
}

// A part hears only the devices its selector chooses, again whenever they change; Performances store the selector.
#[test]
fn a_session_applies_a_parts_device_selector() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("wiring-devices")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (inside, outside) = (s.add("inside", &fixture, SYNTH)?, s.add("outside", &fixture, SYNTH)?);
    s.set_parameter(inside, GAIN, 0.25)?;
    s.set_parameter(outside, GAIN, 0.5)?;
    s.set_midi_inputs(vec![usb(5, "Arturia KeyLab 61")]);
    let keys = s.add_part("Keys", PartInput { devices: vec![rule(BUILT_IN, CONTAINS, 0, "")], ..PartInput::default() }, None)?;
    let selector = vec![rule(USB_NAMED, CONTAINS, 0, "keylab")];
    let ext = s.add_part("External", PartInput { devices: selector.clone(), ..PartInput::default() }, None)?;
    s.insert_into_part(keys, 0, inside, ChainPlace::default())?;
    s.insert_into_part(ext, 0, outside, ChainPlace::default())?;
    s.commit()?;
    block(&mut s, FRAMES)?;
    s.note(true, 60, 1.0, 0)?;
    let heard = block(&mut s, FRAMES)?.0[0];
    assert!(near(heard, 0.25), "the panel plays only Keys: {heard}");
    assert!(near(play(&mut s, true, 62, 5)?[0], 0.75), "the KeyLab, on the same channel, plays External");
    assert!(near(play(&mut s, true, 64, 6)?[0], 0.75), "another device plays neither");
    play(&mut s, false, 62, 5)?;
    s.note(false, 60, 0.0, 0)?;
    assert!(near(block(&mut s, FRAMES)?.0[0], 0.0), "both released");
    // Plugged in again under another number: the selector follows it, applied at once.
    s.set_midi_inputs(vec![usb(7, "Arturia KeyLab 61")]);
    let heard = play(&mut s, true, 62, 7)?[0];
    assert!(near(heard, 0.5) && !s.staged(), "the KeyLab as source 7 plays External, no commit needed: {heard}");
    play(&mut s, false, 62, 7)?;
    assert!(near(play(&mut s, true, 62, 5)?[0], 0.0), "its old number no longer does");
    play(&mut s, false, 62, 5)?;
    // With edits staged, the new devices wait for their commit.
    s.set_part_level(ext, 0.5, false)?;
    s.set_part_solo(ext, false)?; // the level is live; the solo is an edit to commit
    s.set_midi_inputs(vec![usb(8, "Arturia KeyLab 61")]);
    assert!(s.staged(), "staged edits stay staged");
    s.commit()?;
    let heard = play(&mut s, true, 62, 8)?[FRAMES - 1];
    assert!(near(heard, 0.25), "committed together: source 8 at half level: {heard}");
    play(&mut s, false, 62, 8)?;
    // Unplugged: the part hears nothing, and keeps its selector.
    s.set_midi_inputs(vec![]);
    let heard = play(&mut s, true, 62, 8)?[0];
    assert!(near(heard, 0.0) && s.parts()[1].input.devices.len() == 1, "no device: silent, selector kept: {heard}");
    play(&mut s, false, 62, 8)?;
    let invalid = PartInput { devices: vec![rule(USB_NAMED, REGEX, 0, "[")], ..PartInput::default() };
    assert!(s.set_part_input(ext, invalid).is_err(), "an invalid pattern is refused");
    // Performances store selectors; another machine resolves them against its own devices.
    let saved = home.path("devices");
    s.save_performance(&saved)?;
    let mut t = session(FRAMES)?;
    t.set_midi_inputs(vec![usb(9, "KeyLab mkII 49")]);
    t.load_performance(&saved, false)?;
    assert_eq!(t.parts()[1].input.devices, s.parts()[1].input.devices, "selectors round-trip");
    block(&mut t, FRAMES)?;
    let heard = play(&mut t, true, 62, 9)?[0];
    assert!(near(heard, 0.25), "a different KeyLab there plays External: {heard}");
    play(&mut t, false, 62, 9)?;
    let heard = play(&mut t, true, 64, 5)?[0];
    assert!(near(heard, 0.0), "a device that does not match there plays nothing: {heard}");
    Ok(())
}

// The Mixer: solo keeps what a soloed part feeds and what feeds it; meters follow the faders.
#[test]
fn the_mixer_sums_meters_pans_and_solos() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("wiring-mixer")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (low, high) = (s.add("low", &fixture, SYNTH)?, s.add("high", &fixture, SYNTH)?);
    s.set_parameter(low, GAIN, 0.25)?;
    s.set_parameter(high, GAIN, 0.5)?;
    let (a, b) = (s.add_part("A", PartInput::default(), None)?, s.add_part("B", PartInput::default(), None)?);
    let room = s.add_part("Room", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
    s.insert_into_part(a, 0, low, ChainPlace::default())?;
    s.insert_into_part(b, 0, high, ChainPlace::default())?;
    let dry = s.add("dry", &delay, "")?;
    s.set_parameter(dry, 3, 0.0)?; // no echoes: the bus passes its input
    s.insert_into_part(room, 0, dry, ChainPlace::default())?;
    s.set_send(a, room, Some(0.5))?;
    s.commit()?;
    let meter = |s: &Rig, part: u32| s.part_meters().iter().find(|m| m.part == part).map_or(-1.0, |m| m.peak);
    block(&mut s, FRAMES)?;
    s.note(true, 60, 1.0, 0)?;
    block(&mut s, FRAMES)?;
    let (l, _) = block(&mut s, FRAMES)?;
    assert!(near(l[0], 0.25 + 0.5 + 0.125), "A, B and A's send: {}", l[0]);
    let (ma, mb, mr) = (meter(&s, a), meter(&s, b), meter(&s, room));
    assert!((ma - 0.25).abs() < 1e-6 && (mb - 0.5).abs() < 1e-6 && (mr - 0.125).abs() < 1e-6, "meters show each part and bus after its fader: {ma} {mb} {mr}");
    // A value per channel of the part's sound: the fixture synth is mono, the Delay stereo.
    for m in s.part_meters() {
        if m.part == b {
            assert!(m.channels.len() == 1 && (m.channels[0] - 0.5).abs() < 1e-6, "a mono part has one meter: {}", m.channels.len());
        }
        if m.part == room {
            assert!(m.channels.len() == 2 && m.channels.iter().all(|c| (c - 0.125).abs() < 1e-6), "a stereo bus has two: {}", m.channels.len());
        }
    }
    // A wire's meter: what it carries after its level, per channel its source sends.
    let wire_meter = |s: &Rig, which: &dyn Fn(&Wire) -> bool| {
        let id = s.wires().iter().find(|w| which(w)).map(|w| w.id);
        s.wire_meters().into_iter().find(|m| Some(m.wire) == id)
    };
    let send = wire_meter(&s, &|w| w.part == a && w.send == room).ok_or("no meter for A's send")?;
    assert!(send.channels.len() == 1 && (send.peak - 0.125).abs() < 1e-6, "A's send meters after its level: {}", send.peak);
    let fader = wire_meter(&s, &|w| w.part == room && w.fader).ok_or("no meter for the bus's fader")?;
    assert!(fader.channels.len() == 2 && (fader.peak - 0.125).abs() < 1e-6, "the bus's fader wire meters both channels: {}", fader.channels.len());
    // Pan: A hard left takes it out of the right channel; its send keeps its own image.
    s.set_part_pan(a, -1.0)?;
    s.commit()?;
    let (l, r) = block(&mut s, FRAMES)?;
    assert!(near(l[FRAMES - 1], 0.875) && near(r[FRAMES - 1], 0.5 + 0.125), "A panned left (a live gain, by the block's end): {} {}", l[FRAMES - 1], r[FRAMES - 1]);
    assert_eq!(s.history().0, "A pan", "the pan is an edit");
    s.set_part_pan(a, 0.0)?;
    s.commit()?;
    assert!(s.set_part_pan(a, 2.0).is_err(), "pan beyond -1..1 is refused");
    s.set_part_pan(b, 0.25)?;
    s.commit()?;
    s.set_part_solo(b, true)?;
    s.commit()?;
    let (l, _) = block(&mut s, FRAMES)?;
    assert!(near(l[FRAMES - 1], 0.5 * 0.75), "B soloed: A and its send are silent: {}", l[FRAMES - 1]);
    s.set_part_solo(b, false)?;
    s.set_part_solo(a, true)?;
    s.commit()?;
    let (l, _) = block(&mut s, FRAMES)?;
    assert!(near(l[0], 0.25 + 0.125), "A soloed: the bus it sends to stays, B is silent: {}", l[0]);
    s.set_part_solo(a, false)?;
    s.set_part_solo(room, true)?;
    s.commit()?;
    let (l, _) = block(&mut s, FRAMES)?;
    assert!(near(l[0], 0.25 + 0.125), "the bus soloed: the part feeding it stays: {}", l[0]);
    s.set_part_solo(room, false)?;
    s.set_part_solo(b, true)?;
    s.commit()?;
    blocks(&mut s, FRAMES, 700)?; // the held peak falls by 1% a tick
    let (ma, mb) = (meter(&s, a), meter(&s, b));
    assert!(ma < 1e-3 && (mb - 0.5).abs() < 1e-6, "a silenced part's meter falls to nothing: {ma} {mb}");
    s.set_part_level(b, 0.5, false)?;
    s.commit()?;
    blocks(&mut s, FRAMES, 300)?;
    let mb = meter(&s, b);
    assert!((mb - 0.25).abs() < 1e-6, "the meter follows the fader: {mb}");
    let saved = home.path("mixer");
    s.note(false, 60, 0.0, 0)?;
    block(&mut s, FRAMES)?;
    s.save_performance(&saved)?;
    let mut t = session(FRAMES)?;
    t.load_performance(&saved, false)?;
    assert!(t.parts()[1].solo && !t.parts()[0].solo && t.parts()[1].pan == 0.25, "solo and pan round-trip");
    Ok(())
}

// A part's note limit reaches its input wire, also after saving and opening.
#[test]
fn a_parts_note_limit_rides_on_its_input_wire() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("wiring-limits")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let synth = s.add("synth", &fixture, SYNTH)?;
    let keys = s.add_part("Keys", PartInput::default(), None)?;
    s.insert_into_part(keys, 0, synth, ChainPlace::default())?;
    s.set_part_input(keys, PartInput { max_notes: 4, reserve: 2, priority: 3, ..PartInput::default() })?;
    s.commit()?;
    let zones = wire(&s, GRAPH_INPUT, synth, WireKind::Notes)?.zones;
    assert!(zones.len() == 1 && zones[0].max_notes == 4 && zones[0].low_key == 0 && zones[0].high_key == 127, "the limit rides on a zone passing every note");
    assert_eq!(zones[0].part, keys, "counted for the whole part, across its lanes");
    assert!(zones[0].reserve == 2 && zones[0].priority == 3, "the reserve and priority ride on the zone for the shared budget");
    for bad in [
        PartInput { max_notes: 4, reserve: 5, ..PartInput::default() },
        PartInput { reserve: 129, ..PartInput::default() },
        PartInput { priority: 11, ..PartInput::default() },
        PartInput { max_notes: 129, ..PartInput::default() },
    ] {
        assert!(s.set_part_input(keys, bad.clone()).is_err(), "a reserve past the limit or 128, a priority past 10, or more than 128 notes is refused: {bad:?}");
    }
    let saved = home.path("limits");
    s.save_performance(&saved)?;
    let mut t = session(FRAMES)?;
    t.load_performance(&saved, false)?;
    let first = *t.parts()[0].chain.first().ok_or("the part has no node")?;
    let loaded = wire(&t, GRAPH_INPUT, first, WireKind::Notes)?.zones;
    assert!(t.parts()[0].input.max_notes == 4 && loaded.first().is_some_and(|z| z.max_notes == 4), "the limit round-trips onto the wire");
    assert!(t.parts()[0].input.reserve == 2 && t.parts()[0].input.priority == 3, "the reserve and priority round-trip");
    assert!(loaded.first().is_some_and(|z| z.part == t.parts()[0].id), "and the part's one count");
    s.set_part_input(keys, PartInput::default())?;
    s.commit()?;
    assert!(wire(&s, GRAPH_INPUT, synth, WireKind::Notes)?.zones.is_empty(), "no limit: no zone needed");
    Ok(())
}

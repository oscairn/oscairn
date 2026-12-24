// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! parts.cpp's checks on the Rust Session that no transcript or other test makes: a ports split (a lane for each of an
//! instrument's output ports, with the plugin told which are taken), the taken ports of a wire, a stop ending a note effect's
//! notes, and a solo undone saving the same Performance. Its own test binary: the environment and the data folder are the
//! process's.
mod common;
use common::*;
use oscairn_control::session::{Budget, ChainPlace, DeviceRule, EndpointKind, InputKind, MidiEndpoint, NoteZone, DEVICE_MATCHES, DEVICE_RULE_KINDS, MacroTarget, PartInput, SplitKind, Wire, GRAPH_OUTPUT};

const GAIN: u32 = 7;
const PORTS: &str = "org.oscairn.test.element-ports";
const SYNTH: &str = "org.kick.test.synth";
const MIDI: &str = "org.kick.test.midi";
const EFFECT: &str = "org.kick.test.effect";

fn near(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() < 1e-6
}
/// Two blocks; the last sample of the last, both channels.
fn tail(s: &mut Rig) -> Res<(f32, f32)> {
    block(s, FRAMES)?;
    let (l, r) = block(s, FRAMES)?;
    Ok((l[FRAMES - 1], r[FRAMES - 1]))
}
fn keyless() -> PartInput {
    PartInput { kind: InputKind::None, ..PartInput::default() }
}

#[test]
fn a_wire_takes_an_output_port_from_main() -> Res {
    let Some([audio]) = fixtures(["OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let _home = Home::new("parts-active-outputs")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let inst = s.add("Elements", &audio, PORTS)?;
    let part = s.add_part("Sampler", keyless(), None)?;
    s.insert_into_part(part, 0, inst, ChainPlace::default())?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 7.0), "main alone taken: every element in main: {heard}");
    let wire = Wire { from: inst, from_port: 302, to: GRAPH_OUTPUT, to_port: s.parts()[0].output, ..Wire::default() };
    let id = s.connect_ports(wire)?;
    s.set_mix(id, 0.5, 0.0, false, false)?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 4.0 + 1.0 + 2.0 * 0.5), "a wire takes the B port: its element leaves main for it: {heard}");
    s.disconnect_wire(id)?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 7.0), "the wire gone: back in main: {heard}");
    Ok(())
}

// A ports split (RFC 0011's lane per output port): an instrument's elements to insertion A, insertion B and past both (the
// element-ports fixture: 1 to A, 2 to B, 4 thru, each into main while its port is not active), joined before the fader; the plugin
// told which ports are taken (CLAP audio-ports-activation); solo, meters, refusals, saving and removing the split.
#[test]
fn a_ports_split_gives_each_output_port_its_lane() -> Res {
    let Some([audio, fixture]) = fixtures(["OSCAIRN_TEST_AUDIO", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("parts-ports")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let inst = s.add("Elements", &audio, PORTS)?;
    let (a, b) = (s.add("Insertion A", &fixture, EFFECT)?, s.add("Insertion B", &fixture, EFFECT)?);
    s.set_parameter(a, GAIN, 0.5)?;
    s.set_parameter(b, GAIN, 0.25)?;
    let part = s.add_part("Sampler", keyless(), None)?;
    s.insert_into_part(part, 0, inst, ChainPlace::default())?;
    s.commit()?;
    let (l, r) = tail(&mut s)?;
    assert!(near(l, 7.0) && near(r, 7.0), "only its main port taken: every element in main: {l}");
    // A ports split needs its plugin out of any part, with several outputs.
    assert!(s.add_split(part, 1, ChainPlace::default(), SplitKind::Ports, inst, 0).is_err(), "a plugin in a part's chain is refused");
    let mono = s.add("Mono", &fixture, SYNTH)?;
    assert!(s.add_split(part, 1, ChainPlace::default(), SplitKind::Ports, mono, 0).is_err(), "a plugin with one output is refused");
    s.remove(mono, false)?;
    s.remove_from_part(part, inst)?;
    let split = s.add_split(part, 0, ChainPlace::default(), SplitKind::Ports, inst, 0)?;
    let lanes = |s: &Rig| s.parts()[0].splits[0].lanes.clone();
    let ports: Vec<u32> = lanes(&s).iter().map(|l| l.port).collect();
    assert_eq!(ports, [300, 301, 302], "a lane for each output port, by its ID");
    s.insert_into_part(part, 0, a, ChainPlace { split, lane: 1 })?;
    s.insert_into_part(part, 0, b, ChainPlace { split, lane: 2 })?;
    s.commit()?;
    let (l, r) = tail(&mut s)?;
    assert!(near(l, 4.0 + 0.5 + 2.0 * 0.25) && near(r, 5.0), "A's element through insertion A, B's through B, the rest dry, joined: {l}");
    for _ in 0..100 {
        block(&mut s, FRAMES)?; // past the held peak of main alone, falling
    }
    s.service()?;
    let peak = s.part_meters().iter().find(|m| m.part == part).map_or(0.0, |m| m.peak);
    assert!((peak - 4.0).abs() < 1e-6, "the part's meter: its loudest lane, as for any split: {peak}");
    assert!(s.add_lane(part, split).is_err(), "every port has its lane: no more");
    // The part's own control reaches a parameter of an insertion in one of its lanes.
    let assign = s.add_macro("Assign 1", part)?;
    s.set_macro_targets(assign, &[MacroTarget { node: a, param: GAIN, ..MacroTarget::default() }])?;
    s.set_macro(assign, 0.25)?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 4.0 + 0.25 + 0.5), "a part's control on insertion A's gain: {heard}");
    s.remove_macro(assign)?;
    s.set_parameter(a, GAIN, 0.5)?;
    s.commit()?;
    let mut solo = lanes(&s)[1].clone();
    solo.solo = true;
    s.set_lane(part, split, 1, &solo)?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 0.5), "insertion A's lane soloed: {heard}");
    solo.solo = false;
    s.set_lane(part, split, 1, &solo)?;
    let mut muted = lanes(&s)[2].clone();
    muted.mute = true;
    s.set_lane(part, split, 2, &muted)?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 4.5), "insertion B's lane muted: {heard}");
    muted.mute = false;
    s.set_lane(part, split, 2, &muted)?;
    s.commit()?;
    // Its lane removed, the port is not taken: the plugin plays that element into main again.
    s.remove_lane(part, split, 2)?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 4.0 + 2.0 + 0.5), "insertion B's lane removed: its element back in main: {heard}");
    assert!(s.add_lane(part, split)? == 2 && lanes(&s)[2].port == 302, "added again, a lane for the port without one");
    s.insert_into_part(part, 0, b, ChainPlace { split, lane: 2 })?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 5.0), "and B's element through insertion B again: {heard}");
    let folder = home.path("ports");
    s.save_performance(&folder)?;
    let mut t = session(FRAMES)?;
    t.load_performance(&folder, false)?;
    let loaded = &t.parts()[0];
    let split0 = &loaded.splits[0];
    assert!(
        loaded.splits.len() == 1
            && split0.kind == SplitKind::Ports
            && Some(split0.splitter) == t.node_id("Elements")
            && split0.lanes.len() == 3
            && split0.lanes[2].port == 302
            && Some(split0.lanes[1].chain.clone()) == t.node_id("Insertion A").map(|n| vec![n]),
        "the routing round-trips with the Performance"
    );
    let heard = tail(&mut t)?.0;
    assert!(near(heard, 5.0), "and plays the same: {heard}");
    // Removed, the split leaves its plugin in the chain, then the first lane's.
    s.remove_split(part, split)?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(s.parts()[0].chain == [inst] && near(heard, 7.0), "the split removed: the plugin plays alone, into main: {heard}");
    Ok(())
}

// A stop ends a note effect's notes (a transpose here), released: the part's held key plays through it again after.
#[test]
fn a_stop_ends_the_note_effects_notes() -> Res {
    let Some([fixture, transpose]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_TRANSPOSE"]) else { return Ok(()) };
    let _home = Home::new("parts-stop")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (tr, a, b) = (s.add("transpose", &transpose, "")?, s.add("a", &fixture, SYNTH)?, s.add("b", &fixture, SYNTH)?);
    s.set_parameter(a, GAIN, 0.5)?;
    s.set_parameter(b, GAIN, 0.25)?;
    let arp = s.add_part("Arp", PartInput::default(), None)?;
    s.insert_into_part(arp, 0, tr, ChainPlace::default())?;
    s.insert_into_part(arp, 1, a, ChainPlace::default())?;
    let pad = s.add_part("Pad", PartInput::default(), None)?;
    s.insert_into_part(pad, 0, b, ChainPlace::default())?;
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 0.75), "both parts sound: {heard}");
    s.set_playing(false); // stopped already: the stop still reaches the note effect
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 0.25), "a stop ends the note effect's note, the other part's held key plays on: {heard}");
    s.note(false, 60, 0.0, 0)?;
    block(&mut s, FRAMES)?;
    s.note(true, 62, 1.0, 0)?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 0.75), "and the next key plays through the note effect again: {heard}");
    s.note(false, 62, 0.0, 0)?;
    block(&mut s, FRAMES)?;
    Ok(())
}

// A solo set and undone by the part edits saves the same Performance as before it, and the two play the same.
#[test]
fn a_solo_undone_saves_the_same_performance() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("parts-solo")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (low, high, third) = (s.add("low", &fixture, SYNTH)?, s.add("high", &fixture, SYNTH)?, s.add("third", &fixture, SYNTH)?);
    s.set_parameter(low, GAIN, 0.25)?;
    s.set_parameter(high, GAIN, 0.5)?;
    s.set_parameter(third, GAIN, 0.125)?;
    let (a, b, c) = (s.add_part("A", PartInput::default(), None)?, s.add_part("B", PartInput::default(), None)?, s.add_part("C", PartInput::default(), None)?);
    let room = s.add_part("Room", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
    for (part, node) in [(a, low), (b, high), (c, third)] {
        s.insert_into_part(part, 0, node, ChainPlace::default())?;
    }
    let dry = s.add("dry", &delay, "")?;
    s.set_parameter(dry, 3, 0.0)?;
    s.insert_into_part(room, 0, dry, ChainPlace::default())?;
    s.set_send(a, room, Some(0.5))?;
    s.set_part_pan(b, 0.25)?;
    s.set_part_level(a, 0.75, false)?;
    s.set_part_level(c, 0.5, true)?;
    s.commit()?;
    tail(&mut s)?;
    let (before, after) = (home.path("solo-before"), home.path("solo-after"));
    s.save_performance(&before)?;
    for part in s.parts().to_vec() {
        s.set_part_solo(part.id, true)?;
        s.set_part_level(part.id, part.level, false)?;
        s.commit()?;
        block(&mut s, FRAMES)?;
        s.set_part_solo(part.id, false)?;
        s.set_part_level(part.id, part.level, part.mute)?;
        s.commit()?;
        block(&mut s, FRAMES)?;
    }
    s.save_performance(&after)?;
    let manifest = |dir: &str| -> Res<String> {
        let text = std::fs::read_to_string(std::path::Path::new(dir).join("performance.json")).map_err(|e| e.to_string())?;
        // Without its revision and parent, which each save moves.
        let at = text.find(r#","revision":""#).ok_or("no revision")?;
        let end = text[at..].find(r#"","parent":""#).and_then(|p| text[at + p + 12..].find('"').map(|q| at + p + 12 + q + 1)).ok_or("no parent")?;
        Ok(format!("{}{}", &text[..at], &text[end..]))
    };
    let (m1, m2) = (manifest(&before)?, manifest(&after)?);
    assert_eq!(m1, m2, "a solo undone saves the same Performance");
    let (mut t, mut u) = (session(FRAMES)?, session(FRAMES)?);
    t.load_performance(&before, false)?;
    u.load_performance(&after, false)?;
    for r in [&mut s, &mut t, &mut u] {
        r.note(true, 60, 1.0, 0)?;
    }
    let (mut same, mut live, mut energy) = (true, true, 0.0f64);
    for _ in 0..20 {
        let (x, y, z) = (block(&mut s, FRAMES)?, block(&mut t, FRAMES)?, block(&mut u, FRAMES)?);
        same = same && y == z;
        live = live && x == y;
        energy += y.0.iter().map(|v| f64::from(v.abs())).sum::<f64>();
    }
    assert!(same && energy > 0.0, "and the two play the same");
    assert!(live, "as the Session that saved them");
    Ok(())
}

// How the pedals of two devices reach parts (the MIDI fixture sustains as an instrument does): the panel (the built-in source) and a
// second keyboard, "Upper", which the Piano part alone plays from.
const SUSTAIN_NONE: u8 = 1; // the sustain pedal's two bits: RECEIVE_NAMES' "none"
const SUSTAIN_OWN: u8 = 2;
struct TwoKeyboards {
    s: Rig,
}
impl TwoKeyboards {
    fn new(fixture: &str, upper_from: u8) -> Res<Self> {
        let mut s = session(FRAMES)?;
        s.set_midi_inputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 2, name: "Upper".into(), port: 2 }]);
        let (a, b) = (s.add("a", fixture, MIDI)?, s.add("b", fixture, MIDI)?);
        s.set_parameter(a, GAIN, 0.5)?;
        s.set_parameter(b, GAIN, 0.25)?;
        let rule = |kind: &str, matching: &str, pattern: &str| {
            let mut r = DeviceRule::default();
            r.kind = DEVICE_RULE_KINDS.iter().position(|k| *k == kind).unwrap_or_default();
            r.matching = DEVICE_MATCHES.iter().position(|m| *m == matching).unwrap_or_default();
            r.pattern = pattern.into();
            r
        };
        let from_upper = PartInput { devices: vec![rule("usbNamed", "contains", "Upper")], pedals: upper_from, ..PartInput::default() };
        let upper = s.add_part("Piano", from_upper, None)?;
        s.insert_into_part(upper, 0, a, ChainPlace::default())?;
        let from_panel = PartInput { devices: vec![rule("builtIn", "equals", "")], ..PartInput::default() };
        let lower = s.add_part("Pad", from_panel, None)?;
        s.insert_into_part(lower, 0, b, ChainPlace::default())?;
        s.commit()?;
        Ok(TwoKeyboards { s })
    }
    fn play(&mut self, key: i32, input: &str) -> Res<f32> {
        self.s.note_from(true, key, 1.0, 0, input)?;
        tail(&mut self.s)?;
        self.s.note_from(false, key, 0.0, 0, input)?;
        Ok(tail(&mut self.s)?.0)
    }
    fn settle(&mut self) -> Res<f32> {
        Ok(tail(&mut self.s)?.0)
    }
}

#[test]
fn the_panels_pedal_holds_a_part_playing_from_another_keyboard() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-pedal-other")?;
    place("", 0);
    let mut k = TwoKeyboards::new(&fixture, 0)?;
    k.s.controller(64, 127, 0)?;
    let heard = k.play(60, "Upper")?;
    assert!(near(heard, 0.5), "the panel's pedal holds a part playing only from the second keyboard: {heard}");
    k.s.controller(64, 0, 0)?;
    let heard = k.settle()?;
    assert!(near(heard, 0.0), "and lets it go: {heard}");
    Ok(())
}

#[test]
fn a_part_with_its_own_pedals_only_is_not_held_by_the_panels() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-pedal-own")?;
    place("", 0);
    let mut k = TwoKeyboards::new(&fixture, SUSTAIN_OWN)?;
    k.s.controller(64, 127, 0)?;
    let heard = k.play(60, "Upper")?;
    assert!(near(heard, 0.0), "with its own devices' pedals only, the panel's pedal does not hold it: {heard}");
    k.s.controller_from(64, 127, 0, "Upper")?;
    let heard = k.play(62, "Upper")?;
    assert!(near(heard, 0.5), "the second keyboard's own pedal does: {heard}");
    Ok(())
}

#[test]
fn two_pedals_down_hold_until_both_are_up() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-pedal-two")?;
    place("", 0);
    let mut k = TwoKeyboards::new(&fixture, 0)?;
    k.s.controller(64, 127, 0)?;
    k.s.controller_from(64, 127, 0, "Upper")?;
    let heard = k.play(60, "Upper")?;
    assert!(near(heard, 0.5), "both pedals down: held: {heard}");
    k.s.controller(64, 0, 0)?;
    let heard = k.settle()?;
    assert!(near(heard, 0.5), "one pedal up, the other still down: still held: {heard}");
    k.s.controller_from(64, 0, 0, "Upper")?;
    let heard = k.settle()?;
    assert!(near(heard, 0.0), "both up: released: {heard}");
    Ok(())
}

// The part's receive switch off: its notes end at key-up while the other part holds; and set on a playing part, it takes effect at once.
#[test]
fn a_part_taking_no_sustain_lets_go_at_key_up() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-pedal-none")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (a, b) = (s.add("a", &fixture, MIDI)?, s.add("b", &fixture, MIDI)?);
    s.set_parameter(a, GAIN, 0.5)?;
    s.set_parameter(b, GAIN, 0.25)?;
    let bass = s.add_part("Bass", PartInput { pedals: SUSTAIN_NONE, ..PartInput::default() }, None)?;
    s.insert_into_part(bass, 0, a, ChainPlace::default())?;
    let pad = s.add_part("Pad", PartInput::default(), None)?;
    s.insert_into_part(pad, 0, b, ChainPlace::default())?;
    s.commit()?;
    s.controller(64, 127, 0)?;
    s.note(true, 48, 1.0, 0)?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 0.75), "both parts sound: {heard}");
    s.note(false, 48, 0.0, 0)?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 0.25), "key up with the pedal down: the part taking no sustain lets go, the other holds: {heard}");
    s.controller(64, 0, 0)?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 0.0), "pedal up: both silent: {heard}");
    Ok(())
}

#[test]
fn the_receive_switch_set_on_a_playing_part_takes_effect_at_once() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-pedal-live")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let a = s.add("a", &fixture, MIDI)?;
    s.set_parameter(a, GAIN, 0.5)?;
    let bass = s.add_part("Bass", PartInput::default(), None)?;
    s.insert_into_part(bass, 0, a, ChainPlace::default())?;
    s.commit()?;
    s.note(true, 48, 1.0, 0)?;
    tail(&mut s)?;
    let deaf = PartInput { pedals: SUSTAIN_NONE, ..s.parts()[0].input.clone() };
    s.set_part_input(bass, deaf.clone())?;
    s.commit()?; // as parts.input commits
    s.controller(64, 127, 0)?;
    tail(&mut s)?;
    s.note(false, 48, 0.0, 0)?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 0.0), "set to take no sustain while playing: key up with the pedal down lets go: {heard}");
    s.controller(64, 0, 0)?;
    block(&mut s, FRAMES)?;
    // Set while the pedal is down: the pedal's release still reaches the part, which lets go.
    s.set_part_input(bass, PartInput { pedals: 0, ..deaf.clone() })?;
    s.commit()?;
    block(&mut s, FRAMES)?;
    s.controller(64, 127, 0)?;
    s.note(true, 50, 1.0, 0)?;
    tail(&mut s)?;
    s.set_part_input(bass, deaf)?;
    s.commit()?;
    block(&mut s, FRAMES)?;
    s.note(false, 50, 0.0, 0)?;
    tail(&mut s)?;
    s.controller(64, 0, 0)?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 0.0), "set to take no sustain with the pedal down: its release lets go: {heard}");
    Ok(())
}

// The ports split of the test above with its plugin in a worker, where the engine forwards the taken ports: named once the split is
// made, again after a lane is removed and added, and again to a worker killed and restarted, the routing the same after it.
#[test]
#[cfg(unix)] // killed by a signal
fn a_ports_split_in_a_worker_is_told_its_ports_again_after_a_restart() -> Res {
    let Some([audio, fixture, worker]) = fixtures(["OSCAIRN_TEST_AUDIO", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("parts-ports-worker")?;
    place(&worker, 0);
    let mut s = session(FRAMES)?;
    let inst = s.add("Elements", &audio, PORTS)?;
    let (a, b) = (s.add("Insertion A", &fixture, EFFECT)?, s.add("Insertion B", &fixture, EFFECT)?);
    s.set_parameter(a, GAIN, 0.5)?;
    s.set_parameter(b, GAIN, 0.25)?;
    let part = s.add_part("Sampler", keyless(), None)?;
    let split = s.add_split(part, 0, ChainPlace::default(), SplitKind::Ports, inst, 0)?;
    s.insert_into_part(part, 0, a, ChainPlace { split, lane: 1 })?;
    s.insert_into_part(part, 0, b, ChainPlace { split, lane: 2 })?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 4.0 + 0.5 + 0.5), "in a worker, the ports named: A and B through their lanes, main dry: {heard}");
    s.remove_lane(part, split, 2)?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 4.0 + 2.0 + 0.5), "in a worker, B's lane removed: its element in main: {heard}");
    assert_eq!(s.add_lane(part, split)?, 2, "added again");
    s.insert_into_part(part, 0, b, ChainPlace { split, lane: 2 })?;
    s.commit()?;
    let heard = tail(&mut s)?.0;
    assert!(near(heard, 5.0), "in a worker, B's lane added again: {heard}");
    kill_workers()?;
    // The kill is heard (silence, or the old routing) before the restart is; until it is so, 30 s at most.
    let (mut dipped, mut level) = (false, 5.0f32);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < end && !(dipped && near(level, 5.0)) {
        std::thread::sleep(std::time::Duration::from_millis(10));
        level = block(&mut s, FRAMES)?.0[FRAMES - 1];
        dipped = dipped || !near(level, 5.0);
    }
    assert!(dipped && near(level, 5.0), "the worker restarted, told its ports again: the same routing: {level}");
    Ok(())
}

// The per-part voice budget: under a CPU budget the notes are given up past it, and a part's reserve is kept while the other, with a
// priority, gives up its own (the voice fixture costs 60 us a note).
#[test]
fn a_parts_reserve_is_kept_when_the_budget_runs_out() -> Res {
    let Some([voices]) = fixtures(["OSCAIRN_TEST_VOICES"]) else { return Ok(()) };
    let _home = Home::new("parts-voice-budget")?;
    place("", 0);
    fixture_env("OSCAIRN_FIXTURE_VOICE_US", Some("60"));
    fixture_env("OSCAIRN_LOAD_GUARD", Some("off")); // blocks run as fast as they can, not at a device's pace
    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 0.2, ..Budget::default() })?;
    let (a, b) = (s.add_part("A", PartInput::default(), None)?, s.add_part("B", PartInput::default(), None)?);
    let (na, nb) = (s.add("a", &voices, "org.oscairn.test.voices")?, s.add("b", &voices, "org.oscairn.test.voices")?);
    s.insert_into_part(a, 0, na, ChainPlace::default())?;
    s.insert_into_part(b, 0, nb, ChainPlace::default())?;
    let (first, second) = (NoteZone { channels: 1, ..NoteZone::default() }, NoteZone { channels: 2, ..NoteZone::default() });
    s.set_part_input(a, PartInput { zones: vec![first], priority: 5, ..PartInput::default() })?;
    s.set_part_input(b, PartInput { zones: vec![second], reserve: 4, ..PartInput::default() })?;
    s.commit()?;
    blocks(&mut s, FRAMES, 40)?; // measured at rest
    for channel in [1, 0] {
        for i in 0..6 {
            s.note(true, 60 + i, 1.0, channel)?;
            blocks(&mut s, FRAMES, 2)?;
        }
    }
    blocks(&mut s, FRAMES, 40)?;
    let (mut stolen_a, mut stolen_b) = (0, 0);
    for m in s.part_meters() {
        if m.part == a {
            stolen_a = m.stolen + m.hard_chokes;
        }
        if m.part == b {
            stolen_b = m.stolen + m.hard_chokes;
        }
    }
    s.set_budget(Budget::default())?;
    fixture_env("OSCAIRN_FIXTURE_VOICE_US", None);
    fixture_env("OSCAIRN_LOAD_GUARD", None);
    assert!(stolen_a > 0, "past B's reserve, A gives notes up too: {stolen_a}");
    assert!(stolen_b <= 2, "B, playing six, keeps its reserve of four: {stolen_b}");
    Ok(())
}

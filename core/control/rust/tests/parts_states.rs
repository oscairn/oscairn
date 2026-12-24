// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! parts.cpp's checks of a Performance leaving, a panic and a plugin gone, on the Rust Session: a stuck voice ringing out after a
//! change (30 seconds with no key held, 2 minutes with one, at once on a panic), the panic assigned to a button or played by a
//! controller's group, a plugin that is not here and its state kept, all notes off behind a note effect, and a part's pedals
//! saved with it. Its own test binary: the environment and the data folder are the process's.
mod common;
use common::*;
use oscairn_control::session::{
    Assignment, AssignmentKind, ChainPlace, ControlGroup, ControllerPort, EndpointKind, MacroTarget, MidiEndpoint, PartInput, WireKind, GRAPH_INPUT,
};
use oscairn_control::Session;

const GAIN: u32 = 7;
const SYNTH: &str = "org.kick.test.synth";

fn near(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() < 1e-6
}
/// Two blocks; the first sample of the second.
fn heard(s: &mut Rig) -> Res<f32> {
    block(s, FRAMES)?;
    Ok(block(s, FRAMES)?.0[0])
}
/// A session that knows no plugin folders: a plugin is found only by its path.
fn bare() -> Res<Rig> {
    let mut s = Session::new(48000.0, FRAMES as u32)?;
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}
/// One synth in one part, at `gain`.
fn one_synth(s: &mut Rig, fixture: &str, gain: f64) -> Res<u32> {
    let synth = s.add("synth", fixture, SYNTH)?;
    s.set_parameter(synth, GAIN, gain)?;
    let part = s.add_part("Part", PartInput::default(), None)?;
    s.insert_into_part(part, 0, synth, ChainPlace::default())?;
    s.commit()?;
    Ok(synth)
}
/// Performances `change-a` (gain .25) and `change-b` (.5), as parts.cpp's performanceChange saves them.
fn changes(home: &Home, fixture: &str) -> Res<(String, String)> {
    let mut paths = Vec::new();
    for (name, gain) in [("change-a", 0.25), ("change-b", 0.5)] {
        let mut p = bare()?;
        one_synth(&mut p, fixture, gain)?;
        block(&mut p, FRAMES)?;
        paths.push(home.path(name));
        p.save_performance(&home.path(name))?;
    }
    Ok((paths.remove(0), paths.remove(0)))
}
/// `key` held through the change from A to B, then the two blocks after it; B's sound heard.
fn change(s: &mut Rig, (a, b): &(String, String), key: i32) -> Res<f32> {
    s.load_performance(a, false)?;
    s.note(true, key, 1.0, 0)?;
    heard(s)?;
    s.load_performance(b, false)?;
    heard(s)
}
fn seconds(s: &mut Rig, t: f64) -> Res {
    blocks(s, FRAMES, (48000.0 * t / FRAMES as f64) as usize)
}
/// Blocks until nothing leaves (at most 1.2 s), then one more.
fn ring_out_ends(s: &mut Rig) -> Res<f32> {
    for _ in 0..(48000.0 * 1.2 / FRAMES as f64) as usize {
        if s.leaving().is_empty() {
            break;
        }
        heard(s)?;
    }
    Ok(block(s, FRAMES)?.0[0])
}

// A voice that never ends (a plugin deaf to releases, a release lost on the way) keeps the last Performance ringing: with a key held
// through the change it goes 2 minutes after the change; with every key up, 30 s after; at once on a panic.
#[test]
fn a_stuck_voice_rings_out_for_30_seconds_or_2_minutes_or_until_a_panic() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("states-stuck")?;
    place("", 0);
    fixture_env("KICK_FIXTURE_STUCK", Some("1"));
    let ran = (|| -> Res {
        let both = changes(&home, &fixture)?;
        let mut s = session(FRAMES)?;
        let heard = change(&mut s, &both, 60)?;
        assert!(s.leaving().len() == 1 && near(heard, 0.25), "A's stuck voice rings on: {heard}");
        seconds(&mut s, 60.0)?;
        let heard = block(&mut s, FRAMES)?.0[0];
        assert!(s.leaving().len() == 1 && near(heard, 0.25), "a key held through the change still sounds 60 s after it: {heard}");
        seconds(&mut s, 59.0)?;
        assert_eq!(s.leaving().len(), 1, "and 119 s after");
        let heard = ring_out_ends(&mut s)?;
        assert!(s.leaving().is_empty() && near(heard, 0.0), "gone 2 minutes after the change: {heard}");
        change(&mut s, &both, 61)?;
        s.note(false, 61, 0.0, 0)?;
        let heard = block(&mut s, FRAMES)?.0[0];
        assert!(!s.leaving().is_empty() && near(heard, 0.25), "a released key's stuck voice rings on: {heard}");
        seconds(&mut s, 29.0)?;
        let heard = block(&mut s, FRAMES)?.0[0];
        assert!(!s.leaving().is_empty() && near(heard, 0.25), "still ringing 29 s after the change: {heard}");
        let heard = ring_out_ends(&mut s)?;
        assert!(s.leaving().is_empty() && near(heard, 0.0), "with no key held, gone 30 s after the change: {heard}");
        let heard = change(&mut s, &both, 62)?;
        assert!(s.leaving().len() == 1 && near(heard, 0.25), "a third stuck voice rings on; A took over the silent B it left: {heard}");
        s.all_notes_off();
        let heard = self::heard(&mut s)?;
        assert!(s.leaving().is_empty() && near(heard, 0.0), "a panic ends it at once: {heard}");
        Ok(())
    })();
    fixture_env("KICK_FIXTURE_STUCK", None);
    ran
}

fn pad(s: &mut Rig) -> Res {
    let mut switches = ControlGroup { kind: "buttons".into(), count: 1, switches: true, ..ControlGroup::default() };
    switches.midi.device = "pad".into();
    switches.midi.numbers = vec![20];
    let mut panic = ControlGroup { kind: "buttons".into(), count: 1, panic: true, ..ControlGroup::default() };
    panic.midi.device = "pad".into();
    panic.midi.numbers = vec![21];
    panic.midi.latch = true;
    s.set_controllers(vec![switches, panic], vec![ControllerPort { input: "Pad".into(), device: "pad".into(), port: 1 }])?;
    s.set_midi_inputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 5, name: "Pad".into(), port: 5 }]);
    s.service()
}
fn press(s: &mut Rig, cc: u8, value: u8) {
    s.controller_midi_input().push(5, &[0xB0, cc, value]);
}

// Panic on a hardware button, over the engine's MIDI path with no app on the way: a switch the Performance assigns ends a held note;
// a button whose profile group plays Panic ends a stuck voice ringing out after a change, on every press.
#[test]
fn a_hardware_button_panics() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("states-hardware-panic")?;
    place("", 0);
    {
        let mut s = bare()?;
        one_synth(&mut s, &fixture, 0.5)?;
        let panic = Assignment { kind: AssignmentKind::Panic, ..Assignment::default() };
        assert!(s.assign("knob:1", panic, 0, false).is_err(), "Panic is a button's or footswitch's, not a knob's");
        s.assign("button:1", panic, 0, false)?;
        pad(&mut s)?;
        s.note(true, 60, 1.0, 0)?;
        let heard = self::heard(&mut s)?;
        assert!(near(heard, 0.5), "a held note plays: {heard}");
        press(&mut s, 20, 127);
        let heard = self::heard(&mut s)?;
        assert!(near(heard, 0.0), "a switch assigned Panic ends it: {heard}");
        press(&mut s, 20, 0);
        s.note(true, 62, 1.0, 0)?;
        let heard = self::heard(&mut s)?;
        assert!(near(heard, 0.5), "its release does nothing, and the next note plays: {heard}");
        press(&mut s, 20, 127);
        let heard = self::heard(&mut s)?;
        assert!(near(heard, 0.0), "and the next press ends that too: {heard}");
        press(&mut s, 20, 0);
    }
    fixture_env("KICK_FIXTURE_STUCK", Some("1"));
    let ran = (|| -> Res {
        let both = changes(&home, &fixture)?;
        let mut s = session(FRAMES)?;
        pad(&mut s)?;
        for value in [127, 0] {
            // a latching button: each message is a press
            let heard = change(&mut s, &both, 60)?;
            assert!(!s.leaving().is_empty() && near(heard, 0.25), "a stuck voice rings out after the change: {heard}");
            press(&mut s, 21, value);
            let heard = self::heard(&mut s)?;
            assert!(s.leaving().is_empty() && near(heard, 0.0), "a button whose group plays Panic ends it at once: {heard}");
        }
        Ok(())
    })();
    fixture_env("KICK_FIXTURE_STUCK", None);
    ran
}

// A plugin that is not here: the Performance opens, the plugin silent in its place saying why, its state kept byte for byte through a
// save, and back once it is installed.
#[test]
fn a_plugin_not_here_stays_in_its_place_with_its_state() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("states-unavailable")?;
    place("", 0);
    let gone = home.path("gone");
    {
        let mut p = bare()?;
        let synth = one_synth(&mut p, &fixture, 0.5)?;
        let bright = p.add_macro("Bright", 0)?;
        p.set_macro_targets(bright, &[MacroTarget { node: synth, param: GAIN, ..MacroTarget::default() }])?;
        p.commit()?;
        p.save_performance(&gone)?;
    }
    let read = |folder: &str, file: &str| std::fs::read_to_string(std::path::Path::new(folder).join(file)).map_err(|e| e.to_string());
    let doc = std::path::Path::new(&gone).join("performance.json");
    let original = read(&gone, "performance.json")?;
    let hint = in_json(&std::fs::canonicalize(&fixture).map_err(|e| e.to_string())?.to_string_lossy());
    assert!(original.contains(&hint), "the saved path hint");
    std::fs::write(&doc, original.replacen(&hint, "/nowhere/missing.clap", 1)).map_err(|e| e.to_string())?;
    let mut s = bare()?;
    s.load_performance(&gone, false)?;
    let missing = s.session_status().failures;
    assert!(missing.len() == 1 && missing[0].reason.contains("not here"), "the plugin not here is reported: {}", failures(&s));
    assert!(
        s.parts().len() == 1 && s.parts()[0].chain.len() == 1 && s.macros().len() == 1 && s.macros()[0].targets.len() == 1,
        "its part, chain and control kept"
    );
    s.note(true, 60, 1.0, 0)?;
    let heard = self::heard(&mut s)?;
    assert!(near(heard, 0.0), "silent in its place: {heard}");
    s.note(false, 60, 0.0, 0)?;
    block(&mut s, FRAMES)?;
    let again = home.path("gone-again");
    s.save_performance(&again)?;
    assert!(
        read(&again, "nodes/node-1/snapshot")? == read(&gone, "nodes/node-1/snapshot")? && read(&again, "performance.json")?.contains(SYNTH),
        "saved again with its identity and its state as they were"
    );
    // Installed again (its path back): it plays, with the saved state. A path outside the installed builds is saved as the build's name alone.
    let text = read(&again, "performance.json")?;
    assert!(text.contains(r#""pathHint":"missing.clap""#) && !text.contains("/nowhere/"), "the missing build's name saved, not its path");
    std::fs::write(std::path::Path::new(&again).join("performance.json"), text.replacen("missing.clap", &hint, 1)).map_err(|e| e.to_string())?;
    let mut t = bare()?;
    t.load_performance(&again, false)?;
    assert!(t.session_status().failures.is_empty(), "back, nothing missing: {}", failures(&t));
    t.note(true, 60, 1.0, 0)?;
    let heard = self::heard(&mut t)?;
    assert!(near(heard, 0.5), "and playing with its saved state: {heard}");
    Ok(())
}

// All notes off: a held note stops at the next block, and the next note plays. Behind a note effect holding nothing, a voice its
// synth kept past its release still ends, though the effect has no note left to choke.
#[test]
fn all_notes_off_ends_a_held_or_stuck_note_and_the_next_plays() -> Res {
    let Some([fixture, transpose]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_TRANSPOSE"]) else { return Ok(()) };
    let _home = Home::new("states-all-notes-off")?;
    place("", 0);
    fixture_env("KICK_FIXTURE_STUCK", Some("1"));
    let ran = (|| -> Res {
        let mut s = session(FRAMES)?;
        let tr = s.add("transpose", &transpose, "")?;
        let synth = s.add("synth", &fixture, SYNTH)?;
        s.set_parameter(synth, GAIN, 0.5)?;
        let part = s.add_part("Part", PartInput::default(), None)?;
        s.insert_into_part(part, 0, tr, ChainPlace::default())?;
        s.insert_into_part(part, 1, synth, ChainPlace::default())?;
        s.commit()?;
        s.note(true, 60, 1.0, 0)?;
        block(&mut s, FRAMES)?;
        s.note(false, 60, 0.0, 0)?;
        let heard = self::heard(&mut s)?;
        assert!(near(heard, 0.5), "behind a note effect, the stuck voice sounds on: {heard}");
        s.all_notes_off();
        let heard = self::heard(&mut s)?;
        assert!(near(heard, 0.0), "all notes off behind a note effect: silent: {heard}");
        Ok(())
    })();
    fixture_env("KICK_FIXTURE_STUCK", None);
    ran?;
    let mut s = session(FRAMES)?;
    one_synth(&mut s, &fixture, 0.5)?;
    s.note(true, 60, 1.0, 0)?;
    let heard = self::heard(&mut s)?;
    assert!(near(heard, 0.5), "a held note plays: {heard}");
    s.all_notes_off();
    let heard = self::heard(&mut s)?;
    assert!(near(heard, 0.0), "all notes off: silent: {heard}");
    s.note(true, 62, 1.0, 0)?;
    let heard = self::heard(&mut s)?;
    assert!(near(heard, 0.5), "and the next note plays: {heard}");
    Ok(())
}

// A part's pedals by device: every device's by default, carried on its input wire's zone, in the Performance by name, and only the
// classes not at "all" written. (takesPedal and takesFunction's tables are a unit test in the engine's route.rs.)
#[test]
fn a_parts_pedals_ride_on_a_zone_and_are_saved() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("states-pedals")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let synth = s.add("synth", &fixture, SYNTH)?;
    let keys = s.add_part("Keys", PartInput::default(), None)?;
    s.insert_into_part(keys, 0, synth, ChainPlace::default())?;
    s.commit()?;
    let zones =
        |s: &Rig| s.wires().iter().find(|w| w.from == GRAPH_INPUT && w.to == synth && w.kind == WireKind::Notes).map(|w| w.zones.clone()).ok_or("no wire");
    assert!(s.parts()[0].input.pedals == 0 && zones(&s)?.is_empty(), "a part takes every device's pedals by default");
    let pedals = 1 | 2 << 4; // sustain none, soft own
    s.set_part_input(keys, PartInput { pedals, ..PartInput::default() })?;
    s.commit()?;
    let zones = zones(&s)?;
    assert!(
        zones.len() == 1 && zones[0].pedals == pedals && zones[0].low_key == 0 && zones[0].high_key == 127,
        "the setting rides on a zone passing every note"
    );
    let saved = home.path("pedals");
    s.save_performance(&saved)?;
    let text = std::fs::read_to_string(std::path::Path::new(&saved).join("performance.json")).map_err(|e| e.to_string())?;
    assert!(text.contains(r#""receive":{"sustain":"none","soft":"own"}"#), "saved in the part's input");
    let mut t = session(FRAMES)?;
    t.load_performance(&saved, false)?;
    let node = t.parts()[0].chain[0];
    let wire = t.wires().iter().find(|w| w.from == GRAPH_INPUT && w.to == node && w.kind == WireKind::Notes).cloned().ok_or("no wire")?;
    assert!(t.parts()[0].input.pedals == pedals && wire.zones.first().map(|z| z.pedals) == Some(pedals), "and read back onto the wire");
    Ok(())
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! physical_controls.cpp's roles on the Rust Session: the Basic Synth and the Delay declare theirs through oscairn.ui (the names
//! alone are role_from_name's unit test). The role banks and the controls' transcripts are physical_controls.txt's; the banks' widths
//! and blanks are unit tests of assignments.rs. Aftertouch, breath and switch overrides played and saved are here.
//! Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::session::{
    role_name, Assignment, AssignmentKind, ChainPlace, ControlGroup, ControllerPort, EndpointKind, MidiEndpoint, PartInput, MIDI_MESSAGES,
};

#[test]
fn the_basic_synth_and_the_delay_declare_their_roles() -> Res {
    let Some([synth, delay]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("roles")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (synth, fx) = (s.add("synth", &synth, "")?, s.add("fx", &delay, "")?);
    let keys = s.add_part("Keys", PartInput::default(), None)?;
    s.insert_into_part(keys, 0, synth, ChainPlace::default())?;
    s.insert_into_part(keys, 1, fx, ChainPlace::default())?;
    s.commit()?;
    block(&mut s, FRAMES)?;
    let role = |s: &Rig, node: u32, name: &str| -> Res<&'static str> {
        s.parameters(node)?.iter().find(|p| p.name.to_str() == Ok(name)).map(|p| role_name(p.role)).ok_or_else(|| format!("no {name}"))
    };
    for (node, name, expected) in [
        (synth, "Brightness", "cutoff"),
        (synth, "Level", "level"),
        (synth, "Detune", ""),
        (synth, "Attack", "attack"),
        (synth, "Release", "release"),
        (fx, "Wet", "mix"),
    ] {
        assert_eq!(role(&s, node, name)?, expected, "{name}'s declared role");
    }
    Ok(())
}

fn target(kind: AssignmentKind, id: u32) -> Assignment {
    Assignment { kind, id, ..Assignment::default() }
}

// Aftertouch (channel pressure) and breath (CC 2) are sources like the wheels, passed through or assigned by identity; an assignable
// switch is button:1 whatever other buttons a device has. Assigned, they play (pressure on another channel is not aftertouch), and the
// overrides round-trip with the Performance.
#[test]
fn aftertouch_breath_and_switch_overrides_play_and_are_saved() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("expressive")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (synth, bass) = (s.add("synth", &fixture, "org.kick.test.synth")?, s.add("bass", &fixture, "org.kick.test.synth")?);
    let (keys, lead) = (s.add_part("Keys", PartInput::default(), None)?, s.add_part("Lead", PartInput::default(), None)?);
    s.insert_into_part(keys, 0, synth, ChainPlace::default())?;
    s.insert_into_part(lead, 0, bass, ChainPlace::default())?;
    s.commit()?;
    let control = s.add_macro("Super", 0)?;
    s.add_scene("Verse")?;
    block(&mut s, FRAMES)?;
    let midi = |kind: &str, count: u32, message: &str, numbers: &[u8]| {
        let mut g = ControlGroup { kind: kind.to_owned(), count, ..ControlGroup::default() };
        (g.midi.device, g.midi.numbers) = ("smk".into(), numbers.to_vec());
        g.midi.message = MIDI_MESSAGES.iter().find(|m| m.0 == message).map(|m| m.1).unwrap_or_default();
        g
    };
    let (mut scenes, mut touch, mut breath, mut switches) =
        (midi("buttons", 2, "cc", &[25, 26]), midi("aftertouch", 1, "pressure", &[]), midi("breath", 1, "cc", &[2]), midi("buttons", 2, "cc", &[86, 87]));
    scenes.scenes = true;
    touch.functions = vec!["aftertouch".into()];
    breath.functions = vec!["breath".into()];
    switches.switches = true;
    s.set_controllers(vec![scenes, touch, breath, switches], vec![ControllerPort { input: "SMK".into(), device: "smk".into(), port: 1 }])?;
    s.set_midi_inputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 5, name: "SMK".into(), port: 5 }]);
    s.assign("aftertouch:1", Assignment { kind: AssignmentKind::Parameter, node: synth, param: 7, id: 0 }, 0, false)?;
    s.assign("breath:1", target(AssignmentKind::Control, control), 0, false)?;
    s.assign("button:1", target(AssignmentKind::PartMute, lead), 0, false)?;
    s.set_parameter(synth, 7, 0.0)?;
    s.set_macro(control, 64.0 / 127.0)?;
    s.service()?;
    let play = |s: &mut Rig, bytes: &[u8]| -> Res {
        s.controller_midi_input().push(5, bytes).then_some(()).ok_or("dropped")?;
        s.service()
    };
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    play(&mut s, &[0xD0, 0])?;
    play(&mut s, &[0xD0, 64])?;
    assert!(near(s.parameter(synth, 7)?, 64.0 / 127.0), "channel pressure, two bytes, plays aftertouch's target: {}", s.parameter(synth, 7)?);
    play(&mut s, &[0xD1, 70])?;
    assert!(near(s.parameter(synth, 7)?, 64.0 / 127.0), "pressure on another channel is not it");
    play(&mut s, &[0xB0, 2, 64])?;
    play(&mut s, &[0xB0, 2, 100])?;
    let value = s.macros().iter().find(|m| m.id == control).map_or(f64::NAN, |m| m.value);
    assert!(near(value, 100.0 / 127.0), "CC 2 plays breath's target: {value}");
    play(&mut s, &[0xB0, 86, 127])?;
    assert!(s.parts().iter().find(|p| p.id == lead).is_some_and(|p| p.mute), "switch 1 toggles what it is assigned");
    let saved = home.path("expressive");
    s.save_performance(&saved)?;
    let mut e = session(FRAMES)?;
    e.load_performance(&saved, false)?;
    let found = e.assignments().iter().filter(|a| ["aftertouch:1", "breath:1", "button:1"].contains(&a.control.as_str())).count();
    assert_eq!(found, 3, "aftertouch, breath and switch overrides round-trip with the Performance");
    Ok(())
}

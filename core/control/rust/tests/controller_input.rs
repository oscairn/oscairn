// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing, clippy::unwrap_used)]
//! controller_input.cpp's checks the unit tests do not make: list navigation's totals, a device with only
//! wheels, identical controllers (RFC 0024), and the box law's tables played by a controller. The control thread maps a
//! controller's message here (the C++ mapped it in the audio thread), so each is heard after a service tick.
//! Its own test binary: the environment and the data folder are the process's.
mod common;
use common::*;
use oscairn_control::session::{
    Assignment, AssignmentKind, ControlGroup, ControlInput, ControlInputKind, ControlView, ControllerPort, EndpointKind, MidiEndpoint, Navigation, NavigationAction,
};
use oscairn_control::session::{ChainPlace, Curve, MacroTarget, PartInput, TargetKind};

const SMK: u8 = 5;
const AGAIN: u8 = 7; // the second input of the same name
const NAME: &str = "SMK-37 Elite -Master";

fn group(kind: &str, count: u32, numbers: &[u8]) -> ControlGroup {
    let mut g = ControlGroup { kind: kind.to_owned(), count, ..ControlGroup::default() };
    g.midi.device = "smk".into();
    g.midi.numbers = numbers.to_vec();
    g
}
fn cc(s: &mut Rig, number: u8, value: u8, source: u8) {
    s.controller_midi_input().push(source, &[0xB0, number, value]);
}
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-5
}
/// The left channel's first sample of a block, after the control thread's tick.
fn heard(s: &mut Rig) -> Res<f64> {
    block(s, FRAMES).map(|(l, _)| f64::from(l[FRAMES - 1]))
}
fn inputs(s: &mut Rig, names: &[(&str, u8)]) {
    let list = names.iter().map(|(n, source)| MidiEndpoint { kind: EndpointKind::Usb, source: *source, name: (*n).into(), port: u32::from(*source) }).collect();
    s.set_midi_inputs(list);
}

// A device's list navigation (its panel map's `navigate`): a control with one that plays nothing is counted for the apps, a move by
// its steps; one that plays what it is assigned plays it, unless the screen shows lists, when it navigates and plays nothing.
#[test]
fn navigation_totals() -> Res {
    let _home = Home::new("controller-navigation")?;
    let mut s = session(FRAMES)?;
    s.add_part("A", PartInput::default(), None)?;
    s.commit()?;
    s.set_controllers(vec![group("buttons", 2, &[68, 69])], Vec::new())?;
    s.service()?;
    let total = |s: &Rig, key: &str| s.controller_state().navigation.get(key).copied().unwrap_or(0);
    let rel = ControlInput { kind: ControlInputKind::Relative, value: 0.01 };
    let press = ControlInput { kind: ControlInputKind::Switch, value: 1.0 };
    let mv = Navigation { steps: 3, ..Navigation::default() };
    let pane1 = Navigation { pane: 1, steps: -2, ..Navigation::default() };
    let confirm = Navigation { action: NavigationAction::Confirm, pane: 1, ..Navigation::default() };
    assert!(!s.controller_control_with_navigation("dial", rel, mv) && total(&s, "move") == 3, "a control that plays nothing navigates: a move by 3");
    s.controller_control_with_navigation("dial", rel, mv);
    s.controller_control_with_navigation("dial", rel, pane1);
    assert!(total(&s, "move") == 6 && total(&s, "move:1") == -2, "totals, the pane's kept apart and negative steps summed");
    s.controller_control_with_navigation("ok", press, confirm);
    s.controller_control_with_navigation("ok", press, confirm);
    assert!(total(&s, "confirm:1") == 2 && total(&s, "cancel") == 0, "a confirm counts a press");
    let off = ControlInput { value: 0.0, ..press };
    assert!(total(&s, "release") == 0, "still down");
    s.controller_control("other", off);
    s.controller_control("ok", off);
    s.controller_control("ok", off);
    assert!(total(&s, "release") == 1, "the control that confirmed let go, once");
    let step = Navigation { action: NavigationAction::Step, steps: -1, ..Navigation::default() };
    s.controller_control_with_navigation("dec", press, step);
    s.controller_control_with_navigation("dec", press, step);
    assert!(total(&s, "step") == -2 && total(&s, "move") == 6, "a step is its own total, its steps summed, apart from the moves");
    s.controller_control_with_navigation("switch", press, Navigation { action: NavigationAction::Apps, steps: 5, ..Navigation::default() });
    assert!(total(&s, "apps") == 1, "the app switcher's button counts its presses");
    let five = Navigation { action: NavigationAction::Number, pane: 5, ..Navigation::default() };
    s.controller_control_with_navigation("bank", press, Navigation { action: NavigationAction::Bank, ..Navigation::default() });
    s.controller_control_with_navigation("tone5", press, five);
    s.controller_control_with_navigation("tone5", press, five);
    assert!(total(&s, "bank") == 1 && total(&s, "number:5") == 2 && total(&s, "cancel") == 0, "BANK and a numbered button count presses, by number");
    // zoneSelect defaults ON; turn it OFF so button:101 plays its assignment.
    s.controller_control("zoneSelect", press);
    assert!(
        s.controller_control_with_navigation("button:101", press, mv) && total(&s, "move") == 6 && s.controller_state().touched == "button:101",
        "a control that plays what it is assigned plays it and does not navigate"
    );
    s.set_control_view(ControlView { lists: Some(true), ..ControlView::default() })?;
    assert!(
        !s.controller_control_with_navigation("button:101", press, mv) && total(&s, "move") == 9 && s.controller_state().touches == 1,
        "with the screen showing lists it navigates and plays nothing"
    );
    s.set_control_view(ControlView { lists: Some(false), ..ControlView::default() })?;
    assert!(s.controller_control_with_navigation("button:101", press, mv) && total(&s, "move") == 9, "and plays again when it shows none");
    Ok(())
}

// A device with only a pitch wheel and a mod wheel (no rest, no lever) plays them as it always did: the position is the value, no
// dead zone, the middle is a bend of 8192 and the ends 0 and 16383; CC 1 follows the other.
#[test]
fn lone_wheels_play_their_positions() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("controller-wheels")?;
    place("", 0);
    fixture_env("KICK_FIXTURE_WHEELS", Some("1"));
    fixture_env("KICK_FIXTURE_PREFER_CLAP", None);
    let mut s = session(FRAMES)?;
    let synth = s.add("synth", &fixture, "org.kick.test.midi")?;
    let part = s.add_part("Part", PartInput::default(), None)?;
    s.insert_into_part(part, 0, synth, ChainPlace::default())?;
    s.commit()?;
    let (mut pitch, mut modulation) = (group("wheels", 1, &[]), group("wheels", 1, &[]));
    pitch.functions = vec!["pitchBend".into()];
    modulation.functions = vec!["modulation".into()];
    s.set_controllers(vec![pitch, modulation], Vec::new())?;
    s.service()?;
    let abs = |value: f64| ControlInput { kind: ControlInputKind::Absolute, value };
    let sound = |s: &mut Rig| -> Res<(i64, i64)> {
        block(s, FRAMES)?;
        let (l, r) = block(s, FRAMES)?;
        Ok(((f64::from(l[FRAMES - 1]) * 16383.0).round() as i64, (f64::from(r[FRAMES - 1]) * 127.0).round() as i64))
    };
    s.controller_control("wheel:1", abs(0.0));
    assert_eq!(sound(&mut s)?.0, 0, "a lone pitch wheel at 0 is a bend of 0");
    s.controller_control("wheel:1", abs(0.5));
    assert_eq!(sound(&mut s)?.0, 8192, "at 0.5 8192");
    s.controller_control("wheel:1", abs(0.5025));
    assert_eq!(sound(&mut s)?.0, 8232, "with no rest there is no dead zone");
    s.controller_control("wheel:1", abs(1.0));
    assert_eq!(sound(&mut s)?.0, 16383, "at 1 16383");
    s.controller_control("wheel:2", abs(0.5));
    assert_eq!(sound(&mut s)?.1, 64, "a lone mod wheel is CC 1");
    assert_eq!(s.controller_state().touched, "wheel:2", "the control moved last is wheel:2");
    fixture_env("KICK_FIXTURE_WHEELS", None);
    Ok(())
}

// Identical controllers (RFC 0024): two inputs with one name are both the controller's port and both play; set to another channel, the
// second is a profile of its own, with controls of its own (numbered on) and so assignments of its own.
#[test]
fn identical_controllers_play_together_or_apart() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("controller-identical")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (a, b) = (s.add("a", &fixture, "org.kick.test.synth")?, s.add("b", &fixture, "org.kick.test.synth")?);
    s.set_parameter(a, 7, 0.5)?;
    s.set_parameter(b, 7, 0.25)?;
    let (pa, pb) = (s.add_part("A", PartInput::default(), None)?, s.add_part("B", PartInput::default(), None)?);
    s.insert_into_part(pa, 0, a, ChainPlace::default())?;
    s.insert_into_part(pb, 0, b, ChainPlace::default())?;
    s.commit()?;
    let first = group("faders", 2, &[68, 69]);
    let mut second = first.clone();
    second.midi.device = "smk-2".into();
    second.midi.channel = 2;
    inputs(&mut s, &[(NAME, SMK), (NAME, AGAIN)]);
    // One channel: one device, both inputs playing the same controls.
    let port = |device: &str| ControllerPort { input: NAME.into(), device: device.into(), port: 1 };
    s.set_controllers(vec![first.clone()], vec![port("smk")])?;
    s.service()?;
    s.note(true, 60, 1.0, 0)?;
    heard(&mut s)?;
    cc(&mut s, 68, 127, SMK);
    cc(&mut s, 68, 64, SMK);
    let level = heard(&mut s)?;
    assert!(near(level, 0.5 * 64.0 / 127.0 + 0.25), "the first input's fader moves A: {level}");
    cc(&mut s, 68, 32, AGAIN);
    let level = heard(&mut s)?;
    assert!(near(level, 0.5 * 32.0 / 127.0 + 0.25) && s.controller_state().touched == "fader:1", "the second input of that name moves the same fader: {level}");
    // Two channels: two profiles chosen for the name, the second's faders numbered on.
    s.set_controllers(vec![first, second], vec![port("smk"), ControllerPort { port: 1, ..port("smk-2") }])?;
    s.assign("fader:3", Assignment { kind: AssignmentKind::PartLevel, node: 0, param: 0, id: pb }, 0, false)?;
    s.service()?;
    s.controller_midi_input().push(AGAIN, &[0xB1, 68, 0]); // B is at 1: picked up only at its value
    s.controller_midi_input().push(AGAIN, &[0xB1, 68, 127]);
    s.controller_midi_input().push(AGAIN, &[0xB1, 68, 64]);
    let level = heard(&mut s)?;
    assert!(
        near(level, 0.5 * 32.0 / 127.0 + 0.25 * 64.0 / 127.0) && s.controller_state().touched == "fader:3",
        "on channel 2, the second device's fader is its own control, with its own assignment: B: {level} {}",
        s.controller_state().touched
    );
    cc(&mut s, 68, 32, AGAIN);
    let level = heard(&mut s)?;
    assert!(near(level, 0.5 * 32.0 / 127.0 + 0.25 * 64.0 / 127.0), "and on channel 1 the first's still plays A, from either input: {level}");
    Ok(())
}

// The box law's tables played by a controller (c = s(v) / 1024: 8 v up to 64, then 512 + (v - 64) 512 / 63): a wheel's linear table
// on an effect, a second bipolar box summing, the sum clamped, a stepped rotary switch at half its swing, a continuous wheel between two
// points, and the table written and read back whole.
#[test]
fn a_controllers_table_curves() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("controller-tables")?;
    place("", 0);
    let linear: Vec<f64> = (0..128).map(|v| (if v <= 64 { 8.0 * f64::from(v) } else { 512.0 + f64::from(v - 64) * 512.0 / 63.0 }) / 1024.0).collect();
    let falling: Vec<f64> = linear.iter().map(|c| -c).collect();
    {
        let mut t = MacroTarget { curve: Curve::Table, points: linear.clone(), ..MacroTarget::default() };
        assert!(t.valid_curve() && t.shape(0.0) == 0.0 && t.shape(1.0) == 1.0 && near(t.shape(64.0 / 127.0), 0.5) && near(t.shape(100.0 / 127.0), linear[100]), "128 points: one per 7-bit value, the ends exact");
        assert!(near(t.shape(64.5 / 127.0), (linear[64] + linear[65]) / 2.0), "a 14-bit value between two points is between them, linearly");
        t.points = vec![0.0, 1.0, 0.25];
        assert!(t.shape(0.25) == 0.5 && t.shape(0.5) == 1.0 && t.shape(0.75) == 0.625 && t.shape(1.0) == 0.25, "fewer points spread evenly over 0..1");
        (t.points, t.start, t.end) = (falling.clone(), 0.5, 1.0);
        assert!(t.shape(1.0) == -1.0 && t.point(1.0) == 0.0 && near(t.point(64.0 / 127.0), 0.25), "a falling curve takes the target below its start");
        for bad in [vec![], vec![0.5], vec![0.0; 129], vec![0.0, 1.5], vec![-1.01, 0.0], vec![0.0, f64::NAN]] {
            t.points = bad.clone();
            assert!(!t.valid_curve(), "a table of {} points out of range is refused", bad.len());
        }
    }
    let box_of = |node: u32, param: u32| MacroTarget {
        kind: TargetKind::Parameter, node, param, relative: true, curve: Curve::Table, points: linear.clone(), start: 0.5, end: 1.0, ..MacroTarget::default()
    };
    let (pedal, saved) = {
        let mut s = session(FRAMES)?;
        let (synth, fx, speed) = (s.add("synth", &fixture, "org.kick.test.synth")?, s.add("fx", &fixture, "org.kick.test.effect")?, s.add("speed", &fixture, "org.kick.test.stepped")?);
        for (node, param, v) in [(synth, 7, 0.5), (fx, 7, 0.1), (speed, 7, 0.0), (speed, 8, 0.0)] {
            s.set_parameter(node, param, v)?; // the switch's own plugin silent
        }
        let organ = s.add_part("Organ", PartInput::default(), None)?;
        s.insert_into_part(organ, 0, synth, ChainPlace::default())?;
        s.insert_into_part(organ, 1, fx, ChainPlace::default())?;
        let rotary = s.add_part("Rotary", PartInput::default(), None)?;
        s.insert_into_part(rotary, 0, speed, ChainPlace::default())?;
        s.commit()?;
        // The organ's mod wheel: unipolar, ratio +32 (swing .5), the linear table.
        let wheel = s.add_macro("Mod Wheel", organ)?;
        s.set_macro_targets(wheel, &[box_of(fx, 7)])?;
        // A second box on the same parameter: bipolar, ratio +32 (nothing at c = 512, a quarter either way).
        let pedal = s.add_macro("Foot", organ)?;
        s.set_macro_targets(pedal, &[MacroTarget { start: 0.25, end: 0.75, ..box_of(fx, 7) }])?;
        // The rotary's speed switch: unipolar, ratio +64 (swing 1), stepped 0/1.
        let lever = s.add_macro("Speed", rotary)?;
        s.set_macro_targets(lever, &[MacroTarget { end: 1.5, ..box_of(speed, 8) }])?;
        let control = |id| Assignment { kind: AssignmentKind::Control, node: 0, param: 0, id };
        s.assign("wheel:2", control(wheel), organ, false)?;
        s.assign("wheel:2", control(lever), rotary, false)?;
        assert!(s.set_macro_targets(wheel, &[MacroTarget { end: 3.01, ..box_of(fx, 7) }]).is_err(), "a range past -2..3 is refused");
        assert!(s.set_macro_targets(wheel, &[MacroTarget { points: vec![0.0, 2.0], ..box_of(fx, 7) }]).is_err(), "a table past -1..1 is refused");
        let folder = home.path("organ");
        s.save_performance(&folder)?;
        (pedal, folder)
    };
    // The file as a converter writes it: the table read back whole.
    let text = std::fs::read_to_string(std::path::Path::new(&saved).join("performance.json")).map_err(|e| e.to_string())?;
    assert!(text.contains(r#""curve":{"kind":"table","points":[0,0.0078125,"#), "the table is written as its points");

    let mut s = session(FRAMES)?;
    s.load_performance(&saved, false)?;
    let (fx, speed) = (node(&s, "fx")?, node(&s, "speed")?);
    // wheel:2, the modulation wheel: the pitch wheel's group first, as on the keyboards.
    let (mut pitch, mut modulation) = (group("wheels", 1, &[3]), group("wheels", 1, &[1]));
    pitch.functions = vec!["pitchBend".into()];
    modulation.functions = vec!["modulation".into()];
    s.set_controllers(vec![pitch, modulation], vec![ControllerPort { input: NAME.into(), device: "smk".into(), port: 1 }])?;
    inputs(&mut s, &[(NAME, SMK)]);
    s.service()?;
    block(&mut s, FRAMES)?;
    s.service()?;
    s.note(true, 60, 1.0, 0)?;
    heard(&mut s)?;
    heard(&mut s)?;
    s.set_macro(pedal, 64.0 / 127.0)?; // the bipolar box at c = 512 adds nothing
    s.service()?;
    let level = heard(&mut s)?;
    assert!(near(s.parameter(fx, 7)?, 0.1) && near(level, 0.5 * 0.1), "loaded: the effect at its base, the boxes at rest: {} {level}", s.parameter(fx, 7)?);
    for v in [0u8, 40, 64, 100, 127] {
        cc(&mut s, 1, v, SMK);
        s.service()?;
        let gain = 0.1 + 0.5 * linear[usize::from(v)];
        let level = heard(&mut s)?;
        assert!(near(level, 0.5 * gain), "the wheel's box on the effect heard at {v}: {level}");
        assert!(near(s.parameter(fx, 7)?, gain), "and the model's at {v}: {}", s.parameter(fx, 7)?);
        assert_eq!(s.parameter(speed, 8)?, if v >= 64 { 1.0 } else { 0.0 }, "the rotary switches at half its box's swing, at {v}");
    }
    // Two boxes summing: the bipolar one at its top adds a quarter.
    s.set_macro(pedal, 1.0)?;
    s.service()?;
    assert!(near(s.parameter(fx, 7)?, 0.1 + 0.5 + 0.25), "two boxes on one destination add: {}", s.parameter(fx, 7)?);
    // And clamping: both down, the sum below the range.
    cc(&mut s, 1, 0, SMK);
    s.set_macro(pedal, 0.0)?;
    s.service()?;
    assert!(near(s.parameter(fx, 7)?, 0.0), "the sum clamped to the range: {}", s.parameter(fx, 7)?);
    // A continuous source (the built-in wheel, 0..1) between two points.
    s.set_macro(pedal, 64.0 / 127.0)?;
    let (mut built_in_pitch, mut built_in) = (ControlGroup { kind: "wheels".into(), count: 1, ..ControlGroup::default() }, ControlGroup { kind: "wheels".into(), count: 1, ..ControlGroup::default() });
    built_in_pitch.functions = vec!["pitchBend".into()];
    built_in.functions = vec!["modulation".into()];
    s.set_controllers(vec![built_in_pitch, built_in], Vec::new())?;
    s.service()?;
    let abs = |value: f64| ControlInput { kind: ControlInputKind::Absolute, value };
    s.controller_control("wheel:2", abs(0.0)); // picked up where the control is
    s.controller_control("wheel:2", abs(100.5 / 127.0));
    block(&mut s, FRAMES)?;
    s.service()?;
    assert!(near(s.parameter(fx, 7)?, 0.1 + 0.5 * (linear[100] + linear[101]) / 2.0), "a continuous wheel between two points: {}", s.parameter(fx, 7)?);

    // Bad tables in the file are refused.
    let at = text.find(r#""points":["#).ok_or("no points")? + 10;
    let close = text[at..].find(']').ok_or("no end")? + at;
    for (what, edited) in [
        ("a value past 1", format!("{}1.5,{}", &text[..at], &text[at..])),
        ("129 points", format!("{}0,{}", &text[..at], &text[at..])),
        ("one point", format!("{}0{}", &text[..at], &text[close..])),
        ("a string", format!("{}\"a\",{}", &text[..at], &text[at..])),
    ] {
        let bad = home.path("bad");
        let _ = std::fs::remove_dir_all(&bad);
        let status = std::process::Command::new("cp").args(["-R", &saved, &bad]).status().map_err(|e| e.to_string())?;
        assert!(status.success());
        std::fs::write(std::path::Path::new(&bad).join("performance.json"), edited).map_err(|e| e.to_string())?;
        assert!(session(FRAMES)?.load_performance(&bad, false).is_err(), "a file's table with {what} is refused");
    }
    Ok(())
}

// #897: a knob that has yet to reach its target's value is the control moved last from its first move, so a screen can show where
// it waits; it still plays nothing (the panel's list navigation has the move) until it picks the value up.
#[test]
fn a_knob_moved_before_it_picks_up_is_the_control_moved_last() -> Res {
    let _home = Home::new("controller-held-back")?;
    let mut s = session(FRAMES)?;
    let id = s.add_part("A", PartInput::default(), None)?; // its level is 1
    s.commit()?;
    inputs(&mut s, &[(NAME, SMK)]);
    s.set_controllers(vec![group("knobs", 2, &[20, 21])], vec![ControllerPort { input: NAME.into(), device: "smk".into(), port: 1 }])?;
    s.assign("knob:1", Assignment { kind: AssignmentKind::PartLevel, node: 0, param: 0, id }, 0, false)?;
    s.service()?;
    let value = |s: &Rig| s.parts().iter().find(|p| p.id == id).map(|p| p.level);
    let mut touches = s.controller_state().touches;
    for (by_midi, at) in [(true, 10u8), (true, 20), (false, 30)] {
        if by_midi {
            cc(&mut s, 20, at, SMK);
            s.take_controller_midi();
        } else {
            assert!(!s.controller_control("knob:1", ControlInput { kind: ControlInputKind::Absolute, value: f64::from(at) / 127.0 }), "it played nothing");
        }
        s.service()?;
        let state = s.controller_state();
        assert_eq!((state.touched.as_str(), state.touches), ("knob:1", touches + 1), "moved to {at}");
        assert!(state.waiting.iter().any(|w| w.control == "knob:1" && w.target.id == id && near(w.position, f64::from(at) / 127.0)));
        assert_eq!(value(&s), Some(1.0), "the level stays where it was");
        touches = state.touches;
    }
    cc(&mut s, 20, 127, SMK); // at the value: picked up
    s.take_controller_midi();
    s.service()?;
    let state = s.controller_state();
    assert_eq!((state.touches, state.waiting.len()), (touches + 1, 0));
    cc(&mut s, 20, 64, SMK);
    s.take_controller_midi();
    s.service()?;
    assert!(value(&s).is_some_and(|v| near(v, 64.0 / 127.0)), "and it plays from then on");
    Ok(())
}

// A controller no profile describes (#889): its control changes are controls by channel and number. One moved is the control moved
// last, for Learn; assigned, it plays, a fader by its position once picked up and a button by its presses; both are saved, and play
// from any input with no profile. An input with a profile, or one left out, has none, and channel mode messages are no controls.
#[test]
fn an_unprofiled_controllers_controls_are_learned_and_saved() -> Res {
    let home = Home::new("controller-unprofiled")?;
    place("", 0);
    let saved = home.path("learned");
    let target = |kind, id| Assignment { kind, node: 0, param: 0, id };
    let send = |s: &mut Rig, source: u8, bytes: [u8; 3]| -> Res {
        s.controller_midi_input().push(source, &bytes);
        s.service()
    };
    let part = |s: &Rig, id: u32| s.parts().iter().find(|p| p.id == id).map(|p| (p.level, p.mute)).ok_or("no such part");
    let moved = |s: &Rig| (s.controller_state().touched, s.controller_state().touches);
    let (a, scene) = {
        let mut s = session(FRAMES)?;
        let a = s.add_part("A", PartInput::default(), None)?;
        s.commit()?;
        let (first, second) = (s.add_scene("Verse")?, s.add_scene("Chorus")?);
        s.select_scene(first)?;
        inputs(&mut s, &[("Box", 3), (NAME, SMK), ("Left out", 9)]);
        s.set_controllers(vec![group("faders", 1, &[20])], vec![ControllerPort { input: NAME.into(), device: "smk".into(), port: 1 }])?;
        s.ignore_midi_inputs(vec!["Left out".into()]);
        s.service()?;
        for (source, bytes) in [(SMK, [0xB1, 74, 1]), (9, [0xB1, 74, 1]), (4, [0xB1, 74, 1]), (3, [0xB1, 120, 0]), (3, [0x91, 74, 1])] {
            send(&mut s, source, bytes)?;
        }
        assert_eq!(moved(&s), (String::new(), 0), "a profile's input, one left out, one not there, a channel mode message and a note are none");
        send(&mut s, 3, [0xB1, 74, 1])?;
        assert_eq!(moved(&s), ("cc:2:74".into(), 1), "channel 2's controller 74, though it plays nothing yet");
        assert!(s.control_states(0).iter().all(|c| !c.control.starts_with("cc:")), "only the device's controls are listed until it is assigned");
        s.assign("cc:2:74", target(AssignmentKind::PartLevel, a), 0, false)?;
        s.assign("cc:2:30", target(AssignmentKind::PartMute, a), 0, false)?;
        s.assign("cc:2:31", target(AssignmentKind::Scene, second), 0, false)?;
        assert!(s.assign("cc:2:120", target(AssignmentKind::PartLevel, a), 0, false).is_err(), "no such control");
        s.service()?;
        let listed: Vec<_> = s.control_states(0).iter().map(|c| (c.control.clone(), c.status)).collect();
        assert_eq!(listed[1..], [("cc:2:30".to_owned(), "custom"), ("cc:2:31".to_owned(), "custom"), ("cc:2:74".to_owned(), "custom")], "after the device's own");
        send(&mut s, 3, [0xB1, 74, 64])?;
        assert!(part(&s, a)?.0 == 1.0 && moved(&s) == ("cc:2:74".into(), 2), "below the part's level: moved, not yet picked up");
        send(&mut s, 3, [0xB1, 74, 127])?;
        send(&mut s, 3, [0xB1, 74, 64])?;
        assert!(near(part(&s, a)?.0, 64.0 / 127.0), "picked up, it plays: {}", part(&s, a)?.0);
        send(&mut s, 3, [0xB0, 74, 10])?;
        assert!(near(part(&s, a)?.0, 64.0 / 127.0) && moved(&s).0 == "cc:1:74", "the same number on another channel is another control");
        for (value, mute, why) in [(127, true, "a press mutes"), (100, true, "still down"), (0, true, "let go"), (127, false, "the next press unmutes")] {
            send(&mut s, 3, [0xB1, 30, value])?;
            assert_eq!(part(&s, a)?.1, mute, "{why}");
        }
        s.latch("cc:2:30", false)?;
        s.service()?;
        for (value, mute) in [(0, false), (127, true), (0, false)] {
            send(&mut s, 3, [0xB1, 30, value])?;
            assert_eq!(part(&s, a)?.1, mute, "momentary: muted only while held ({value})");
        }
        send(&mut s, 3, [0xB1, 31, 127])?;
        assert_eq!(s.selected_scene(), second, "a press selects the scene");
        s.select_scene(first)?;
        s.service()?;
        send(&mut s, 3, [0xB1, 31, 0])?;
        assert_eq!(s.selected_scene(), first, "and letting go does not");
        s.save_performance(&saved)?;
        (a, second)
    };
    let mut s = session(FRAMES)?;
    s.load_performance(&saved, false)?;
    let kept: Vec<_> = s.assignments().iter().map(|o| (o.control.clone(), o.target)).collect();
    let expected = [("cc:2:74", AssignmentKind::PartLevel, a), ("cc:2:30", AssignmentKind::PartMute, a), ("cc:2:31", AssignmentKind::Scene, scene)];
    assert_eq!(kept, expected.map(|(c, kind, id)| (c.to_owned(), target(kind, id))));
    assert_eq!(s.momentary(), ["cc:2:30"]);
    // Another computer names the controller's port differently.
    inputs(&mut s, &[("Box MIDI 1", 8)]);
    s.service()?;
    for value in [0, 127, 32] {
        send(&mut s, 8, [0xB1, 74, value])?;
    }
    assert!(near(part(&s, a)?.0, 32.0 / 127.0), "it plays from any input no profile describes: {}", part(&s, a)?.0);
    s.reset_control("cc:2:74")?;
    s.service()?;
    send(&mut s, 8, [0xB1, 74, 127])?;
    assert!(near(part(&s, a)?.0, 32.0 / 127.0), "back to its default, it plays nothing");
    // The system-wide scene select takes one too.
    s.set_scene_select("cc:2:75")?;
    s.service()?;
    send(&mut s, 8, [0xB1, 75, 127])?;
    assert_eq!(s.selected_scene(), scene, "its position picks the last scene");
    send(&mut s, 8, [0xB1, 75, 0])?;
    assert_ne!(s.selected_scene(), scene, "and the first");
    Ok(())
}

// #929: an encoder on a stepped parameter moves it a whole step a detent: right turns a toggle On (a small turn truncated to
// Off before), left turns it Off, and a choice steps through every option to its end and back, a fast turn several at once.
#[test]
fn an_encoder_steps_a_stepped_parameter() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("controller-stepped")?;
    let mut s = session(FRAMES)?;
    let node = s.add("stepped", &fixture, "org.kick.test.stepped")?;
    let part = s.add_part("A", PartInput::default(), None)?;
    s.insert_into_part(part, 0, node, ChainPlace::default())?;
    s.commit()?;
    for (param, v) in [(7, 0.0), (8, 0.0), (9, 0.0)] {
        s.set_parameter(node, param, v)?;
    }
    s.set_controllers(vec![ControlGroup { kind: "knobs".into(), count: 2, ..ControlGroup::default() }], Vec::new())?;
    for (control, param) in [("knob:1", 8), ("knob:2", 9)] {
        s.assign(control, Assignment { kind: AssignmentKind::Parameter, node, param, id: 0 }, 0, false)?;
    }
    s.service()?;
    let turn = |s: &mut Rig, control: &str, detents: f64, param: u32| -> Res<f64> {
        assert!(s.controller_control(control, ControlInput { kind: ControlInputKind::Relative, value: detents / 127.0 }), "{control} played");
        block(s, FRAMES)?;
        s.service()?;
        s.parameter(node, param)
    };
    assert_eq!(turn(&mut s, "knob:1", 1.0, 8)?, 1.0, "right: the toggle On");
    assert_eq!(turn(&mut s, "knob:1", 1.0, 8)?, 1.0, "right again: still On");
    assert_eq!(turn(&mut s, "knob:1", -1.0, 8)?, 0.0, "left: Off");
    assert_eq!(turn(&mut s, "knob:1", 0.25, 8)?, 1.0, "a turn under a detent still a step");
    let mut seen = Vec::new();
    for _ in 0..5 {
        seen.push(turn(&mut s, "knob:2", 1.0, 9)?);
    }
    assert_eq!(seen, [1.0, 2.0, 3.0, 4.0, 4.0], "a choice a step a detent, stopping at its end");
    assert_eq!(turn(&mut s, "knob:2", -3.0, 9)?, 1.0, "a fast turn: three steps at once");
    assert_eq!(turn(&mut s, "knob:2", -3.0, 9)?, 0.0, "stopping at the start");
    Ok(())
}

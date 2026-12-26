// SPDX-License-Identifier: AGPL-3.0-or-later
//! Two versions of a part's sound, A and B, and the morph between them (#497, session/morph.rs), for a plugin with no code
//! of its own for it: the fixture's instrument, which plays exactly its gain while a note is held.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]
mod common;
use common::*;
use oscairn_control::json;
use oscairn_control::session::{Assignment, AssignmentKind, ChainPlace, ControlGroup, ControlInput, ControlInputKind, Macro, MacroTarget, PartInput, TargetKind};
use oscairn_control::JsonRpc;
use std::path::Path;

const SYNTH: &str = "org.kick.test.synth";
const STEPPED: &str = "org.kick.test.stepped";
const GAIN: u32 = 7;
const TOGGLE: u32 = 8;
const MODE: u32 = 9;
const BLOCK: usize = 128;

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}
/// A part with the plugin `id`, its note held, and its morph: the node, the part and the morph.
fn held(id: &str) -> Res<Option<(Home, Rig, [u32; 3])>> {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(None) };
    let home = Home::new("morph")?;
    let mut s = session(BLOCK)?;
    let node = s.add("Synth", &fixture, id)?;
    let part = s.add_part("Keys", PartInput::default(), None)?;
    s.insert_into_part(part, 0, node, ChainPlace::default())?;
    s.commit()?;
    let morph = s.add_morph(part)?;
    s.commit()?;
    blocks(&mut s, BLOCK, 2)?;
    s.note(true, 60, 1.0, 0)?;
    settle(&mut s)?;
    Ok(Some((home, s, [node, part, morph])))
}
/// Past any glide.
fn settle(s: &mut Rig) -> Res {
    blocks(s, BLOCK, 12)
}
fn play(s: &mut Rig, count: usize) -> Res<Vec<f32>> {
    let mut out = Vec::new();
    for _ in 0..count {
        out.extend(block(s, BLOCK)?.0);
    }
    Ok(out)
}
fn heard(s: &mut Rig) -> Res<f64> {
    settle(s)?;
    Ok(f64::from(*block(s, BLOCK)?.0.last().unwrap()))
}
fn control(s: &Rig, id: u32) -> Macro {
    s.macros().iter().find(|m| m.id == id).cloned().expect("the control")
}
/// A and B of a parameter, as fractions of its range.
fn ends(s: &Rig, morph: u32, param: u32) -> Option<(f64, f64)> {
    control(s, morph).targets.iter().find(|t| t.param == param).map(|t| (t.start, t.end))
}
/// The gain 0.2 in A and 0.8 in B, each edited where it is heard, at A again.
fn apart(s: &mut Rig, [node, _, morph]: [u32; 3]) -> Res {
    s.set_parameter(node, GAIN, 0.2)?;
    s.set_macro(morph, 1.0)?;
    s.set_parameter(node, GAIN, 0.8)?;
    s.set_macro(morph, 0.0)?;
    settle(s)
}

#[test]
fn each_version_is_edited_where_it_is_heard_and_the_position_lies_between() -> Res {
    let Some((_home, mut s, ids)) = held(SYNTH)? else { return Ok(()) };
    let [node, part, morph] = ids;
    s.set_parameter(node, GAIN, 0.3)?;
    assert_eq!(control(&s, morph).targets.len(), 1, "at A an edit is A's: B keeps what it was");
    assert_eq!(ends(&s, morph, GAIN), Some((0.3, 0.5)));
    apart(&mut s, ids)?;
    assert_eq!(ends(&s, morph, GAIN), Some((0.2, 0.8)));
    for (position, gain) in [(0.0, 0.2), (1.0, 0.8), (0.5, 0.5), (0.25, 0.35)] {
        s.set_macro(morph, position)?;
        assert!(near(s.parameter(node, GAIN)?, gain), "said to be there at once");
        let sound = heard(&mut s)?;
        assert!(near(sound, gain), "at {position}: {sound}");
    }
    // Between them, both move by as much.
    s.set_parameter(node, GAIN, 0.45)?;
    let (a, b) = ends(&s, morph, GAIN).unwrap();
    assert!(near(a, 0.3) && near(b, 0.9), "{a} {b}");
    assert!(near(heard(&mut s)?, 0.45));
    // One morph to a part, its targets its own.
    assert!(s.add_morph(part).is_err());
    assert!(s.set_macro_targets(morph, &[]).is_err());
    Ok(())
}

#[test]
fn moving_the_morph_makes_no_steps_in_the_sound() -> Res {
    let Some((_home, mut s, ids)) = held(SYNTH)? else { return Ok(()) };
    apart(&mut s, ids)?;
    let largest = |out: &[f32]| out.windows(2).map(|w| f64::from((w[1] - w[0]).abs())).fold(0.0, f64::max);
    // From end to end in one move: the glide's slope, 32 of its 480 samples at a time.
    let mut out = play(&mut s, 1)?;
    s.set_macro(ids[2], 1.0)?;
    out.extend(play(&mut s, 10)?);
    assert!(near(f64::from(out[0]), 0.2) && near(f64::from(*out.last().unwrap()), 0.8), "{} to {}", out[0], out.last().unwrap());
    assert!(largest(&out) <= 0.6 * 32.0 / 480.0 + 1e-6, "a step of {}", largest(&out));
    // A knob turned back over 40 ticks: each move goes on from where the last one's glide is.
    let mut out = play(&mut s, 1)?;
    for i in 1..=40 {
        s.set_macro(ids[2], 1.0 - f64::from(i) / 40.0)?;
        out.extend(play(&mut s, 1)?);
    }
    out.extend(play(&mut s, 12)?);
    assert!(near(f64::from(*out.last().unwrap()), 0.2));
    assert!(largest(&out) <= 0.6 / 40.0, "a step of {}", largest(&out));
    Ok(())
}

/// A knob the morph is assigned to: its moves reach the plugin by the glide alone, wherever the plugin runs.
#[test]
fn an_assigned_knob_moves_the_morph_smoothly_in_the_engine_and_in_workers() -> Res {
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let Some((_home, mut s, ids)) = held(SYNTH)? else { return Ok(()) };
        apart(&mut s, ids)?;
        s.set_controllers(vec![ControlGroup { kind: "knobs".into(), count: 1, ..ControlGroup::default() }], Vec::new())?;
        s.assign("knob:1", Assignment { kind: AssignmentKind::Control, id: ids[2], ..Assignment::default() }, 0, false)?;
        settle(&mut s)?;
        let turn = |s: &mut Rig, value: f64| s.controller_control("knob:1", ControlInput { kind: ControlInputKind::Absolute, value });
        turn(&mut s, 0.0); // where the morph is: the knob takes it up
        settle(&mut s)?;
        let mut out = play(&mut s, 1)?;
        turn(&mut s, 1.0);
        let (mut l, mut r) = (vec![0f32; BLOCK], vec![0f32; BLOCK]); // a block before the control tick: nothing jumps ahead of it
        assert!(s.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], BLOCK as u32));
        out.extend(l);
        out.extend(play(&mut s, 12)?);
        let largest = out.windows(2).map(|w| f64::from((w[1] - w[0]).abs())).fold(0.0, f64::max);
        assert!(near(f64::from(out[0]), 0.2) && near(f64::from(*out.last().unwrap()), 0.8), "{name}: {} to {}", out[0], out.last().unwrap());
        assert!(largest <= 0.6 * 32.0 / 480.0 + 1e-6, "{name}: a step of {largest}");
        assert_eq!(control(&s, ids[2]).value, 1.0);
    }
    place("", 0);
    Ok(())
}

#[test]
fn stepped_parameters_switch_halfway_and_the_rest_never_part() -> Res {
    fixture_env("KICK_FIXTURE_FIXED_TOGGLE", Some("1")); // a parameter the plugin lets no host automate
    let started = held(STEPPED);
    fixture_env("KICK_FIXTURE_FIXED_TOGGLE", None);
    let Some((_home, mut s, ids)) = started? else { return Ok(()) };
    let [node, _, morph] = ids;
    s.set_macro(morph, 1.0)?;
    s.set_parameter(node, MODE, 4.0)?;
    s.set_parameter(node, TOGGLE, 1.0)?;
    for (position, mode) in [(0.0, 0.0), (0.49, 0.0), (0.5, 4.0), (1.0, 4.0)] {
        s.set_macro(morph, position)?;
        assert_eq!((s.parameter(node, MODE)?, s.parameter(node, TOGGLE)?), (mode, 1.0), "at {position}: the mode switches, the toggle is both versions'");
    }
    // An edit goes to the side heard, not to both.
    s.set_macro(morph, 0.4)?;
    s.set_parameter(node, MODE, 2.0)?;
    assert_eq!((ends(&s, morph, MODE), ends(&s, morph, TOGGLE)), (Some((0.5, 1.0)), None));
    Ok(())
}

#[test]
fn copying_undo_and_removal_leave_the_sound_where_it_is() -> Res {
    let Some((_home, mut s, ids)) = held(SYNTH)? else { return Ok(()) };
    let [node, _, morph] = ids;
    apart(&mut s, ids)?;
    s.set_macro(morph, 1.0)?;
    settle(&mut s)?;
    s.copy_morph(morph, true)?; // B as A
    assert!(control(&s, morph).targets.is_empty());
    assert!(near(heard(&mut s)?, 0.2));
    assert_eq!(s.history().0, "Copy A to B");
    assert!(s.undo()?);
    assert_eq!(ends(&s, morph, GAIN), Some((0.2, 0.8)));
    assert!(near(heard(&mut s)?, 0.8));
    assert!(s.redo()?);
    assert!(control(&s, morph).targets.is_empty() && near(heard(&mut s)?, 0.2));
    assert!(s.undo()?);
    // The edits before it, one step as any two of a parameter at once: nothing else is a step between.
    assert!(s.undo()?);
    assert!(control(&s, morph).targets.is_empty() && near(s.parameter(node, GAIN)?, 0.5));
    assert!(s.redo()?);
    assert_eq!(ends(&s, morph, GAIN), Some((0.2, 0.8)));
    // Undone at another position: what is heard is what the ends give there.
    s.set_macro(morph, 0.0)?;
    s.copy_morph(morph, false)?; // A as B
    assert!(near(heard(&mut s)?, 0.8));
    s.set_macro(morph, 0.5)?;
    assert!(s.undo()?);
    assert!(near(heard(&mut s)?, 0.5));
    s.remove_macro(morph)?;
    s.commit()?;
    assert!(near(heard(&mut s)?, 0.5), "the sound stays where it was");
    Ok(())
}

#[test]
fn a_scene_a_super_knob_and_an_offset_drive_the_morph_with_other_controls() -> Res {
    let Some((_home, mut s, ids)) = held(SYNTH)? else { return Ok(()) };
    let [node, part, morph] = ids;
    apart(&mut s, ids)?;
    let a = s.add_scene("A")?;
    s.set_macro(morph, 1.0)?;
    let b = s.add_scene("B")?;
    // An edit of B after the scene was stored is B's still: the scene has the position, not the value.
    s.set_parameter(node, GAIN, 0.7)?;
    s.select_scene(a)?;
    assert!(near(heard(&mut s)?, 0.2));
    s.select_scene(b)?;
    assert!(near(heard(&mut s)?, 0.7), "{}", heard(&mut s)?);
    // The Performance's knob over the part's morph.
    let knob = s.add_macro("Super", 0)?;
    s.set_macro_targets(knob, &[MacroTarget { kind: TargetKind::Macro, macro_id: morph, ..MacroTarget::default() }])?;
    s.set_macro(knob, 0.5)?;
    assert!(near(heard(&mut s)?, 0.45));
    // A second control on the same parameter adds to the morph's value, and an edit takes it into account.
    let more = s.add_macro("More", part)?;
    s.set_macro_targets(more, &[MacroTarget { node, param: GAIN, start: 0.0, end: 0.2, ..MacroTarget::default() }])?;
    s.set_macro(more, 1.0)?;
    let sum = heard(&mut s)?;
    s.set_macro(morph, 0.0)?;
    let at_a = heard(&mut s)?;
    s.set_parameter(node, GAIN, at_a + 0.1)?;
    s.set_macro(morph, 0.5)?;
    assert!(near(heard(&mut s)?, sum + 0.05), "A a tenth higher is half of that halfway");
    Ok(())
}

#[test]
fn a_plugins_lane_moves_the_morph_at_its_own_samples() -> Res {
    let (Some((_home, mut s, ids)), Some([path])) = (held(SYNTH)?, fixtures(["OSCAIRN_TEST_LFO"])) else { return Ok(()) };
    let [_, part, morph] = ids;
    apart(&mut s, ids)?;
    let lfo = s.add("LFO", &path, "")?;
    let wobble = s.add_macro("Wobble", 0)?;
    s.set_macro_targets(wobble, &[MacroTarget { kind: TargetKind::Macro, macro_id: morph, ..MacroTarget::default() }])?;
    s.set_macro_source(wobble, lfo, 0)?;
    s.commit()?;
    let out = play(&mut s, 800)?;
    let (low, high) = out.iter().skip(BLOCK * 8).fold((1f32, 0f32), |(l, h), &v| (l.min(v), h.max(v)));
    assert!(low < 0.3 && high > 0.7, "from {low} to {high}");
    // The part's own lane may drive its morph though the morph has a parameter of that plugin: it is left to the knob.
    let own = s.add("Own LFO", &path, "")?;
    s.insert_into_part(part, 0, own, ChainPlace::default())?;
    s.commit()?;
    s.set_macro_source(wobble, 0, 0)?;
    s.set_macro(morph, 1.0)?;
    s.set_parameter(own, 1, 0.75)?; // its rate
    assert!(control(&s, morph).targets.iter().any(|t| t.node == own));
    s.set_macro_source(morph, own, 0)?;
    s.commit()?;
    blocks(&mut s, BLOCK, 4)
}

#[test]
fn both_versions_are_saved_in_a_performance_and_in_a_sound() -> Res {
    let Some((home, mut s, ids)) = held(SYNTH)? else { return Ok(()) };
    let [_, part, morph] = ids;
    apart(&mut s, ids)?;
    s.set_macro(morph, 0.5)?; // saved at once, its glide not over
    let folder = home.path("Morphed");
    s.save_performance(&folder)?;
    let text = std::fs::read_to_string(Path::new(&folder).join("performance.json")).map_err(|e| e.to_string())?;
    let entry = r#""param":7,"a":0.2,"b":0.8}]"#;
    assert!(text.contains(entry), "{text}");

    let mut t = session(BLOCK)?;
    t.load_performance(&folder, false)?;
    let node = t.parts()[0].chain[0];
    let opened = t.macros().iter().find(|m| m.morph).cloned().unwrap();
    assert_eq!((opened.value, ends(&t, opened.id, GAIN)), (0.5, Some((0.2, 0.8))));
    assert!(near(t.parameter(node, GAIN)?, 0.5));
    t.note(true, 60, 1.0, 0)?;
    t.set_macro(opened.id, 1.0)?;
    assert!(near(heard(&mut t)?, 0.8));

    // A Sound carries it, into another part.
    let sound = s.save_part_as_sound(part, "Morphed", true)?.id;
    let other = t.add_part("Other", PartInput::default(), None)?;
    t.commit()?;
    t.load_sound(other, &sound)?;
    let loaded = t.macros().iter().find(|m| m.morph && m.part == other).cloned().unwrap();
    assert_eq!((loaded.value, ends(&t, loaded.id, GAIN)), (0.5, Some((0.2, 0.8))));

    // Hostile documents: refused or left out, never a panic.
    let refused = [
        (entry.to_owned(), r#""param":7,"a":0.2,"b":0.8},{"node":"node-1","param":7,"a":0.1,"b":0.3}]"#.to_owned()),
        (entry.to_owned(), r#""param":7,"a":"0.2","b":0.8}]"#.to_owned()),
        (entry.to_owned(), r#""param":7,"a":1e999,"b":0.8}]"#.to_owned()),
        (entry.to_owned(), r#""param":7,"a":0.2}]"#.to_owned()),
        (entry.to_owned(), format!("{}{}]", r#""param":7,"a":0.2,"b":0.8}"#, r#",{"node":"node-1","param":7,"a":0.1,"b":0.3}"#.repeat(1024))),
    ];
    for (from, to) in refused {
        write(&folder, &text.replace(&from, &to))?;
        assert!(session(BLOCK)?.load_performance(&folder, false).is_err(), "{}", &to[..to.len().min(120)]);
    }
    write(&folder, &text.replace(entry, r#""param":7,"a":-1e300,"b":1e300},{"node":"node-1","param":1234,"a":0,"b":1}]"#))?;
    let mut t = session(BLOCK)?;
    t.load_performance(&folder, false)?;
    let opened = t.macros().iter().find(|m| m.morph).cloned().unwrap();
    assert_eq!(opened.targets.iter().map(|t| (t.param, t.start, t.end)).collect::<Vec<_>>(), [(GAIN, 0.0, 1.0)], "held to the range; one unknown left out");
    Ok(())
}
fn write(folder: &str, text: &str) -> Res {
    std::fs::write(Path::new(folder).join("performance.json"), text).map_err(|e| e.to_string())
}

#[test]
fn another_build_of_the_plugin_keeps_both_versions() -> Res {
    let (Some((_home, mut s, ids)), Some([v2])) = (held(SYNTH)?, fixtures(["OSCAIRN_TEST_FIXTURE_V2"])) else { return Ok(()) };
    let [node, _, morph] = ids;
    apart(&mut s, ids)?;
    s.replace(node, &v2, SYNTH, "").map_err(|_| "replace")?;
    assert_eq!(ends(&s, morph, GAIN), Some((0.2, 0.8)));
    s.note(true, 60, 1.0, 0)?;
    s.set_macro(morph, 1.0)?;
    assert!(near(heard(&mut s)?, 0.8));
    // Another plugin in its place is the same in both.
    s.replace(node, &v2, STEPPED, "").map_err(|_| "replace")?;
    assert!(control(&s, morph).targets.is_empty());
    Ok(())
}

#[test]
fn the_protocol_makes_copies_and_describes_a_morph() -> Res {
    let Some((_home, mut s, ids)) = held(SYNTH)? else { return Ok(()) };
    let [node, part, morph] = ids;
    let mut rpc = JsonRpc::new();
    s.remove_macro(morph)?;
    let made = result("controls.addMorph", &ask(&mut rpc, &mut s, "controls.addMorph", &format!(r#"{{"part":{part}}}"#)))?;
    let morph = number(&made, "control")? as u32;
    let described = |rpc: &mut JsonRpc, s: &mut Rig| -> Res<f64> {
        let graph = result("graph.get", &ask(rpc, s, "graph.get", "{}"))?;
        let Some(json::Value::Array(list)) = graph.member("controls") else { return Err("no controls".into()) };
        assert_eq!(list[0].member("targets"), Some(&json::Value::Array(Vec::new())));
        number(&list[0], "morph")
    };
    assert_eq!(described(&mut rpc, &mut s)?, 0.0);
    let revision = s.revision();
    result("params.set", &ask(&mut rpc, &mut s, "params.set", &format!(r#"{{"values":[{{"node":{node},"param":{GAIN},"value":0.9}}]}}"#)))?;
    assert_eq!(described(&mut rpc, &mut s)?, 1.0);
    assert!(s.revision() > revision, "clients read the graph again");
    for bad in [r#"{"control":CONTROL,"to":"c"}"#, r#"{"control":4000,"to":"a"}"#, r#"{"to":"a"}"#] {
        assert!(ask(&mut rpc, &mut s, "controls.copyMorph", &bad.replace("CONTROL", &morph.to_string())).contains(r#""error""#), "{bad}");
    }
    assert!(ask(&mut rpc, &mut s, "controls.addMorph", r#"{"part":999}"#).contains(r#""error""#));
    result("controls.copyMorph", &ask(&mut rpc, &mut s, "controls.copyMorph", &format!(r#"{{"control":{morph},"to":"b"}}"#)))?;
    assert_eq!(described(&mut rpc, &mut s)?, 0.0);
    Ok(())
}

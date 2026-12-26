// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! Groups, and boxes moved, copied and shared between parts (RFC 0011 step 7), through the control protocol: what each does
//! to the chains, the sound, the controls, the user wires and the scenes, one undo step each, kept by a saved Performance, a
//! Sound and an import, and refused whole when it cannot be done. Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::rpc::JsonRpc;
use oscairn_control::session::{Assignment, AssignmentKind, ChainPlace, ControlGroup, ControllerPort, EndpointKind, MacroTarget, MidiEndpoint, PartInput, SplitKind, Wire, GRAPH_INPUT};

const GAIN: u32 = 7;
const SYNTH: &str = "org.kick.test.synth";
const EFFECT: &str = "org.kick.test.effect";

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}
/// A request that is granted, then the graph committed as the UI does after each edit.
fn call(s: &mut Rig, method: &str, params: &str) -> Res<Value> {
    let mut rpc = JsonRpc::new();
    let done = result(method, &ask(&mut rpc, s, method, params))?;
    result("graph.commit", &ask(&mut rpc, s, "graph.commit", "{}"))?;
    Ok(done)
}
/// A request refused: its error code.
fn refused(s: &mut Rig, method: &str, params: &str) -> Res<f64> {
    let reply = ask(&mut JsonRpc::new(), s, method, params);
    let error = json::parse(reply.as_bytes()).and_then(|r| r.member("error").cloned()).ok_or_else(|| format!("{method} was granted: {reply}"))?;
    number(&error, "code")
}
/// What the held keys sound like: the last sample of the second block after a fade.
fn heard(s: &mut Rig) -> Res<f64> {
    blocks(s, FRAMES, 40)?;
    block(s, FRAMES).map(|(l, _)| f64::from(l[FRAMES - 1]))
}
/// Keys: a synth into a drive (gain 0.5) and a chorus (gain 0.5). Pad: a synth.
struct Rack {
    keys: u32,
    pad: u32,
    synth: u32,
    drive: u32,
    chorus: u32,
    pad_synth: u32,
}
fn rack(s: &mut Rig, fixture: &str) -> Res<Rack> {
    let synth = s.add("synth", fixture, SYNTH)?;
    let (drive, chorus) = (s.add("drive", fixture, EFFECT)?, s.add("chorus", fixture, EFFECT)?);
    let pad_synth = s.add("pad synth", fixture, SYNTH)?;
    s.set_parameter(synth, GAIN, 0.8)?;
    s.set_parameter(pad_synth, GAIN, 0.8)?;
    s.set_parameter(drive, GAIN, 0.5)?;
    s.set_parameter(chorus, GAIN, 0.5)?;
    let (keys, pad) = (s.add_part("Keys", PartInput::default(), None)?, s.add_part("Pad", PartInput::default(), None)?);
    for (at, node) in [synth, drive, chorus].into_iter().enumerate() {
        s.insert_into_part(keys, at as u32, node, ChainPlace::default())?;
    }
    s.insert_into_part(pad, 0, pad_synth, ChainPlace::default())?;
    s.commit()?;
    s.clear_history();
    Ok(Rack { keys, pad, synth, drive, chorus, pad_synth })
}
fn chain(s: &Rig, part: u32) -> Vec<u32> {
    s.parts().iter().find(|p| p.id == part).map(|p| p.chain.clone()).unwrap_or_default()
}
/// The part's groups: name, entries, knobs.
fn groups(s: &Rig, part: u32) -> Vec<(String, Vec<u32>, Vec<u32>)> {
    s.parts().iter().filter(|p| p.id == part).flat_map(|p| &p.groups).map(|g| (g.name.clone(), g.entries.clone(), g.knobs.clone())).collect()
}
fn group(s: &mut Rig, part: u32, from: u32, to: u32) -> Res<u32> {
    let made = call(s, "parts.group", &format!(r#"{{"part":{part},"from":{from},"to":{to},"name":"Amp"}}"#))?;
    number(&made, "group").map(|n| n as u32)
}

#[test]
fn a_group_is_one_box_that_follows_the_chain() -> Res {
    let Some([fixture, splitters]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_SPLITTERS"]) else { return Ok(()) };
    let _home = Home::new("part-groups")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let r = rack(&mut s, &fixture)?;
    s.note(true, 60, 1.0, 0)?;
    let dry = heard(&mut s)?;
    let id = group(&mut s, r.keys, 1, 2)?;
    assert_eq!(groups(&s, r.keys), [("Amp".into(), vec![r.drive, r.chorus], vec![])]);
    assert!(near(heard(&mut s)?, dry), "a group changes no sound");
    let graph = call(&mut s, "graph.get", "{}")?;
    let Some(Value::Array(parts)) = graph.member("parts") else { return Err("no parts".into()) };
    assert!(parts[0].member("groups").is_some() && parts[1].member("groups").is_none(), "only a part with groups names them");

    // Overlapping, empty and unknown ranges are refused, and change nothing.
    for (from, to) in [(0, 1), (2, 2), (2, 1), (1, 3), (u32::MAX, u32::MAX), (0, u32::MAX)] {
        assert!(near(refused(&mut s, "parts.group", &format!(r#"{{"part":{},"from":{from},"to":{to}}}"#, r.keys))?, -32003.0), "{from} to {to}");
    }
    // A box put between two of its boxes joins it; one put at either side does not.
    let eq = s.add("eq", &fixture, EFFECT)?;
    s.insert_into_part(r.keys, 2, eq, ChainPlace::default())?;
    s.commit()?;
    assert_eq!(groups(&s, r.keys)[0].1, [r.drive, eq, r.chorus]);
    let after = s.add("after", &fixture, EFFECT)?;
    s.insert_into_part(r.keys, 4, after, ChainPlace::default())?;
    s.commit()?;
    assert_eq!(groups(&s, r.keys)[0].1, [r.drive, eq, r.chorus], "after it is outside it");
    // Moved within it a box stays; moved past its end the box leaves.
    call(&mut s, "parts.move", &format!(r#"{{"part":{},"from":1,"to":2}}"#, r.keys))?;
    assert_eq!(groups(&s, r.keys)[0].1, [eq, r.drive, r.chorus]);
    call(&mut s, "parts.move", &format!(r#"{{"part":{},"from":2,"to":4}}"#, r.keys))?;
    assert_eq!((chain(&s, r.keys), groups(&s, r.keys)[0].1.clone()), (vec![r.synth, eq, r.chorus, after, r.drive], vec![eq, r.chorus]));
    // The group moved whole.
    call(&mut s, "parts.move", &format!(r#"{{"part":{},"from":1,"to":3,"count":2}}"#, r.keys))?;
    assert_eq!((chain(&s, r.keys), groups(&s, r.keys)[0].1.clone()), (vec![r.synth, after, r.drive, eq, r.chorus], vec![eq, r.chorus]));
    // Another group does not go inside it.
    group(&mut s, r.keys, 1, 2)?;
    assert!(near(refused(&mut s, "parts.move", &format!(r#"{{"part":{},"from":1,"to":2,"count":2}}"#, r.keys))?, -32003.0));
    assert_eq!(chain(&s, r.keys), [r.synth, after, r.drive, eq, r.chorus], "refused, nothing moved");
    for (from, to, count) in [(0, 0, 0), (4, 0, 2), (0, 4, 2), (0, 0, u32::MAX)] {
        assert!(near(refused(&mut s, "parts.move", &format!(r#"{{"part":{},"from":{from},"to":{to},"count":{count}}}"#, r.keys))?, -32003.0));
    }

    // A split inside a group: its plugins are in it, and one inside a lane can be a group of its own.
    let (splitter, lane_box) = (s.add("split", &splitters, "org.oscairn.split")?, s.add("in lane", &fixture, EFFECT)?);
    let split = s.add_split(r.keys, 4, ChainPlace::default(), SplitKind::Bands, splitter, 0)?;
    s.insert_into_part(r.keys, 0, lane_box, ChainPlace { split, lane: 1 })?;
    s.commit()?;
    assert_eq!(groups(&s, r.keys)[0].1.len(), 3, "the split joined it");
    call(&mut s, "parts.group", &format!(r#"{{"part":{},"split":{split},"lane":1,"from":0,"to":0,"name":"In lane"}}"#, r.keys))?;
    call(&mut s, "parts.groupKnob", &format!(r#"{{"part":{},"group":{id},"node":{lane_box},"param":{GAIN}}}"#, r.keys))?;
    assert!(near(refused(&mut s, "parts.moveTo", &format!(r#"{{"part":{},"group":{id},"to":{}}}"#, r.keys, r.pad))?, -32003.0), "its split stays in its part");
    // The last box out of a group ends it, and undo brings both back.
    s.remove(lane_box, true)?;
    s.commit()?;
    assert!(groups(&s, r.keys).iter().all(|g| g.0 != "In lane"));
    assert!(s.undo()?);
    assert_eq!(groups(&s, r.keys).iter().find(|g| g.0 == "In lane").map(|g| g.1.clone()), Some(vec![lane_box]));

    call(&mut s, "parts.groupName", &format!(r#"{{"part":{},"group":{id},"name":"Rig"}}"#, r.keys))?;
    assert_eq!(groups(&s, r.keys)[0].0, "Rig");
    let before = chain(&s, r.keys);
    call(&mut s, "parts.ungroup", &format!(r#"{{"part":{},"group":{id}}}"#, r.keys))?;
    assert!(groups(&s, r.keys).iter().all(|g| g.0 != "Rig") && chain(&s, r.keys) == before && s.macros().len() == 1, "its boxes and its control stay");
    Ok(())
}

#[test]
fn a_groups_knob_is_a_control_that_starts_where_its_parameter_is() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("part-group-knobs")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let r = rack(&mut s, &fixture)?;
    let id = group(&mut s, r.keys, 1, 2)?;
    let made = call(&mut s, "parts.groupKnob", &format!(r#"{{"part":{},"group":{id},"node":{},"param":{GAIN},"name":"Drive"}}"#, r.keys, r.drive))?;
    let knob = number(&made, "control")? as u32;
    assert_eq!(groups(&s, r.keys)[0].2, [knob]);
    let at = s.macros().iter().find(|m| m.id == knob).map(|m| (m.part, m.name.clone(), m.value));
    assert_eq!(at, Some((r.keys, "Drive".into(), 0.5)), "one of the part's controls, at the parameter's value");
    assert!(near(s.parameter(r.drive, GAIN)?, 0.5), "adding it moves nothing");
    s.set_macro(knob, 0.25)?;
    assert!(near(s.parameter(r.drive, GAIN)?, 0.25), "and it turns the parameter");
    // A plugin outside the group, an unknown parameter and an unknown group are refused with no control left behind.
    for bad in [format!(r#""group":{id},"node":{},"param":{GAIN}"#, r.synth), format!(r#""group":{id},"node":{},"param":4294967295"#, r.drive), format!(r#""group":99,"node":{},"param":{GAIN}"#, r.drive)] {
        assert!(near(refused(&mut s, "parts.groupKnob", &format!(r#"{{"part":{},{bad}}}"#, r.keys))?, -32003.0), "{bad}");
    }
    assert_eq!(s.macros().len(), 1);

    // A Performance, a Sound and an import keep the group and its knob.
    let folder = home.path("saved");
    s.save_performance(&folder)?;
    let kept = |s: &Rig, part: u32| -> Res {
        let g = groups(s, part);
        let names: Vec<_> = g[0].1.iter().filter_map(|&n| s.node_name(n)).collect();
        assert!(g.len() == 1 && g[0].0 == "Amp" && names.len() == 2 && names[0].starts_with("drive") && names[1].starts_with("chorus"), "{g:?} {names:?}");
        let m = s.macros().iter().find(|m| Some(&m.id) == g[0].2.first()).ok_or("its knob is gone")?;
        assert!(m.part == part && m.name.starts_with("Drive") && m.targets[0].node == g[0].1[0], "{m:?}");
        Ok(())
    };
    let mut t = session(FRAMES)?;
    t.load_performance(&folder, false)?;
    let loaded = t.parts()[0].id;
    kept(&t, loaded)?;
    t.import_performance(&folder, &[], &[])?;
    let imported = t.parts().iter().filter(|p| p.name == "Keys").map(|p| p.id).max().ok_or("not imported")?;
    assert_ne!(imported, loaded);
    kept(&t, imported)?;
    kept(&t, loaded)?;
    let saved = call(&mut s, "parts.saveSound", &format!(r#"{{"part":{},"name":"Rhodes amp"}}"#, r.keys))?;
    let Some(Value::String(sound)) = saved.member("id") else { return Err(format!("no id: {saved:?}")) };
    s.add_macro("Another", r.pad)?; // so the Sound's control has another ID here
    call(&mut s, "parts.loadSound", &format!(r#"{{"part":{},"id":{}}}"#, r.pad, json::quote(sound)))?;
    kept(&s, r.pad)?;
    kept(&s, r.keys)?;

    // The knob's control removed, the group stays without it.
    s.remove_macro(knob)?;
    s.commit()?;
    assert_eq!(groups(&s, r.keys)[0].2, [0u32; 0]);

    // A document's group that is no run of a chain, holds a box twice, is numbered twice or knows no such knob is refused.
    let path = std::path::Path::new(&folder).join("performance.json");
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let start = text.find(r#""groups":["#).ok_or("the document has no groups")?;
    let end = start + text[start..].find(r#"}]"#).ok_or("no end")? + 2;
    let one = |entries: &str, knobs: &str| format!(r#"{{"id":1,"name":"A","entries":{entries},"knobs":{knobs}}}"#);
    let keys: Vec<&str> = text[start..end].split('"').filter(|k| k.starts_with("node-")).collect();
    let [drive, chorus] = keys[..] else { return Err(format!("{keys:?} of {}", &text[start..end])) };
    let (d, c) = (format!("\"{drive}\""), format!("\"{chorus}\""));
    for bad in [one(&format!("[{c},{d}]"), "[]"), one("[]", "[]"), one(&format!("[{d},{d}]"), "[]"), one(&format!("[{d}]"), "[99]"), one(r#"[{"split":7}]"#, "[]"),
        one(r#"["nobody"]"#, "[]"), one(&format!("[{d}]"), "[]").replace(":1,", ":0,"), format!("{},{}", one(&format!("[{d}]"), "[]"), one(&format!("[{c}]"), "[]")), "7".into()] {
        std::fs::write(&path, format!(r#"{}"groups":[{bad}]{}"#, &text[..start], &text[end..])).map_err(|e| e.to_string())?;
        assert!(t.load_performance(&folder, false).is_err(), "{bad}");
        assert!(t.import_performance(&folder, &[], &[]).is_err() || bad.contains("99"), "imported: {bad}");
    }
    Ok(())
}

/// Everything an edit could have left behind: the parts, the controls, the scenes, the assignments and the wires.
fn whole(s: &mut Rig) -> Res<String> {
    Ok(format!("{:?} {:?} {:?} {:?} {:?}", s.parts(), s.macros(), s.scenes(), s.assignments(), s.wires().iter().map(|w| (w.owner, w.from, w.to, w.level)).collect::<Vec<_>>()))
}
fn wires_of(s: &Rig, from: u32, to: u32) -> Vec<f64> {
    s.wires().iter().filter(|w| w.from == from && w.to == to && w.part == 0).map(|w| w.level).collect()
}
fn knob(s: &mut Rig, name: &str, part: u32, targets: &[(u32, u32)]) -> Res<u32> {
    let id = s.add_macro(name, part)?;
    let targets: Vec<_> = targets.iter().map(|&(node, param)| MacroTarget { node, param, ..MacroTarget::default() }).collect();
    s.set_macro_targets(id, &targets)?;
    Ok(id)
}
fn plays(id: u32) -> Assignment {
    Assignment { kind: AssignmentKind::Control, id, ..Assignment::default() }
}

#[test]
fn a_box_moves_to_another_part_with_what_is_its_own() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("part-move")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let r = rack(&mut s, &fixture)?;
    let own = knob(&mut s, "Drive amount", r.keys, &[(r.drive, GAIN)])?;
    let both = knob(&mut s, "Both", r.keys, &[(r.drive, GAIN), (r.synth, GAIN)])?;
    let whole_performance = knob(&mut s, "Everywhere", 0, &[(r.drive, GAIN)])?;
    s.assign("knob:1", plays(own), r.keys, false)?;
    s.assign("knob:2", plays(both), r.keys, false)?;
    s.connect_ports(Wire { from: r.pad_synth, from_port: 0, to: r.drive, to_port: 0, level: 0.25, ..Wire::default() })?;
    s.set_node_enabled(r.chorus, false)?;
    s.commit()?;
    let scene = s.add_scene("Verse")?;
    s.commit()?;
    s.clear_history();
    let before = whole(&mut s)?;

    call(&mut s, "parts.moveTo", &format!(r#"{{"part":{},"node":{},"to":{}}}"#, r.keys, r.drive, r.pad))?;
    assert_eq!((chain(&s, r.keys), chain(&s, r.pad)), (vec![r.synth, r.chorus], vec![r.pad_synth, r.drive]), "an effect goes to the end");
    assert_eq!(wires_of(&s, r.pad_synth, r.drive), [0.25], "with its user wire");
    let control = |s: &Rig, id: u32| s.macros().iter().find(|m| m.id == id).map(|m| (m.part, m.targets.iter().map(|t| t.node).collect::<Vec<_>>()));
    assert_eq!(control(&s, own), Some((r.pad, vec![r.drive])), "the control about it alone goes with it");
    assert_eq!(control(&s, both), Some((r.keys, vec![r.synth])), "one about more stays, without it");
    assert_eq!(control(&s, whole_performance), Some((0, vec![r.drive])), "the Performance's is as it was");
    let assigned = |s: &Rig| s.assignments().iter().map(|a| (a.control.clone(), a.part, a.target.id)).collect::<Vec<_>>();
    assert_eq!(assigned(&s), [("knob:1".to_owned(), r.pad, own), ("knob:2".to_owned(), r.keys, both)]);
    assert!(s.scenes()[0].values.iter().any(|v| v.0 == (r.drive, GAIN)) && s.scenes()[0].id == scene, "scenes still hold it");
    assert_eq!(s.history().0, "Move drive");
    assert!(s.undo()?);
    assert_eq!(whole(&mut s)?, before, "one step undoes all of it");
    assert!(s.redo()? && s.undo()?);
    assert_eq!(whole(&mut s)?, before);

    // An instrument goes before the first effect, whose sound it then feeds; a group goes whole, in order, with its name.
    call(&mut s, "parts.moveTo", &format!(r#"{{"part":{},"node":{},"to":{}}}"#, r.pad, r.pad_synth, r.keys))?;
    assert_eq!(chain(&s, r.keys), [r.synth, r.pad_synth, r.drive, r.chorus]);
    let id = group(&mut s, r.keys, 2, 3)?;
    call(&mut s, "parts.moveTo", &format!(r#"{{"part":{},"group":{id},"to":{}}}"#, r.keys, r.pad))?;
    assert_eq!((chain(&s, r.pad), groups(&s, r.pad)), (vec![r.drive, r.chorus], vec![("Amp".into(), vec![r.drive, r.chorus], vec![])]));
    assert!(groups(&s, r.keys).is_empty() && !s.enabled(r.chorus), "and off stays off");

    // Refused, with nothing changed and no step.
    s.clear_history();
    let before = whole(&mut s)?;
    for (method, bad) in [
        ("parts.moveTo", format!(r#""node":{},"to":{}"#, r.synth, r.keys)),
        ("parts.moveTo", format!(r#""node":{},"to":99"#, r.synth)),
        ("parts.moveTo", format!(r#""node":{},"to":{}"#, r.drive, r.keys)),
        ("parts.moveTo", format!(r#""node":{GRAPH_INPUT},"to":{}"#, r.pad)),
        ("parts.moveTo", format!(r#""group":9,"to":{}"#, r.pad)),
        ("parts.copyTo", format!(r#""node":{},"to":[]"#, r.synth)),
        ("parts.copyTo", format!(r#""node":{},"to":[{},99]"#, r.synth, r.pad)),
        ("parts.share", format!(r#""node":{},"from":[{{"part":{}}}]"#, r.synth, r.pad)),
    ] {
        assert!(refused(&mut s, method, &format!(r#"{{"part":{},{bad}}}"#, r.keys))? < -32000.0, "{method} {bad}");
        assert_eq!(whole(&mut s)?, before, "{method} {bad}");
    }
    for bad in [String::new(), format!(r#","node":{},"group":1"#, r.synth), format!(r#","node":{},"to":-1"#, r.synth), format!(r#","node":{},"to":"x""#, r.synth)] {
        assert!(near(refused(&mut s, "parts.moveTo", &format!(r#"{{"part":{}{bad}}}"#, r.keys))?, -32602.0), "{bad}");
    }
    assert!(!s.undo()?, "no step");
    Ok(())
}

#[test]
fn copies_have_settings_wires_and_scenes_of_their_own() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("part-copy")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let r = rack(&mut s, &fixture)?;
    let bass = s.add_part("Bass", PartInput::default(), None)?;
    let id = group(&mut s, r.keys, 1, 2)?;
    call(&mut s, "parts.groupKnob", &format!(r#"{{"part":{},"group":{id},"node":{},"param":{GAIN},"name":"Drive"}}"#, r.keys, r.drive))?;
    s.connect_ports(Wire { from: r.pad_synth, from_port: 0, to: r.drive, to_port: 0, level: 0.25, ..Wire::default() })?;
    s.set_node_enabled(r.chorus, false)?;
    s.commit()?;
    s.add_scene("Verse")?;
    s.commit()?;
    s.set_parameter(r.drive, GAIN, 0.3)?;
    s.clear_history();
    let before = whole(&mut s)?;

    let made = call(&mut s, "parts.copyTo", &format!(r#"{{"part":{},"group":{id},"to":[{},{bass},{bass}]}}"#, r.keys, r.pad))?;
    let Some(Value::Array(nodes)) = made.member("nodes") else { return Err(format!("{made:?}")) };
    assert_eq!(nodes.len(), 4, "a part named twice has one copy");
    let (pad, low) = (groups(&s, r.pad), groups(&s, bass));
    assert!(pad.len() == 1 && low.len() == 1 && pad[0].1.len() == 2 && pad[0].2.len() == 1 && low[0].2.len() == 1, "{pad:?} {low:?}");
    assert_eq!(groups(&s, r.keys)[0].1, [r.drive, r.chorus], "the original is as it was");
    let (drive, chorus) = (pad[0].1[0], pad[0].1[1]);
    assert_eq!((s.node_name(drive), s.node_name(low[0].1[0])), (Some("drive 2"), Some("drive 3")));
    assert!(near(s.parameter(drive, GAIN)?, 0.3) && near(s.parameter(chorus, GAIN)?, 0.5), "with the settings now");
    assert!(!s.enabled(chorus) && s.enabled(drive), "off as the original is");
    assert_eq!((wires_of(&s, r.pad_synth, drive), wires_of(&s, r.pad_synth, r.drive)), (vec![0.25], vec![0.25]), "and its user wire");
    let verse = &s.scenes()[0];
    assert!(verse.values.contains(&((drive, GAIN), 0.5)) && verse.off.contains(&chorus), "the scene holds the copy as the original");
    // From then on each has its own settings, its knob too.
    s.set_macro(pad[0].2[0], 0.9)?;
    assert!(near(s.parameter(drive, GAIN)?, 0.9) && near(s.parameter(r.drive, GAIN)?, 0.3) && near(s.parameter(low[0].1[0], GAIN)?, 0.3));
    s.set_parameter(r.drive, GAIN, 0.1)?;
    assert!(near(s.parameter(drive, GAIN)?, 0.9));
    assert!(s.undo()?);
    assert_eq!(s.history().0, "Copy Amp");
    assert!(s.undo()?);
    assert_eq!(whole(&mut s)?, before, "one step undoes the copies");
    assert!(s.node_id("drive 2").is_none() && s.redo()? && s.node_id("drive 2").is_some());

    // An instrument is copied too, before the effects.
    call(&mut s, "parts.copyTo", &format!(r#"{{"part":{},"node":{},"to":[{}]}}"#, r.keys, r.synth, r.pad))?;
    let named: Vec<_> = chain(&s, r.pad).iter().filter_map(|&n| s.node_name(n).map(str::to_owned)).collect();
    assert_eq!(named, ["pad synth", "synth 2", "drive 2", "chorus 2"]);
    assert!(near(s.parameter(chain(&s, r.pad)[1], GAIN)?, 0.8));
    Ok(())
}

#[test]
fn a_shared_effect_is_one_instance_fed_by_the_chosen_parts() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("part-share")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let r = rack(&mut s, &fixture)?;
    let before = whole(&mut s)?;
    s.note(true, 60, 1.0, 0)?;
    let dry = heard(&mut s)?; // keys 0.8 * 0.5 * 0.5 and pad 0.8
    // Keys through it by its output, Pad by a send: the keys' sound is as it was, and half the pad's is added.
    let made = call(&mut s, "parts.share", &format!(r#"{{"part":{0},"node":{1},"name":"Chorus bus","from":[{{"part":{0}}},{{"part":{2},"level":0.5}}]}}"#, r.keys, r.chorus, r.pad))?;
    let bus = number(&made, "bus")? as u32;
    assert_eq!((chain(&s, bus), chain(&s, r.keys)), (vec![r.chorus], vec![r.synth, r.drive]));
    let part = |s: &Rig, id: u32| s.parts().iter().find(|p| p.id == id).cloned().ok_or("no part");
    assert_eq!((part(&s, bus)?.name, part(&s, r.keys)?.bus, part(&s, r.pad)?.bus, part(&s, r.pad)?.sends.len()), ("Chorus bus".into(), bus, 0, 1));
    let wet = heard(&mut s)?;
    assert!(near(wet - dry, 0.8 * 0.5 * 0.5), "{dry} then {wet}");
    // Another effect onto the bus there is, after what is on it.
    call(&mut s, "parts.share", &format!(r#"{{"part":{0},"node":{1},"bus":{bus},"from":[{{"part":{0}}}]}}"#, r.keys, r.drive))?;
    assert_eq!(chain(&s, bus), [r.chorus, r.drive]);
    // A loop, a part that is no bus and nothing to feed it are refused whole: no bus is left behind.
    let now = whole(&mut s)?;
    let eq = s.add("eq", &fixture, EFFECT)?;
    s.insert_into_part(r.keys, 1, eq, ChainPlace::default())?;
    s.commit()?;
    for bad in [format!(r#""from":[{{"part":{}}},{{"part":99}}]"#, r.pad), format!(r#""bus":{},"from":[{{"part":{}}}]"#, r.pad, r.keys), r#""from":[]"#.into(),
        format!(r#""bus":{bus},"from":[{{"part":{bus}}}]"#), format!(r#""from":[{{"part":{},"level":-1}}]"#, r.pad)] {
        let parts = s.parts().to_vec();
        assert!(refused(&mut s, "parts.share", &format!(r#"{{"part":{},"node":{eq},{bad}}}"#, r.keys))? < -32000.0, "{bad}");
        assert_eq!(s.parts(), parts, "{bad}");
    }
    assert_eq!(s.history().0, "Add eq", "a refused edit is no step");
    assert!(s.undo()?);
    assert_eq!(whole(&mut s)?, now);
    assert!(s.undo()? && s.undo()?);
    assert_eq!(whole(&mut s)?, before, "a step each");
    assert!(near(heard(&mut s)?, dry));
    Ok(())
}

// A footswitch assigned to a plugin's bypass (RFC 0011's Pedal view): each press switches it, at the next tick; saved by the
// plugin's key, and the Performance's own.
#[test]
fn a_footswitch_switches_a_plugin_on_and_off() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("part-footswitch")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let r = rack(&mut s, &fixture)?;
    let mut switches = ControlGroup { kind: "footswitches".into(), count: 1, ..ControlGroup::default() };
    (switches.midi.device, switches.midi.numbers) = ("board".into(), vec![80]);
    s.set_controllers(vec![switches], vec![ControllerPort { input: "Board".into(), device: "board".into(), port: 1 }])?;
    s.set_midi_inputs(vec![MidiEndpoint { kind: EndpointKind::Usb, source: 5, name: "Board".into(), port: 1 }]);
    call(&mut s, "assignments.set", &format!(r#"{{"control":"footswitch:1","kind":"bypass","node":{}}}"#, r.drive))?;
    s.note(true, 60, 1.0, 0)?;
    let on = heard(&mut s)?; // keys 0.8 * 0.5 * 0.5 and pad 0.8
    let press = |s: &mut Rig| -> Res<f64> {
        for value in [127, 0] {
            s.controller_midi_input().push(5, &[0xb0, 80, value]);
            block(s, FRAMES)?;
        }
        heard(s)
    };
    let off = press(&mut s)?;
    assert!(!s.enabled(r.drive) && near(off - on, 0.8 * 0.5 * 0.5), "off, it is passed by: {on} then {off}");
    assert!(near(press(&mut s)?, on) && s.enabled(r.drive), "and on again");

    for bad in [r#""control":"footswitch:1","kind":"bypass","node":99"#.into(), format!(r#""control":"footswitch:1","kind":"bypass","node":{},"part":{}"#, r.drive, r.keys)] {
        assert!(refused(&mut s, "assignments.set", &format!("{{{bad}}}"))? <= -32000.0, "{bad}");
    }
    assert_eq!(s.assignments().len(), 1);
    let folder = home.path("saved");
    s.save_performance(&folder)?;
    let mut t = session(FRAMES)?;
    t.load_performance(&folder, false)?;
    let kept = t.assignments().first().map(|a| (a.control.clone(), a.target.kind, Some(a.target.node)));
    assert_eq!(kept, Some(("footswitch:1".into(), AssignmentKind::Bypass, t.node_id("drive"))));
    // The plugin gone, a press does nothing.
    s.remove(r.drive, true)?;
    s.commit()?;
    press(&mut s)?;
    Ok(())
}

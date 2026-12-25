// SPDX-License-Identifier: AGPL-3.0-or-later
//! Engine blocks (#17): one block of another Performance or Sound copied into a part, and a new block started from its
//! engine's init Sound.
mod common;
use common::*;
use oscairn_control::json::{quote, Value};
use oscairn_control::session::{BlockPlace, ChainPlace, MacroTarget, OffMode, PartInput, SplitKind};
use oscairn_control::JsonRpc;
use std::path::Path;

const SYNTH: &str = "org.kick.test.synth";
const GAIN: u32 = 7;
const END: BlockPlace = BlockPlace::At(1, ChainPlace { split: 0, lane: 0 });

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}
fn gain(s: &Rig, node: u32) -> Res<f64> {
    s.parameter(node, GAIN)
}
fn chain(s: &Rig) -> Vec<u32> {
    s.parts().first().map(|p| p.chain.clone()).unwrap_or_default()
}
/// Everything an edit may change that a refusal must not.
fn all(s: &mut Rig) -> (Vec<u32>, usize, usize, usize, (String, String), bool) {
    (chain(s), s.graph().nodes().count(), s.wires().len(), s.macros().len(), s.history(), s.staged())
}
/// A part named Here with one synth, Old.
fn here(fixture: &str) -> Res<(Rig, u32, u32)> {
    let mut s = session(FRAMES)?;
    let old = s.add("Old", fixture, SYNTH)?;
    let part = s.add_part("Here", PartInput::default(), None)?;
    s.insert_into_part(part, 0, old, ChainPlace::default())?;
    s.commit()?;
    blocks(&mut s, FRAMES, 2)?;
    Ok((s, part, old))
}
/// The loudest sample while a key is held.
fn heard(s: &mut Rig) -> Res<f32> {
    s.note(true, 60, 1.0, 0)?;
    let mut most = 0f32;
    for _ in 0..20 {
        most = most.max(peak(&block(s, FRAMES)?.0));
    }
    s.note(false, 60, 0.0, 0)?;
    blocks(s, FRAMES, 20)?;
    Ok(most)
}

/// A Performance saved with a split part: Low (off, silent when off, with a role) and High in its lanes, then an echo. Two
/// scenes hold Low at 0.2 and at 0.6; it is saved at 0.8. A control plays Low.
fn source(home: &Home, fixture: &str, delay: &str) -> Res<String> {
    let mut s = session(FRAMES)?;
    let (low, high, echo) = (s.add("Low", fixture, SYNTH)?, s.add("High", fixture, SYNTH)?, s.add("Echo", delay, "")?);
    let part = s.add_part("Keys", PartInput::default(), None)?;
    let split = s.add_split(part, 0, ChainPlace::default(), SplitKind::Copy, 0, 0)?;
    s.insert_into_part(part, 0, low, ChainPlace { split, lane: 0 })?;
    s.insert_into_part(part, 0, high, ChainPlace { split, lane: 1 })?;
    s.insert_into_part(part, 1, echo, ChainPlace::default())?;
    s.commit()?;
    s.set_parameter(high, GAIN, 0.4)?;
    for (scene, value) in [("Quiet", 0.2), ("Loud", 0.6)] {
        s.set_parameter(low, GAIN, value)?;
        blocks(&mut s, FRAMES, 2)?;
        s.add_scene(scene)?;
    }
    s.set_parameter(low, GAIN, 0.8)?;
    let tone = s.add_macro("Tone", 0)?;
    s.set_macro_targets(tone, &[MacroTarget { node: low, param: GAIN, ..MacroTarget::default() }])?;
    s.set_parameter(low, GAIN, 0.8)?;
    s.set_node_enabled(low, false)?;
    s.set_node_off_mode(low, OffMode::Silent)?;
    s.set_node_role(low, "insertion-a")?;
    s.commit()?;
    blocks(&mut s, FRAMES, 2)?;
    let folder = home.path("source");
    s.save_performance(&folder)?;
    Ok(folder)
}
fn listed(s: &Rig, folder: &str) -> Res<Vec<(String, String)>> {
    let contents = s.performance_contents(folder, true)?;
    Ok(contents.parts.iter().flat_map(|p| p.blocks.iter().map(|b| (b.name.clone(), b.id.clone()))).collect())
}
fn id_of(s: &Rig, folder: &str, name: &str) -> Res<String> {
    listed(s, folder)?.into_iter().find(|b| b.0 == name).map(|b| b.1).ok_or_else(|| format!("no block {name} in {folder}"))
}

#[test]
fn a_block_of_a_performance_is_copied_after_or_in_place_of_another() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("blocks-performance")?;
    let [fixture, delay] = bundle(&home, [fixture, delay])?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        let _ = std::fs::remove_dir_all(home.path("source"));
        let folder = source(&home, &fixture, &delay)?;
        let (mut s, part, old) = here(&fixture)?;

        let names: Vec<String> = listed(&s, &folder)?.into_iter().map(|b| b.0).collect();
        assert_eq!(names, ["Low", "High", "Echo"], "in signal order, through the lanes");
        let contents = s.performance_contents(&folder, true)?;
        let quiet = contents.scenes.first().ok_or("no scene")?.id;
        assert_eq!(contents.scenes.iter().find(|x| x.id == contents.scene).map(|x| x.name.as_str()), Some("Loud"), "the scene it was saved in");
        let low = id_of(&s, &folder, "Low")?;

        // As it was saved, after Old: a plain copy, on, with none of its place there.
        let before = all(&mut s);
        let made = s.import_block(&folder, &low, None, part, END)?;
        assert_eq!(chain(&s), [old, made.node]);
        assert!(close(gain(&s, made.node)?, 0.8), "as saved: {}", gain(&s, made.node)?);
        assert!(s.enabled(made.node) && s.node_role(made.node).is_none() && s.off_mode(made.node) == OffMode::BypassTrails);
        assert!(s.macros().is_empty() && s.scenes().is_empty() && s.parts().len() == 1, "no controls, scenes or parts come");
        assert_eq!(s.graph().nodes().count(), 2, "nor its neighbors");
        assert_eq!(s.history().0, "Import Low");
        assert!(made.notes.is_empty() && made.missing_items.is_empty(), "{made:?}");
        blocks(&mut s, FRAMES, 2)?;
        assert!(s.undo()? && all(&mut s).0 == before.0 && s.history().0 == before.4 .0, "one undo step");
        assert!(s.redo()? && close(gain(&s, made.node)?, 0.8), "and back with its state");
        s.undo()?;

        // As a chosen scene has it, in the place of Old, whose wire and control target are said to go.
        let over = s.add_macro("Over", 0)?;
        s.set_macro_targets(over, &[MacroTarget { node: old, param: GAIN, ..MacroTarget::default() }])?;
        let echo = s.add("Aside", &delay, "")?;
        s.connect_audio(old, echo)?;
        s.commit()?;
        let made = s.import_block(&folder, &low, Some(quiet), part, BlockPlace::Replacing(old))?;
        blocks(&mut s, FRAMES, 2)?;
        assert_eq!(chain(&s), [made.node]);
        assert!(s.graph().node(old).is_none() && close(gain(&s, made.node)?, 0.2), "{}", gain(&s, made.node)?);
        assert_eq!(made.notes, ["the wire from Old to Aside was removed", "Over: a target on the old plugin was removed"]);
        assert!(close(f64::from(heard(&mut s)?), 0.2), "it plays, at that scene's level");
        s.undo()?;
        assert!(chain(&s) == [old] && s.macros().first().is_some_and(|m| m.targets.len() == 1), "undo puts Old back, control and all");

        // Into a lane.
        let split = s.add_split(part, 1, ChainPlace::default(), SplitKind::Copy, 0, 0)?;
        s.commit()?;
        let echo = id_of(&s, &folder, "Echo")?;
        let made = s.import_block(&folder, &echo, None, part, BlockPlace::At(0, ChainPlace { split, lane: 1 }))?;
        let lane = |s: &Rig| s.parts().first().and_then(|p| p.splits.first()?.lanes.get(1).map(|l| l.chain.clone())).unwrap_or_default();
        assert_eq!(lane(&s), [made.node]);
        let again = s.import_block(&folder, &low, None, part, BlockPlace::Replacing(made.node))?;
        assert_eq!(lane(&s), [again.node], "one in a lane is replaced there");
        assert!(failures(&s).is_empty(), "{}", failures(&s));
    }
    place("", 0);
    Ok(())
}

#[test]
fn a_block_of_a_sound_is_copied() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("blocks-sound")?;
    let [fixture] = bundle(&home, [fixture])?;
    place("", 0);
    let (mut s, part, old) = here(&fixture)?;
    s.set_parameter(old, GAIN, 0.3)?;
    blocks(&mut s, FRAMES, 2)?;
    s.save_part_as_sound(part, "Bell", false)?;
    let folder = home.path("home/Sounds/Bell.osound");

    let (mut s, part, old) = here(&fixture)?;
    let contents = s.performance_contents(&folder, true)?;
    assert!(matches!(contents.parts.as_slice(), [p] if p.name == "Bell" && p.id == 0 && p.blocks.len() == 1) && contents.scenes.is_empty(), "{contents:?}");
    let block = id_of(&s, &folder, "Old")?;
    let made = s.import_block(&folder, &block, None, part, BlockPlace::Replacing(old))?;
    assert!(chain(&s) == [made.node] && close(gain(&s, made.node)?, 0.3));
    let why = s.import_block(&folder, &block, Some(1), part, BlockPlace::Replacing(made.node)).err().unwrap_or_default();
    assert!(why.contains("no scene 1 there"), "{why}");
    Ok(())
}

/// A block that takes the place of one in a group is in the group, at its edges too, and undo puts the old one back in it (#65).
#[test]
fn a_block_that_replaces_one_of_a_group_is_in_the_group() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("blocks-group")?;
    let [fixture, delay] = bundle(&home, [fixture, delay])?;
    place("", 0);
    let folder = source(&home, &fixture, &delay)?;
    let (mut s, part, old) = here(&fixture)?;
    let echo = s.add("After", &delay, "")?;
    s.insert_into_part(part, 1, echo, ChainPlace::default())?;
    s.commit()?;
    s.add_group(part, ChainPlace::default(), 0, 1, "Both")?;
    s.commit()?;
    let group = |s: &Rig| s.parts().first().and_then(|p| p.groups.first()).map(|g| g.entries.clone()).unwrap_or_default();
    let block = id_of(&s, &folder, "Echo")?;
    let last = s.import_block(&folder, &block, None, part, BlockPlace::Replacing(echo))?.node;
    assert_eq!((chain(&s), group(&s)), (vec![old, last], vec![old, last]), "its last");
    s.undo()?;
    assert_eq!(group(&s), [old, echo]);
    let low = id_of(&s, &folder, "Low")?;
    let first = s.import_block(&folder, &low, None, part, BlockPlace::Replacing(old))?.node;
    assert_eq!((chain(&s), group(&s)), (vec![first, echo], vec![first, echo]), "its first");
    Ok(())
}

/// Each refusal says why and leaves the Performance, its history and its notices as they were.
#[test]
fn a_refused_block_changes_nothing() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("blocks-refused")?;
    let [fixture, delay] = bundle(&home, [fixture, delay])?;
    place("", 0);
    let folder = source(&home, &fixture, &delay)?;
    let document = Path::new(&folder).join("performance.json");
    let whole = std::fs::read_to_string(&document).map_err(|e| e.to_string())?;
    let (mut s, part, old) = here(&fixture)?;
    let low = id_of(&s, &folder, "Low")?;
    let before = all(&mut s);
    let asset = format!(r#""assets":[{{"library":"org.example.gone","path":"a.wav","sha256":"{}"}}],"was":"#, "0".repeat(64));
    let with_asset = whole.replace(r#""assets":[]"#, &asset).replace(r#","was":"#, "");
    let deep = format!("{}{}", "[".repeat(100), "]".repeat(100));
    type Case<'a> = (&'a str, String, &'a str, Option<u32>, u32, BlockPlace, &'a str);
    let cases: Vec<Case> = vec![
        ("no such block", whole.clone(), "node-99", None, part, END, "no block node-99 there"),
        ("a path for a block", whole.clone(), "../node-1", None, part, END, "no block ../node-1 there"),
        ("no such scene", whole.clone(), &low, Some(99), part, END, "no scene 99 there"),
        ("no such part", whole.clone(), &low, None, 99, END, "part"),
        ("past the chain", whole.clone(), &low, None, part, BlockPlace::At(9, ChainPlace::default()), "chain position out of range"),
        ("no such lane", whole.clone(), &low, None, part, BlockPlace::At(0, ChainPlace { split: 5, lane: 0 }), "unknown split"),
        ("replacing what is not there", whole.clone(), &low, None, part, BlockPlace::Replacing(999), "the node is not in this part"),
        ("another version", whole.replace(r#""version":"1""#, r#""version":"0.9""#), &low, None, part, END, "version 1 installed"),
        ("no such plugin", whole.replace(SYNTH, "org.example.gone"), &low, None, part, END, "cannot be imported"),
        ("no samples", with_asset, &low, None, part, END, "missing sound asset"),
        ("a newer format", whole.replace(r#""version":14"#, r#""version":15"#), &low, None, part, END, "unsupported format version"),
        ("not JSON", "{".into(), &low, None, part, END, "JSON"),
        ("too deep", deep, &low, None, part, END, ""),
        ("no nodes", whole.replace(r#""nodes":"#, r#""knots":"#), &low, None, part, END, "nodes"),
        ("a split in itself", whole.replacen(&format!(r#""chain":["{low}"]"#), r#""chain":[{"split":1}]"#, 1), &low, None, part, END, "there"),
    ];
    for (what, text, block, scene, part, to, says) in cases {
        assert!(what == "no such block" || text != whole || block != low || scene.is_some() || part == 99 || to != END, "{what}: the document is changed");
        std::fs::write(&document, text).map_err(|e| e.to_string())?;
        let why = s.import_block(&folder, block, scene, part, to).err().ok_or_else(|| format!("{what}: not refused"))?;
        assert!(why.contains(says), "{what}: {why}");
        assert_eq!(all(&mut s), before, "{what}");
        assert!(s.session_status().notices.is_empty(), "{what}");
    }
    std::fs::write(&document, &whole).map_err(|e| e.to_string())?;

    // Its saved state gone.
    let state = Path::new(&folder).join("nodes").join(&low);
    std::fs::rename(&state, Path::new(&folder).join("nodes/away")).map_err(|e| e.to_string())?;
    assert!(s.import_block(&folder, &low, None, part, END).is_err());
    assert_eq!(all(&mut s), before, "no state");
    std::fs::rename(Path::new(&folder).join("nodes/away"), &state).map_err(|e| e.to_string())?;

    // While another edit waits for its commit.
    s.add("Waiting", &fixture, SYNTH)?;
    assert!(s.import_block(&folder, &low, None, part, END).is_err_and(|e| e.contains("commit staged graph edits")));
    s.commit()?;
    assert!(s.import_block(&folder, &low, None, part, END).is_ok(), "the document itself is good");
    assert_eq!(chain(&s).first(), Some(&old));
    Ok(())
}

/// A block that shared its instance there comes with its own sound and without the instance's other one.
#[test]
fn a_block_that_shared_its_instance_comes_alone() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("blocks-shared")?;
    let [synth] = bundle(&home, [synth])?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let one = s.add("One", &synth, "")?;
    let two = share(&mut s, "Two", one)?;
    for (name, node, value) in [("A", one, 0.3), ("B", two, 0.7)] {
        let part = s.add_part(name, PartInput::default(), None)?;
        s.insert_into_part(part, 0, node, ChainPlace::default())?;
        s.commit()?;
        s.set_parameter(node, 1, value)?;
    }
    blocks(&mut s, FRAMES, 2)?;
    let folder = home.path("shared");
    s.save_performance(&folder)?;

    for (name, value) in [("One", 0.3), ("Two", 0.7)] {
        let mut s = session(FRAMES)?;
        let part = s.add_part("Here", PartInput::default(), None)?;
        s.commit()?;
        let block = id_of(&s, &folder, name)?;
        let made = s.import_block(&folder, &block, None, part, BlockPlace::At(0, ChainPlace::default()))?;
        blocks(&mut s, FRAMES, 2)?;
        assert_eq!(s.graph().nodes().count(), 1, "{name} alone");
        assert!(close(s.parameter(made.node, 1)?, value), "{name}: {}", s.parameter(made.node, 1)?);
        assert!(heard(&mut s)? > 0.0, "{name} sounds");
    }
    Ok(())
}

/// The package `org.kick.test` as installed: the fixture's plugin at `version`, and its init library in the role given.
fn record(home: &Home, plugin: &str, version: &str, role: &str) -> Res {
    let text = format!(
        r#"{{"format":"oscairn.packages","version":2,"packages":[{{"id":"org.kick.test","version":"1.0.0","kind":"package","repository":"","plugins":[{{"format":"clap","id":"{plugin}","version":"{version}"}}],"sha256":"","signers":[],"otherBuild":false,"needs":[],"name":"Kick","parts":[{{"kind":"library","role":"{role}","id":"org.kick.test.init","version":"1.0.0","platform":"","name":"Init","items":1,"installed":10,"listing":"aaaa"}}],"optional":[]}}]}}"#
    );
    std::fs::write(home.path("home/packages.json"), text).map_err(|e| e.to_string())
}
/// A Sound of one block at `value`, in the init library.
fn init_sound(home: &Home, plugin: (&str, &str), name: &str, param: u32, value: f64) -> Res<String> {
    let mut s = session(FRAMES)?;
    let node = s.add("Synth", plugin.0, plugin.1)?;
    let part = s.add_part(name, PartInput::default(), None)?;
    s.insert_into_part(part, 0, node, ChainPlace::default())?;
    s.commit()?;
    s.set_parameter(node, param, value)?;
    blocks(&mut s, FRAMES, 2)?;
    let id = s.save_part_as_sound(part, name, true)?.id;
    let library = home.path("home/Libraries/org.kick.test.init");
    std::fs::create_dir_all(format!("{library}/Sounds")).map_err(|e| e.to_string())?;
    std::fs::write(format!("{library}/library.json"), r#"{"format":"oscairn.library","version":1,"id":"org.kick.test.init","name":"Init"}"#).map_err(|e| e.to_string())?;
    std::fs::rename(home.path(&format!("home/Sounds/{name}.osound")), format!("{library}/Sounds/{name}.osound")).map_err(|e| e.to_string())?;
    Ok(id)
}
/// `graph.add` as a client asks for it.
fn add(s: &mut Rig, name: &str, path: &str, plugin: &str) -> Res<(u32, Value)> {
    let reply = ask(&mut JsonRpc::new(), s, "graph.add", &format!(r#"{{"name":"{name}","path":{},"pluginId":"{plugin}"}}"#, quote(path)));
    let r = result("graph.add", &reply)?;
    Ok((number(&r, "node")? as u32, r))
}

#[test]
fn a_new_block_starts_from_its_engines_init_sound() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("blocks-init")?;
    let [fixture, delay] = bundle(&home, [fixture, delay])?;
    for (name, worker, hosts) in placements() {
        eprintln!("in {name}");
        place(&worker, hosts);
        let _ = std::fs::remove_dir_all(home.path("home/Libraries"));
        init_sound(&home, (&fixture, SYNTH), "Another", GAIN, 0.9)?;
        let init = init_sound(&home, (&fixture, SYNTH), "Init", GAIN, 0.3)?;
        let string = |v: &Value, k: &str| match v.member(k) {
            Some(Value::String(t)) => t.clone(),
            _ => String::new(),
        };

        record(&home, SYNTH, "1", "required")?;
        let mut s = session(FRAMES)?;
        let part = s.add_part("Here", PartInput::default(), None)?;
        s.commit()?;
        let (node, r) = add(&mut s, "Synth", &fixture, SYNTH)?;
        assert_eq!(string(&r, "init"), init, "the one named Init of several: {r:?}");
        assert!(r.member("notice").is_none() && close(gain(&s, node)?, 0.3), "{r:?}: {}", gain(&s, node)?);
        s.insert_into_part(part, 0, node, ChainPlace::default())?;
        s.commit()?;
        blocks(&mut s, FRAMES, 2)?;
        assert!(close(gain(&s, node)?, 0.3) && heard(&mut s)? > 0.0);
        assert!(s.undo()? && s.graph().node(node).is_none(), "adding it is one step");
        assert!(s.redo()? && close(gain(&s, node)?, 0.3));
        let (other, r) = add(&mut s, "Echo", &delay, "")?;
        assert!(r.member("init").is_none() && s.graph().contains(other), "an engine with no package starts as it does by itself");

        // Not the init library of another version of the plugin, nor an optional library.
        for (version, role) in [("2", "required"), ("1", "optional")] {
            record(&home, SYNTH, version, role)?;
            let (node, r) = add(&mut session(FRAMES)?, "Synth", &fixture, SYNTH)?;
            assert!(node != 0 && r.member("init").is_none() && r.member("notice").is_none(), "{version} {role}: {r:?}");
        }

        // One whose state is gone: the block is there without it, and the reply says why.
        record(&home, SYNTH, "1", "required")?;
        std::fs::remove_dir_all(home.path("home/Libraries/org.kick.test.init/Sounds/Init.osound/nodes")).map_err(|e| e.to_string())?;
        let mut s = session(FRAMES)?;
        let (node, r) = add(&mut s, "Synth", &fixture, SYNTH)?;
        assert!(string(&r, "notice").starts_with("Its init Sound did not load") && r.member("init").is_none(), "{r:?}");
        assert!(close(gain(&s, node)?, 0.5) && s.graph().nodes().count() == 1, "at the plugin's own default");
    }
    place("", 0);
    Ok(())
}

/// Where parts share instances, a new block's init Sound is a sound of the instance that plays.
#[test]
fn a_new_block_joins_a_playing_instance_with_its_init_sound() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("blocks-init-shared")?;
    let [synth] = bundle(&home, [synth])?;
    place("", 0);
    init_sound(&home, (&synth, ""), "Init", 1, 0.7)?;
    let mut s = session(FRAMES)?;
    let first = s.add("First", &synth, "")?;
    let (plugin, version) = s.graph().node(first).map(|n| n.host.descriptor(|d| (d.id.to_string_lossy().into_owned(), d.version.to_string_lossy().into_owned()))).unwrap_or_default();
    s.set_parameter(first, 1, 0.2)?;
    s.commit()?;
    blocks(&mut s, FRAMES, 2)?;
    record(&home, &plugin, &version, "required")?;
    std::env::set_var("OSCAIRN_SHARING", "memory");
    let added = add(&mut s, "Second", &synth, &plugin);
    std::env::remove_var("OSCAIRN_SHARING");
    let (second, r) = added?;
    s.commit()?;
    blocks(&mut s, FRAMES, 2)?;
    assert!(r.member("init").is_some(), "{r:?}");
    let engine = |s: &Rig, n: u32| s.graph().node(n).and_then(|x| x.host.context()).map(|c| std::sync::Arc::as_ptr(&c.engine));
    assert!(engine(&s, second).is_some() && engine(&s, first) == engine(&s, second), "one instance");
    assert!(close(s.parameter(second, 1)?, 0.7) && close(s.parameter(first, 1)?, 0.2), "each its own sound");
    Ok(())
}

/// The request as a client sends it: its replies, and what it does not take.
#[test]
fn the_request_names_one_place() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("blocks-rpc")?;
    let [fixture, delay] = bundle(&home, [fixture, delay])?;
    place("", 0);
    let folder = source(&home, &fixture, &delay)?;
    let (mut s, part, old) = here(&fixture)?;
    let mut rpc = JsonRpc::new();
    let at = quote(&folder);
    let reply = ask(&mut rpc, &mut s, "performance.contents", &format!(r#"{{"directory":{at},"blocks":true}}"#));
    assert!(reply.contains(r#""blocks":[{"id":""#) && reply.contains(r#""name":"Low","plugin":"org.kick.test.synth","version":"1"}"#) && reply.contains(r#""scene":2"#), "{reply}");
    let reply = ask(&mut rpc, &mut s, "performance.contents", &format!(r#"{{"directory":{at}}}"#));
    assert!(!reply.contains("blocks") && !reply.contains(r#""scene":"#), "{reply}");
    let low = id_of(&s, &folder, "Low")?;
    let mut import = |rest: &str| ask(&mut rpc, &mut s, "performance.importBlock", &format!(r#"{{"directory":{at},"block":"{low}","part":{part}{rest}}}"#));
    for bad in ["", r#","index":0,"replace":1"#, r#","index":0,"split":1"#, r#","index":0,"lane":0"#, r#","index":-1"#, r#","index":0,"scene":"Quiet""#, r#","index":0,"extra":1"#] {
        let reply = import(bad);
        assert!(reply.contains("-32602"), "{bad}: {reply}");
    }
    let reply = import(&format!(r#","replace":{old},"scene":1"#));
    let r = result("performance.importBlock", &reply)?;
    assert!(reply.contains(r#""notes":[],"missingItems":[]"#), "{reply}");
    assert_eq!(chain(&s), [number(&r, "node")? as u32]);
    Ok(())
}

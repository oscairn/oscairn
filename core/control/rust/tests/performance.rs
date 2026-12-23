// SPDX-License-Identifier: AGPL-3.0-or-later
//! performance.cpp's checks the transcripts and the other tests do not make: what a save leaves out (held notes, a failed
//! save), what a load refuses (an engine key naming no node, a symlink, an ID with none after it), what a prepared Performance
//! keeps and re-reads, and the state a save takes (input.controls, a selection and an edit not yet rendered).
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::session::{Assignment, AssignmentKind, PartInput, GRAPH_INPUT, GRAPH_OUTPUT};
use std::path::Path;

const BLOCK: usize = 127;

fn instrument(s: &mut Rig, synth: &str) -> Res<u32> {
    let id = s.add("synth", synth, "")?;
    s.connect_notes(GRAPH_INPUT, id)?;
    s.connect_audio(id, GRAPH_OUTPUT)?;
    s.commit()?;
    Ok(id)
}
fn text(file: &Path) -> Res<String> {
    std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))
}
/// A saved document with `from` replaced, which it must hold.
fn edit(folder: &Path, from: &str, to: &str) -> Res {
    let file = folder.join("performance.json");
    let whole = text(&file)?;
    assert!(whole.contains(from), "{} holds {from}", file.display());
    std::fs::write(&file, whole.replace(from, to)).map_err(|e| e.to_string())
}
fn copy_folder(from: &Path, to: &Path) -> Res {
    let done = std::process::Command::new("cp").arg("-R").arg(from).arg(to).status().map_err(|e| e.to_string())?;
    assert!(done.success(), "{} is copied", from.display());
    Ok(())
}
fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Notes held at a save, and the tails they leave, are not part of what is saved: a fresh Session that loads it is silent.
#[test]
fn held_notes_and_tails_are_not_resurrected() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("performance-held")?;
    place("", 0);
    let mut original = session(BLOCK)?;
    instrument(&mut original, &synth)?;
    original.note(true, 55, 1.0, 0)?;
    let (l, _) = block(&mut original, BLOCK)?;
    assert!(peak(&l) > 0.0, "the note it holds sounds");
    original.save_performance(&home.path("held"))?;
    let mut held = session(BLOCK)?;
    held.load_performance(&home.path("held"), false)?;
    let (l, r) = block(&mut held, BLOCK)?;
    assert!(l.iter().chain(&r).all(|v| *v == 0.0), "held notes and tails are not resurrected");
    Ok(())
}

/// input.controls off is saved and comes back; on is the default and is left out of the document.
#[test]
fn input_controls_round_trip() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("performance-controls")?;
    place("", 0);
    let mut a = session(BLOCK)?;
    instrument(&mut a, &synth)?;
    a.set_input_controls(false);
    a.save_performance(&home.path("controls-off"))?;
    let mut cut = session(BLOCK)?;
    cut.load_performance(&home.path("controls-off"), false)?;
    assert!(!cut.input_controls(), "input.controls off round-trips through save and load");
    cut.set_input_controls(true);
    cut.save_performance(&home.path("controls-on"))?;
    let doc = |name: &str| text(&Path::new(&home.path(name)).join("performance.json"));
    assert!(doc("controls-off")?.contains(r#""controls":false"#) && !doc("controls-on")?.contains(r#""controls":false"#), "on is left out of the document");
    let mut whole = session(BLOCK)?;
    whole.set_input_controls(false);
    whole.load_performance(&home.path("controls-on"), false)?;
    assert!(whole.input_controls(), "controls back on are the default, also over a Session that had them off");
    Ok(())
}

/// A sound selected and a parameter edited with no block rendered between are what a save takes.
#[test]
fn a_pending_selection_and_edit_are_saved() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("performance-pending")?;
    place("", 0);
    let mut original = session(BLOCK)?;
    let n = instrument(&mut original, &synth)?;
    block(&mut original, BLOCK)?;
    let c = original.prepare_sound(n, "Pending", &[(1, 0.1), (4, 2.0)], "", "", "", "", "").map_err(|f| f.message)?;
    assert!(original.select_sound(n, c, -1).map_err(|f| f.message)? && original.set_parameter(n, 1, 0.37)?, "pending edit");
    original.save_performance(&home.path("pending"))?;
    let mut pending = session(BLOCK)?;
    pending.load_performance(&home.path("pending"), false)?;
    block(&mut pending, BLOCK)?;
    let n = node(&pending, "synth")?;
    assert_eq!(pending.parameter(n, 1)?, 0.37, "the edit persisted");
    let sounds = pending.sounds(n)?;
    assert_eq!(sounds.contexts.last().map(|c| c.selected_channels), Some(65535), "the selection persisted: {sounds:?}");
    Ok(())
}

/// A plugin that fails while its state is saved publishes nothing and leaves no staging folder.
#[test]
fn a_save_that_fails_in_a_plugin_publishes_nothing() -> Res {
    let Some([kick]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("performance-save-failure")?;
    place("", 0);
    let mut failing = session(BLOCK)?;
    failing.add("good", &kick, "org.kick.test.midi")?;
    let broken = failing.add("broken", &kick, "org.kick.test.save-failure")?;
    failing.commit()?;
    failing.set_parameter(broken, 7, 0.8)?;
    assert!(failing.save_performance(&home.path("incomplete")).is_err(), "the save fails with its plugin");
    assert!(!home.0.join("incomplete").exists(), "no partial Performance is published");
    let staging: Vec<_> = std::fs::read_dir(&home.0).map_err(|e| e.to_string())?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".oscairn-state-")).collect();
    assert!(staging.is_empty(), "the failed save's staging is cleaned up: {staging:?}");
    Ok(())
}

/// An engine key naming a node that is not there and a symlink inside the folder are refused, and the open graph stays.
#[cfg(unix)]
#[test]
fn an_engine_naming_no_node_and_a_symlink_are_refused() -> Res {
    let Some([synth, delay]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("performance-refused")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let n = s.add("synth", &synth, "")?;
    let d = s.add("delay", &delay, "")?;
    s.add_effect_context("long-echo", d)?;
    s.connect_notes(GRAPH_INPUT, n)?;
    s.connect_audio(n, d)?;
    s.connect_audio(d, GRAPH_OUTPUT)?;
    s.commit()?;
    let file = home.0.join("original");
    s.save_performance(&path(&file))?;
    let document = text(&file.join("performance.json"))?;
    assert!(document.contains("\"engine\":"), "the shared engine is named: {document}");
    let engine = document.split("\"engine\":\"").nth(1).and_then(|r| r.split('"').next()).ok_or("no engine")?.to_owned();
    let nodes = document.matches("\"id\":\"node-").count().max(3);
    for which in 0..2 {
        let bad = home.0.join(format!("bad{which}"));
        copy_folder(&file, &bad)?;
        if which == 0 {
            edit(&bad, &format!("\"engine\":\"{engine}\""), &format!("\"engine\":\"node-{}\"", nodes + 50))?;
        } else {
            std::os::unix::fs::symlink(file.join("performance.json"), bad.join("link")).map_err(|e| e.to_string())?;
        }
        let revision = s.revision();
        let why = s.load_performance(&path(&bad), false).err().unwrap_or_default();
        let reason = ["missing shared engine root", "invalid or oversized asset tree"][which];
        assert!(why.contains(reason), "bad{which} is refused for {reason}: {why}");
        assert_eq!(s.revision(), revision, "bad{which} changed nothing in the open graph");
    }
    s.load_performance(&path(&file), false)?;
    Ok(())
}

/// An ID of 4294967295 has none after it and is refused, saying so; a large one below loads and the next is its successor.
#[test]
fn top_ids_leave_one_after_them() -> Res {
    let home = Home::new("performance-ids")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let part = s.add_part("A", PartInput::default(), None)?;
    s.add_scene("S")?;
    s.add_macro("M", part)?;
    s.commit()?;
    let file = home.0.join("ids");
    s.save_performance(&path(&file))?;
    let document = text(&file.join("performance.json"))?;
    let mut checked = 0;
    for (kind, edits) in [
        ("part", vec![("\"id\":1,\"name\":\"A\",\"input\"", "\"id\":@,\"name\":\"A\",\"input\""), ("\"part\":1,", "\"part\":@,")]),
        ("scene", vec![("\"id\":1,\"name\":\"S\"", "\"id\":@,\"name\":\"S\""), ("\"scene\":1,", "\"scene\":@,")]),
        ("control", vec![("\"id\":1,\"part\":1,\"name\":\"M\"", "\"id\":@,\"part\":1,\"name\":\"M\"")]),
    ] {
        for id in ["4294967295", "4000000000"] {
            let copy = home.0.join(format!("ids-{kind}-{id}"));
            copy_folder(&file, &copy)?;
            for (from, to) in &edits {
                if document.contains(from) {
                    edit(&copy, from, &to.replace('@', id))?;
                    checked += 1;
                }
            }
            let mut t = session(BLOCK)?;
            let loaded = t.load_performance(&path(&copy), false);
            if id == "4294967295" {
                let why = loaded.err().ok_or(format!("a {kind} ID of {id} is refused"))?;
                assert!(why.contains("no ID after it"), "{kind}: {why}");
            } else {
                loaded.map_err(|e| format!("a large {kind} ID loads: {e}"))?;
                let next = match kind {
                    "part" => t.add_part("B", PartInput::default(), None)?,
                    "scene" => t.add_scene("T")?,
                    _ => t.add_macro("N", part)?,
                };
                assert_eq!(next, 4_000_000_001, "the next {kind} takes the ID after the largest");
            }
        }
    }
    assert!(checked >= 6, "the document's own text was edited: {document}");
    Ok(())
}

/// A prepared Performance is not loaded again by preparing it again; a plugin added meanwhile takes an ID after the prepared
/// ones and goes with the old Performance; one saved over since is read again; and it carries its controls' overrides.
#[test]
fn what_is_prepared_is_kept_and_read_again() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("performance-prepare")?;
    place("", 0);
    let file = home.0.join("original");
    let mut original = session(BLOCK)?;
    instrument(&mut original, &synth)?;
    original.set_tempo(137.0)?;
    original.save_performance(&path(&file))?;
    let mut a = session(BLOCK)?;
    let old = instrument(&mut a, &synth)?;
    block(&mut a, BLOCK)?;
    assert!(a.prepare_performance(&path(&file))?, "prepared ahead");
    block(&mut a, BLOCK)?;
    let loads = oscairn_clap_host::plugin_instances_loaded();
    assert!(a.prepare_performance(&path(&file))? && oscairn_clap_host::plugin_instances_loaded() == loads, "preparing the one prepared keeps it, loading nothing");
    let between = a.add("between", &synth, "")?;
    a.commit()?;
    block(&mut a, BLOCK)?;
    a.load_performance(&path(&file), false)?;
    let synth_now = node(&a, "synth")?;
    assert!(synth_now != old && synth_now < between, "the prepared ones' IDs come first: {old} {synth_now} {between}");
    assert!(a.node_name(old).is_none() && a.node_name(between).is_none(), "the old node IDs are invalid");

    // Saved over after it was prepared: the load reads it again.
    let resaved = home.0.join("resaved");
    copy_folder(&file, &resaved)?;
    assert!(a.prepare_performance(&path(&resaved))?, "prepared again");
    std::thread::sleep(std::time::Duration::from_millis(10));
    edit(&resaved, "\"tempo\":137", "\"tempo\":90")?;
    a.load_performance(&path(&resaved), false)?;
    block(&mut a, BLOCK)?;
    assert_eq!(a.transport_state().tempo, 90.0, "a Performance saved over since it was prepared is read again");

    // A prepared Performance carries its physical controls' overrides, as a direct load does.
    let synth_now = node(&a, "synth")?;
    a.assign("knob:1", Assignment { kind: AssignmentKind::Parameter, node: synth_now, param: 1, id: 0 }, 0, false)?;
    let assigned = home.0.join("assigned");
    a.save_performance(&path(&assigned))?;
    assert!(a.prepare_performance(&path(&assigned))?, "prepared with overrides");
    a.load_performance(&path(&assigned), false)?;
    let synth_now = node(&a, "synth")?;
    let overrides = a.assignments();
    assert!(overrides.len() == 1 && overrides[0].control == "knob:1" && overrides[0].target.node == synth_now, "overrides carried by the prepared one: {overrides:?}");
    assert!(!a.prepare_performance("")?, "letting go of a prepared one");
    Ok(())
}

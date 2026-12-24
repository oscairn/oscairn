// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! undo.cpp's checks the transcripts (undo.txt, control_edit_steps*.txt) and held_removed.rs do not make: a key held
//! through a plugin's removal and its undo, a replaced plugin undone, a fader drag as one step, a mid/side split undone and
//! redone with its nodes, and playing not being a change for the unsaved flag.
//! Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, PartInput, SplitKind, GRAPH_INPUT, GRAPH_OUTPUT};

const SYNTH: &str = "org.kick.test.synth";
const GAIN: u32 = 7;
const BLOCK: usize = 64;
fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}
/// Two blocks, the second's first sample.
fn heard(s: &mut Rig) -> Res<f64> {
    block(s, BLOCK)?;
    block(s, BLOCK).map(|(l, _)| f64::from(l[0]))
}

#[test]
fn undo_of_held_keys_replacements_drags_and_splits() -> Res {
    let Some([fixture, splitters]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_SPLITTERS"]) else { return Ok(()) };
    let _home = Home::new("undo")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let synth = s.add("synth", &fixture, SYNTH)?;
    let keys = s.add_part("Keys", PartInput::default(), None)?;
    s.insert_into_part(keys, 0, synth, ChainPlace::default())?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    s.set_parameter(synth, GAIN, 0.4)?;
    s.commit()?;

    // A key held through the removal and its undo: the plugin comes back silent, not sounding a note nothing can release; a
    // key pressed with the undo plays, and releases.
    let remove_held = |s: &mut Rig| -> Res {
        s.note(true, 62, 1.0, 0)?;
        assert!(near(heard(s)?, 0.4), "a held key sounds");
        s.remove_from_part(keys, synth)?;
        s.remove(synth, true)?;
        s.commit()?;
        heard(s)?;
        assert!(s.undo()?, "undo the removal under the held key");
        Ok(())
    };
    remove_held(&mut s)?;
    let silent = heard(&mut s)?;
    assert!(near(silent, 0.0), "back silent: {silent}");
    s.note(false, 62, 0.0, 0)?;
    block(&mut s, BLOCK)?;
    remove_held(&mut s)?;
    s.note(true, 64, 1.0, 0)?;
    assert!(near(heard(&mut s)?, 0.4), "a key pressed with the undo is not lost");
    s.note(false, 64, 0.0, 0)?;
    block(&mut s, BLOCK)?;
    assert!(near(f64::from(block(&mut s, BLOCK)?.0[0]), 0.0), "and releases");
    s.note(false, 62, 0.0, 0)?;
    block(&mut s, BLOCK)?;
    s.note(true, 60, 1.0, 0)?;
    assert!(near(heard(&mut s)?, 0.4), "a new note plays");
    s.note(false, 60, 0.0, 0)?;
    block(&mut s, BLOCK)?;

    // Replacing a plugin, undone: the old one comes back with its state.
    s.replace(synth, &fixture, SYNTH, "").map_err(|e| format!("{e:?}"))?;
    s.service()?;
    assert_eq!(s.history().0, "Replace synth", "the replacement is a step");
    heard(&mut s)?;
    assert!(!near(s.parameter(synth, GAIN)?, 0.4), "the new plugin starts from its defaults");
    s.undo()?;
    heard(&mut s)?;
    assert!(near(s.parameter(synth, GAIN)?, 0.4) && s.parts()[0].chain == [synth], "the old plugin is back, with its gain");
    s.note(true, 60, 1.0, 0)?;
    assert!(near(heard(&mut s)?, 0.4), "and plays");
    s.note(false, 60, 0.0, 0)?;
    block(&mut s, BLOCK)?;

    // A fader dragged: one step back to where it started.
    for level in [0.9, 0.8, 0.7, 0.6] {
        s.set_part_level(keys, level, false)?;
        s.commit()?;
    }
    assert_eq!(s.history().0, "Keys level", "a drag is one step");
    s.undo()?;
    assert!(near(s.parts()[0].level, 1.0), "back to where the drag started: {}", s.parts()[0].level);

    // A split with its own nodes: undone, its nodes go; redone, they come back with their modes.
    let (sp, jn) = (s.add("split", &splitters, "org.oscairn.split")?, s.add("join", &splitters, "org.oscairn.join")?);
    s.add_split(keys, 1, ChainPlace::default(), SplitKind::MidSide, sp, jn)?;
    s.commit()?;
    assert_eq!(s.parts()[0].splits.len(), 1, "a mid/side split");
    s.undo()?;
    assert!(s.parts()[0].splits.is_empty() && s.node_name(sp).is_none() && s.node_name(jn).is_none(), "undone with its nodes");
    s.redo()?;
    block(&mut s, BLOCK)?;
    assert!(s.parts()[0].splits.len() == 1 && s.node_name(sp).is_some() && s.parameter(sp, 1)? == 1.0, "redone with its mode");
    Ok(())
}

#[test]
fn playing_is_not_a_change() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("undo-unsaved")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    assert!(!s.performance_info().unsaved, "a new Untitled has nothing unsaved");
    let n = s.add("synth", &fixture, SYNTH)?;
    s.connect_notes(GRAPH_INPUT, n)?;
    s.connect_audio(n, GRAPH_OUTPUT)?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    assert!(s.performance_info().unsaved, "an edit is unsaved");
    s.save_performance(&home.path("u"))?;
    assert!(!s.performance_info().unsaved, "saved");
    s.note(true, 60, 1.0, 0)?;
    block(&mut s, BLOCK)?;
    s.note(false, 60, 0.0, 0)?;
    block(&mut s, BLOCK)?;
    assert!(!s.performance_info().unsaved, "playing is not a change");
    Ok(())
}

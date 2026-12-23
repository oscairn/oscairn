// SPDX-License-Identifier: AGPL-3.0-or-later
//! scene_save.cpp on the Rust Session: a scene recalled stages a value for every parameter it stored, and none may leave a
//! save refused ("parameter edits are still pending") once the engine has taken them, audio running or not; and a node on a
//! shared instance keeps its Output bus when a value is asked of it.
mod common;
use common::*;
use clap_sys::ext::params::{CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_READONLY};
use oscairn_clap_sys::oscairn_role::OSCAIRN_ROLE_OUTPUT_BUS;
use oscairn_control::session::{ChainPlace, PartInput};

const BLOCK: usize = 128;

/// Every automatable parameter that is not read only, low or high.
fn flip(s: &mut Rig, node: u32, high: bool) -> Res {
    for p in s.parameters(node)? {
        if p.flags & CLAP_PARAM_IS_READONLY == 0 && p.flags & CLAP_PARAM_IS_AUTOMATABLE != 0 {
            s.set_parameter(node, p.id, if high { p.maximum } else { p.minimum })?;
        }
    }
    Ok(())
}

/// Two scenes (of equal or different values) on every parameter of a sequencer and a synth, recalled four times and saved.
fn recall(sequencer: &str, synth: &str, home: &Home, audio: bool, same: bool) -> Res {
    place("", 0);
    let mut s = session(BLOCK)?;
    let q = s.add("seq", sequencer, "")?;
    let b = s.add("synth", synth, "")?;
    let lead = s.add_part("Lead", PartInput::default(), None)?;
    let groove = s.add_part("Groove", PartInput::default(), None)?;
    s.insert_into_part(lead, 0, b, ChainPlace::default())?;
    s.insert_into_part(groove, 0, q, ChainPlace::default())?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    flip(&mut s, q, false)?;
    flip(&mut s, b, false)?;
    block(&mut s, BLOCK)?;
    let first = s.add_scene("One")?;
    if !same {
        flip(&mut s, q, true)?;
        flip(&mut s, b, true)?;
        block(&mut s, BLOCK)?;
    }
    let second = s.add_scene("Two")?;
    for i in 0..4 {
        s.select_scene(if i % 2 == 1 { second } else { first })?;
        if audio {
            blocks(&mut s, BLOCK, 4)?;
        } else {
            s.service()?;
        }
        let at = home.path(&format!("{}-{}-{i}", if audio { "run" } else { "idle" }, if same { "equal" } else { "different" }));
        s.save_performance(&at).map_err(|why| format!("{}, {} scenes, recall {i}: {why}", if audio { "running" } else { "idle" }, if same { "equal" } else { "different" }))?;
    }
    Ok(())
}

#[test]
fn a_save_after_a_scene_recall_is_not_refused() -> Res {
    let Some([sequencer, synth]) = fixtures(["OSCAIRN_TEST_SEQUENCER", "OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("scene-save")?;
    for audio in [true, false] {
        for same in [false, true] {
            recall(&sequencer, &synth, &home, audio, same)?;
        }
    }
    Ok(())
}

/// A node sharing an instance keeps its bus: a value asked of its Output bus is taken and the node stays where it is, as a
/// scene stored with another bus recalls it. It is not left pending for good.
#[test]
fn a_shared_node_keeps_its_bus() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("scene-save-bus")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let first = s.add("first", &synth, "")?;
    let second = share(&mut s, "second", first)?;
    let one = s.add_part("One", PartInput::default(), None)?;
    let two = s.add_part("Two", PartInput::default(), None)?;
    s.insert_into_part(one, 0, first, ChainPlace::default())?;
    s.insert_into_part(two, 0, second, ChainPlace::default())?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    let bus = s.parameters(second)?.into_iter().find(|p| p.role == OSCAIRN_ROLE_OUTPUT_BUS).ok_or("a shared node has an Output bus")?.id;
    let kept = s.parameter(second, bus)?;
    s.set_parameter(second, bus, if kept == 3.0 { 4.0 } else { 3.0 })?;
    blocks(&mut s, BLOCK, 4)?;
    s.save_performance(&home.path("kept-bus")).map_err(|why| format!("an Output bus value asked of a shared node: {why}"))?;
    assert_eq!(s.parameter(second, bus)?, kept, "the node keeps its bus");
    Ok(())
}

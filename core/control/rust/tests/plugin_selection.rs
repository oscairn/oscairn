// SPDX-License-Identifier: AGPL-3.0-or-later
//! Replacing a node's plugin in a Session, as core/engine/tests/plugin_selection.cpp drove it: a plugin that cannot load is refused with the
//! audio and the revision unchanged, wires whose ports no longer fit stay unconnected and connect again when a synth returns, a replacement
//! clears the sound pool and old voices and accepts notes eight times over, pending graph edits and parameter mappings refuse it, and a mono
//! LV2 plugin with a preset replaces atomically. Scan isolation of a crashing plugin is in plugin_failures.rs.
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::{fixtures, place, Home, Res};
use oscairn_control::session::{Session, WireKind};
use oscairn_engine_core::graph::{GRAPH_INPUT, GRAPH_OUTPUT};

const FRAMES: usize = 512;

fn pair(synth: &str) -> Res<(Session, Session, u32, u32)> {
    let mut session = Session::new(48000.0, FRAMES as u32)?;
    let mut reference = Session::new(48000.0, FRAMES as u32)?;
    let a = session.add("synth", synth, "org.oscairn.basic-synth")?;
    let b = reference.add("synth", synth, "org.oscairn.basic-synth")?;
    for (s, n) in [(&mut session, a), (&mut reference, b)] {
        s.connect_notes(GRAPH_INPUT, n)?;
        s.connect_audio(n, GRAPH_OUTPUT)?;
        s.commit()?;
    }
    Ok((session, reference, a, b))
}

#[test]
fn replacing_a_plugin_is_atomic_keeps_its_wires_clears_the_pool_and_refuses_pending_edits_and_mappings() -> Res {
    let Some([synth, effect, sequencer]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_SEQUENCER"]) else { return Ok(()) };
    let _home = Home::new("plugin-selection")?;
    place("", 0);
    const ID: &str = "org.oscairn.basic-synth";
    let (mut session, mut reference, node, base) = pair(&synth)?;
    let (mut audio, mut ref_audio) = (session.take_audio().ok_or("no audio half")?, reference.take_audio().ok_or("no audio half")?);
    let (mut left, mut right, mut expected, mut scratch) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES], vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    macro_rules! render {
        () => {{
            session.service()?;
            reference.service()?;
            let ok = audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], FRAMES as u32) && ref_audio.process(&[expected.as_mut_ptr(), scratch.as_mut_ptr()], FRAMES as u32);
            assert!(ok, "render after replacement");
        }};
    }
    session.note(true, 60, 0.7, 0)?;
    reference.note(true, 60, 0.7, 0)?;
    render!();
    assert!(left.iter().any(|&v| v != 0.0), "the synth sounds before any replacement");
    let revision = session.revision();
    // A plugin that cannot load is refused: held audio is byte for byte the reference's and the revision stands.
    assert!(session.replace(node, "/missing/plugin.clap", ID, "").is_err(), "a plugin that cannot load is refused");
    render!();
    assert_eq!(left, expected, "a failed replacement preserves the held audio byte for byte");
    assert_eq!(session.revision(), revision, "a failed replacement leaves the revision unchanged");
    let _ = base;
    // RFC 0011: ports that do not fit are accepted; the wires that no longer fit stay, unconnected.
    let connected = |s: &Session, kind: WireKind| s.wires().iter().find(|w| w.kind == kind).map(|w| w.connected).expect("a wire of the kind");
    session.replace(node, &effect, "org.oscairn.delay", "").map_err(|e| format!("{e:?}"))?;
    assert!(session.wires().len() == 2 && !connected(&session, WireKind::Notes) && connected(&session, WireKind::Audio), "an effect in the synth's place keeps its note wire, unconnected");
    session.replace(node, &sequencer, "org.oscairn.step-sequencer", "").map_err(|e| format!("{e:?}"))?;
    assert!(session.wires().len() == 2 && !connected(&session, WireKind::Audio), "a sequencer in its place keeps the audio wire, unconnected");
    session.replace(node, &synth, ID, "").map_err(|e| format!("{e:?}"))?;
    assert!(connected(&session, WireKind::Notes) && connected(&session, WireKind::Audio), "both wires connect again when a synth returns");
    // A replacement clears the sound pool, a pending parameter edit and the old voices.
    session.set_parameter(node, 1, 0.01)?;
    session.replace(node, &synth, ID, "").map_err(|e| format!("{e:?}"))?;
    render!();
    assert!(session.sounds(node)?.contexts.len() == 1 && session.parameter(node, 1)? == 1.0, "replacement clears the old sound pool and pending parameter edits");
    assert!(left.iter().all(|&v| v == 0.0), "old voices stop on an explicit replacement");
    for i in 0..8 {
        session.replace(node, &synth, ID, "").map_err(|e| format!("{e:?}"))?;
        session.note(true, 60, 0.7, 0)?;
        render!();
        assert!(left.iter().any(|&v| v != 0.0), "repeated replacement {i} accepts new notes");
    }
    // Pending topology edits refuse it; so does a parameter mapping on the node.
    let seq = session.add("sequencer", &sequencer, "org.oscairn.step-sequencer")?;
    assert!(session.replace(node, &synth, ID, "").is_err(), "replacement refuses pending topology edits");
    session.map_parameter(seq, 0, node, 1)?;
    session.commit()?;
    render!();
    assert!(session.replace(node, &synth, ID, "").is_err(), "numeric parameter IDs are never silently mapped to another plugin");
    session.unmap_parameter(seq, 0);
    session.commit()?;
    render!();
    session.replace(node, &synth, ID, "").map_err(|e| format!("{e:?}"))?;
    Ok(())
}

#[cfg(feature = "lv2")]
#[test]
fn a_mono_lv2_plugin_replaces_with_its_preset_prepared_and_a_bad_preset_leaves_the_audio_alone() -> Res {
    let Some([synth, lv2]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_LV2"]) else { return Ok(()) };
    let _home = Home::new("plugin-selection-lv2")?;
    place("", 0);
    const LV2: &str = "urn:oscairn:test:instrument";
    let (mut session, _reference, node, _) = pair(&synth)?;
    let mut audio = session.take_audio().ok_or("no audio half")?;
    let (mut left, mut right) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    macro_rules! render {
        () => {{
            session.service()?;
            assert!(audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], FRAMES as u32), "render");
        }};
    }
    session.replace(node, &lv2, LV2, "urn:oscairn:test:instrument-preset").map_err(|e| format!("{e:?}"))?;
    session.note(true, 60, 0.7, 0)?;
    render!();
    assert_eq!(session.parameter(node, 0)?, 0.75, "the LV2 preset is prepared before the atomic replacement");
    assert!(left == right && left[400] > 0.1, "a mono LV2 output remaps to both stereo channels");
    let before = left.clone();
    assert!(session.replace(node, &lv2, LV2, "urn:missing-preset").is_err(), "an invalid replacement preset is rejected");
    render!();
    assert_eq!(left, before, "a failed preset leaves the live audio unchanged");
    session.replace(node, &synth, "org.oscairn.basic-synth", "").map_err(|e| format!("{e:?}"))?;
    render!();
    Ok(())
}

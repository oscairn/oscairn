// SPDX-License-Identifier: AGPL-3.0-or-later
//! An audio input that sounds through a Performance switch (#880): what the switch begins, ends or turns up or down ramps over
//! 5 ms, sample for sample from the last one before it, on the way straight to the outputs and through a plugin that stays.
#![allow(clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_control::session::{InputKind, PartInput, SessionAudio};
use oscairn_control::Session;
use oscairn_engine_core::graph::Port;

const INPUT: f32 = 0.5;
/// The steepest a 5 ms ramp over the whole input is, and as much again: a block's end rounds it.
const STEEPEST: f32 = 2.0 * INPUT / 240.0;

fn rig() -> Res<Rig> {
    let mut s = Session::with_layout(48000.0, FRAMES as u32, vec![Port { id: 0, channels: 2 }], vec![Port { id: 0, channels: 2 }])?;
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}
/// Blocks of the input at a constant, the left output added to `heard`.
fn play(audio: &mut SessionAudio, blocks: usize, heard: &mut Vec<f32>) {
    let input = [INPUT; FRAMES];
    for _ in 0..blocks {
        let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
        let outputs = [l.as_mut_ptr(), r.as_mut_ptr()];
        let ok = forbid_allocation(|| audio.process_with(&[input.as_ptr(), input.as_ptr()], &outputs, FRAMES as u32, &[], &[], &[]));
        assert!(ok, "the block is played");
        heard.extend(l);
    }
}
/// Saves a Performance with one part that plays the input at `level` through `effect`, or none.
fn saved(home: &Home, name: &str, level: Option<f64>, effect: Option<&str>) -> Res<String> {
    let mut s = rig()?;
    if let Some(level) = level {
        let part = s.s.add_part("Input", PartInput { kind: InputKind::Audio, ..Default::default() }, None)?;
        if let Some(path) = effect {
            let node = s.s.add("effect", path, "org.oscairn.test.audio-ports")?;
            s.s.insert_into_part(part, 0, node, Default::default())?;
        }
        s.s.set_part_level(part, level, false)?;
        s.s.commit()?;
    }
    let path = home.path(name);
    s.s.save_performance(&path)?;
    Ok(path)
}
/// Loads each Performance while the input sounds; it plays at `wanted` times the input after.
fn switches(s: &mut Rig, to: &[(&str, f32)]) -> Res {
    let mut heard = Vec::new();
    for (i, &(path, wanted)) in to.iter().enumerate() {
        s.s.load_performance(path, false)?;
        assert_eq!(failures(&s.s), "");
        let from = heard.len().saturating_sub(1); // the last sample before the switch
        for _ in 0..8 {
            play(&mut s.audio, 4, &mut heard);
            s.s.service()?;
        }
        let now = heard.get(from..).unwrap_or_default();
        let last = now.last().copied().unwrap_or_default();
        assert!((last - wanted * INPUT).abs() < 1e-6, "switch {i} plays {last}");
        if i > 0 {
            let step = now.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
            assert!(step <= STEEPEST, "switch {i} steps by {step}");
            let (low, high) = (now[0].min(last) - 1e-6, now[0].max(last) + 1e-6);
            assert!(now.iter().all(|x| (low..=high).contains(x)), "switch {i} leaves the way from {} to {last}", now[0]);
        }
    }
    Ok(())
}

#[test]
fn an_input_a_switch_begins_ends_or_keeps_ramps_as_an_edit_does() -> Res {
    let home = Home::new("switch-input")?;
    place("", 0);
    let (full, half, none) = (saved(&home, "full", Some(1.0), None)?, saved(&home, "half", Some(0.5), None)?, saved(&home, "none", None, None)?);
    let mut s = rig()?;
    switches(&mut s, &[(&none, 0.0), (&full, 1.0), (&none, 0.0), (&half, 0.5), (&full, 1.0), (&full, 1.0), (&half, 0.5), (&none, 0.0)])
}

#[test]
fn a_plugin_kept_through_a_switch_hears_the_input_go_on() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_AUDIO_PORTS"]) else { return Ok(()) };
    let home = Home::new("switch-input-kept")?;
    let full = {
        place("", 0);
        saved(&home, "full", Some(1.0), Some(&fixture))?
    };
    let mut s = rig()?;
    let mut heard = Vec::new();
    s.s.load_performance(&full, false)?;
    play(&mut s.audio, 40, &mut heard);
    let level = heard.last().copied().unwrap_or_default() / INPUT;
    assert!(level > 0.0, "the effect plays the input");
    switches(&mut s, &[(&full, level), (&full, level)])
}

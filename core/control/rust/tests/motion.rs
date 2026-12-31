// SPDX-License-Identifier: AGPL-3.0-or-later
//! motion.cpp on the Rust Session: a motion sequence set in a Performance (#564), the motion sequencer's lanes
//! (plugins/motion-sequencer) through controls, saved, loaded and played with the transport stopped, in the engine, in workers and in
//! plugin hosts. The fixture's instrument plays exactly its gain while a note is held, so each output is a parameter's value at
//! every sample. A Super Knob sequence moves two parameters, each over its own range; a Part's lane moves one of its own; a switch a
//! Part and one for them all; another sequence in a scene; the tempo.
mod common;
use common::{fixtures, node, place, placements, session, Home, Res, Rig};
use oscairn_control::session::{MacroTarget, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_control::Session;
use oscairn_engine_core::graph::{Connection, Port};
use oscairn_engine_core::Event;

const RATE: f64 = 48000.0;
const BLOCK: usize = 100; // no step starts with a block
const GAIN: u32 = 7; // the fixture's
// The motion sequencer's (plugins/README.md).
const SWITCH: u32 = 1;
const SYNC: u32 = 3;
const SPEED: u32 = 4;
const LENGTH: u32 = 11;
const CURVE_A: u32 = 17;
const STEP_1: u32 = 19;
/// Where the key goes down, and a 1/16 at 120 BPM, in samples.
const NOTE: usize = 1040;
const SIXTEENTH: usize = 6000;
type Steps = [f64; 4];
const KNOB: Steps = [0.25, 1.0, 0.5, 0.0];
const LANE: Steps = [0.1, 0.9, 0.3, 0.7];
const OTHER: Steps = [0.8, 0.2, 0.6, 0.4];

/// A Session with two outputs, Main and B.
fn two_outputs() -> Res<Rig> {
    let folders = session(BLOCK)?.bundled_plugins().to_vec();
    let ports = vec![Port { id: 0, channels: 2 }, Port { id: 1, channels: 2 }];
    let mut s = Session::with_layout(RATE, BLOCK as u32, Vec::new(), ports)?;
    s.set_bundled_plugins(folders);
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}
fn set_steps(s: &mut Rig, node: u32, values: &Steps) -> Res {
    s.set_parameter(node, LENGTH, 4.0)?;
    s.set_parameter(node, CURVE_A, 1.0)?; // Hold
    for (param, value) in (STEP_1..).zip(values) {
        s.set_parameter(node, param, *value)?;
    }
    Ok(())
}
/// `seconds` of both outputs' left channels; `down`: the key pressed at sample NOTE.
fn render(s: &mut Rig, seconds: f64, down: bool) -> Res<[Vec<f32>; 2]> {
    let mut got = [Vec::new(), Vec::new()];
    let on = [Event::midi_at(0x90, 60, 100, (NOTE % BLOCK) as u32, 0)];
    for at in 0..(seconds * RATE) as usize / BLOCK {
        s.service()?;
        let [mut l, mut r, mut bl, mut br] = [[0.0_f32; BLOCK]; 4];
        let events: &[Event] = if down && at == NOTE / BLOCK { &on } else { &[] };
        assert!(s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr(), bl.as_mut_ptr(), br.as_mut_ptr()], BLOCK as u32, events, &[], &[]), "render");
        for (whole, block) in got.iter_mut().zip([l, bl]) {
            whole.extend(block);
        }
    }
    Ok(got)
}
/// One output at the first, a middle and the last sample of each step from NOTE: low + range * the step's value.
fn follows(x: &[f32], step: usize, values: &Steps, low: f64, range: f64, what: &str) {
    let mut played = 0;
    for (k, (block, value)) in x.get(NOTE..).unwrap_or_default().chunks_exact(step).zip(values.iter().cycle()).enumerate() {
        for at in [0, step / 2, step - 1] {
            let (got, want) = (block.get(at).map_or(f64::NAN, |&v| f64::from(v)), low + range * value);
            assert!((got - want).abs() <= 1e-6, "{what}: sample {} (step {k}) is {got}, not {want}", NOTE + k * step + at);
        }
        played += 1;
    }
    assert!(played >= 4, "{what}: whole steps played");
}
/// The Performance: (its folder, the Part's switch, the one for all, the second scene).
fn save(home: &Home, name: &str, motion: &str, fixture: &str) -> Res<(String, u32, u32, u32)> {
    let mut s = two_outputs()?;
    let (a, b) = (s.add("a", fixture, "")?, s.add("b", fixture, "")?);
    let (knob_lane, part_lane) = (s.add("knobLane", motion, "")?, s.add("partLane", motion, "")?);
    for node in [a, b, knob_lane, part_lane] {
        s.connect_notes(GRAPH_INPUT, node)?;
    }
    for (node, port) in [(a, 0), (b, 1)] {
        s.connect_route(&Connection { from: (node, 0, 0), to: (GRAPH_OUTPUT, port, 0), channels: 1, gain: 1.0, live: [0; 4] })?;
    }
    set_steps(&mut s, knob_lane, &KNOB)?;
    set_steps(&mut s, part_lane, &LANE)?;
    // The Super Knob's targets, one falling, and its sequence; the Part's lane, on top of it at A (a relative target adds its point less .5).
    let gain = |node, start, end, relative| MacroTarget { node, param: GAIN, start, end, relative, ..MacroTarget::default() };
    let (super_knob, lane) = (s.add_macro("Super Knob", 0)?, s.add_macro("Lane 1", 0)?);
    s.set_macro_targets(super_knob, &[gain(a, 0.2, 0.4, false), gain(b, 0.6, 0.2, false)])?;
    s.set_macro_targets(lane, &[gain(a, 0.5, 0.6, true)])?;
    s.set_macro_source(super_knob, knob_lane, 0)?;
    s.set_macro_source(lane, part_lane, 0)?;
    // The switches: the Part's own, and the one for all, which only turns off what it holds.
    let switch = |node| MacroTarget { node, param: SWITCH, end: 1.0, ..MacroTarget::default() };
    let (part_switch, all_switch) = (s.add_macro("Part motion", 0)?, s.add_macro("Motion", 0)?);
    s.set_macro_targets(part_switch, &[switch(part_lane)])?;
    s.set_macro_targets(all_switch, &[switch(knob_lane), switch(part_lane)])?;
    s.commit()?;
    s.set_macro(part_switch, 1.0)?;
    s.set_macro(all_switch, 1.0)?;
    // The other sequence, in a scene of its own.
    let first = s.add_scene("One")?;
    set_steps(&mut s, knob_lane, &OTHER)?;
    let second = s.add_scene("Two")?;
    s.select_scene(first)?;
    let folder = home.path(name);
    s.save_performance(&folder)?;
    Ok((folder, part_switch, all_switch, second))
}
/// A at every step of both lanes: the Super Knob's range and the Part's lane on top.
fn sum(knob: &Steps, lane: &Steps) -> Steps {
    let mut x = *knob;
    for (x, lane) in x.iter_mut().zip(lane) {
        *x = 0.2 + 0.2 * *x + 0.1 * lane;
    }
    x
}

#[test]
fn a_motion_sequence_in_a_performance_moves_its_parameters_step_by_step() -> Res {
    let Some([motion, fixture]) = fixtures(["OSCAIRN_TEST_MOTION", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("motion")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000");
    for (name, worker, hosts) in placements() {
        place(&worker, hosts);
        let (saved, part_switch, all_switch, second) = save(&home, name, &motion, &fixture)?;
        let play = |prepare: &dyn Fn(&mut Rig) -> Res| -> Res<[Vec<f32>; 2]> {
            let mut s = two_outputs()?;
            s.load_performance(&saved, false)?;
            prepare(&mut s)?;
            render(&mut s, 0.25, false)?; // it settles; the lanes run before any note
            render(&mut s, 1.5, true)
        };
        let still = [0.0; 4];
        let [a, b] = play(&|_| Ok(()))?;
        follows(&a, SIXTEENTH, &sum(&KNOB, &LANE), 0.0, 1.0, &format!("{name}, loaded, A under both lanes"));
        follows(&b, SIXTEENTH, &KNOB, 0.6, -0.4, &format!("{name}, loaded, B under the Super Knob"));
        let [_, b] = play(&|s| s.set_tempo(150.0))?;
        follows(&b, SIXTEENTH * 4 / 5, &KNOB, 0.6, -0.4, &format!("{name}, another tempo"));
        let [a, b] = play(&|s| s.set_macro(part_switch, 0.0))?;
        follows(&a, SIXTEENTH, &sum(&KNOB, &still), 0.0, 1.0, &format!("{name}, the Part's switch off, A"));
        follows(&b, SIXTEENTH, &KNOB, 0.6, -0.4, &format!("{name}, the Part's switch off, B"));
        let [a, b] = play(&|s| s.set_macro(all_switch, 0.0))?;
        follows(&a, SIXTEENTH, &still, 0.2, 1.0, &format!("{name}, every lane off, A"));
        follows(&b, SIXTEENTH, &still, 0.6, 1.0, &format!("{name}, every lane off, B"));
        let [_, b] = play(&|s| s.select_scene(second))?;
        follows(&b, SIXTEENTH, &OTHER, 0.6, -0.4, &format!("{name}, the other scene"));
        let [_, b] = play(&|s| {
            let lane = node(s, "knobLane")?;
            s.set_parameter(lane, SYNC, 0.0)?;
            s.set_parameter(lane, SPEED, 10.0)?;
            Ok(())
        })?;
        follows(&b, (RATE / 10.0) as usize, &KNOB, 0.6, -0.4, &format!("{name}, free"));
    }
    Ok(())
}

/// Regression test for #1029: when the audio thread runs Block 0 immediately after `load_performance` (before the next
/// `service()` tick), a bipolar Motion Sequencer resting at 0.5 with `AMPLITUDE = 0` emits 0.5 on Block 0 and sleeps.
/// Settling lane-driven controls must happen before publishing the replacement graph (not via `Session::pending` after
/// `publish_replacement`), otherwise `service()` clobbers the target back to the control's saved `value = 0.0`.
#[test]
fn bipolar_resting_motion_lane_survives_block_zero_before_service() -> Res {
    let Some([motion, fixture]) = fixtures(["OSCAIRN_TEST_MOTION", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    const POLARITY: u32 = 8;
    const AMPLITUDE: u32 = 9;
    let home = Home::new("motion-1029")?;
    place("", 0);
    let mut s = two_outputs()?;
    let (inst, lane) = (s.add("inst", &fixture, "")?, s.add("lane", &motion, "")?);
    s.connect_notes(GRAPH_INPUT, inst)?;
    s.connect_notes(GRAPH_INPUT, lane)?;
    s.connect_route(&Connection { from: (inst, 0, 0), to: (GRAPH_OUTPUT, 0, 0), channels: 1, gain: 1.0, live: [0; 4] })?;
    s.set_parameter(lane, SWITCH, 1.0)?;
    s.set_parameter(lane, POLARITY, 1.0)?; // bipolar: rests at 0.5
    s.set_parameter(lane, AMPLITUDE, 0.0)?; // stays at rest 0.5 even on notes
    let ctrl = s.add_macro("Motion Lane 1", 0)?;
    s.set_macro_targets(ctrl, &[MacroTarget { node: inst, param: GAIN, start: 0.0, end: 1.0, relative: false, ..MacroTarget::default() }])?;
    s.set_macro_source(ctrl, lane, 0)?;
    s.commit()?;
    // Saved control value is 0.0 (as in Artificial Colors), different from bipolar rest 0.5.
    s.set_macro(ctrl, 0.0)?;
    let folder = home.path("bipolar-rest");
    s.save_performance(&folder)?;

    let mut loaded = two_outputs()?;
    loaded.load_performance(&folder, false)?;
    // Before any audio block runs, the settled target is at the control's saved value (0.0).
    let loaded_inst = node(&loaded, "inst")?;
    assert!((loaded.parameter(loaded_inst, GAIN)? - 0.0).abs() <= 1e-6, "settled before Block 0");

    // Simulate the real audio thread running Block 0 BEFORE the next `service()` tick.
    let [mut l, mut r, mut bl, mut br] = [[0.0_f32; BLOCK]; 4];
    assert!(loaded.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr(), bl.as_mut_ptr(), br.as_mut_ptr()], BLOCK as u32, &[], &[], &[]));
    // Now the control thread ticks `service()` — this must NOT clobber Block 0's 0.5 back to 0.0.
    loaded.service()?;
    let on = [Event::midi_at(0x90, 60, 100, 0, 0)];
    let mut level = 0.0_f32;
    for at in 0..8 {
        loaded.service()?;
        let events: &[Event] = if at == 0 { &on } else { &[] };
        assert!(loaded.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr(), bl.as_mut_ptr(), br.as_mut_ptr()], BLOCK as u32, events, &[], &[]));
        level = l[BLOCK - 1];
    }
    assert!((f64::from(level) - 0.5).abs() <= 1e-5, "expected bipolar rest 0.5 after Block 0 + service(), got {level}");
    Ok(())
}

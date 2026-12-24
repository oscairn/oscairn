// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! parts.cpp's scene and part-state checks that are heard: a scene recalling part levels and mutes with the held note sounding
//! through, a scope of mutes only, a full pending store not blocking a scene, plugins switched off ringing out, a glide's levels
//! along each curve, a beat wait, a control morphing between scenes, a Performance change beside a ringing one, a part's mute,
//! input and plugin off in a scene, a plugin or note wire switched off and on, and a Performance auditioned over a held note.
//! Its own test binary: the environment and the data folder are the process's.
mod common;
use common::*;
use oscairn_control::session::{
    Launch, MacroTarget, PartInput, PerformanceInfo, SceneCurve, TargetKind, Wire, WireKind, COMMAND_CAPACITY, GRAPH_INPUT, SCENE_KINDS,
};

const GAIN: u32 = 7;
const SYNTH: &str = "org.kick.test.synth";
const EFFECT: &str = "org.kick.test.effect";
// Scene::Kind's bits, by SCENE_KINDS' order.
const ENABLED: u32 = 1;
const MUTES: u32 = 2;
const MAPPINGS: u32 = 16;
const EVERYTHING: u32 = 63;

fn near(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() < 1e-6
}
/// One block's left channel.
fn run(s: &mut Rig) -> Res<Vec<f32>> {
    Ok(block(s, FRAMES)?.0)
}
/// A plugin switched on or off fades over the engine's 5 ms ramp: blocks past it.
fn faded(s: &mut Rig) -> Res<Vec<f32>> {
    for _ in 0..5 {
        run(s)?;
    }
    run(s)
}
/// Blocks for `seconds`; the last one's left channel.
fn run_for(s: &mut Rig, seconds: f64) -> Res<Vec<f32>> {
    let mut x = Vec::new();
    for _ in 0..(48000.0 * seconds / FRAMES as f64) as usize {
        x = run(s)?;
    }
    Ok(x)
}
/// Silence for three seconds, while `ringing` still says something rings.
fn ring_out(s: &mut Rig, ringing: impl Fn(&Rig) -> bool) -> Res {
    for _ in 0..(48000.0 * 3.2 / FRAMES as f64) as usize {
        if !ringing(s) {
            break;
        }
        run(s)?;
    }
    Ok(())
}
/// A part's note input wire.
fn input_wire(s: &Rig, part: u32) -> u32 {
    s.wires().iter().find(|w| w.part == part && w.kind == WireKind::Notes && w.from == GRAPH_INPUT).map_or(0, |w| w.id)
}
/// The nodes of the Performance open, not the last one's ringing out beside it.
fn mine(s: &Rig) -> usize {
    s.graph().nodes().filter(|(id, _)| !s.leaving().contains(id)).count()
}
fn two_parts(s: &mut Rig, fixture: &str, gains: [f64; 2]) -> Res<(u32, u32, u32, u32)> {
    let (a, b) = (s.add("a", fixture, SYNTH)?, s.add("b", fixture, SYNTH)?);
    s.set_parameter(a, GAIN, gains[0])?;
    s.set_parameter(b, GAIN, gains[1])?;
    let (pa, pb) = (s.add_part("A", PartInput::default(), None)?, s.add_part("B", PartInput::default(), None)?);
    s.insert_into_part(pa, 0, a, Default::default())?;
    s.insert_into_part(pb, 0, b, Default::default())?;
    Ok((a, b, pa, pb))
}

// Scenes recall part levels and mutes and the parameters; the held note sounds through every change; a scope of mutes alone leaves
// levels and parameters; a pending store full to its limit does not stop a scene.
#[test]
fn scenes_recall_levels_and_mutes_heard() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("scenes-heard")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (_, b, pa, pb) = two_parts(&mut s, &fixture, [0.25, 0.5])?;
    let a = node(&s, "a")?;
    s.commit()?;
    run(&mut s)?;
    let verse = s.add_scene("Verse")?; // A .25, B .5
    s.set_part_level(pa, 0.5, false)?;
    s.set_part_level(pb, 1.0, true)?;
    s.set_parameter(b, GAIN, 0.75)?;
    s.commit()?;
    run(&mut s)?;
    let chorus = s.add_scene("Chorus")?; // A at half, B muted with gain .75
    assert!(s.scenes().len() == 2 && s.selected_scene() == chorus, "two scenes, the last stored selected");
    assert_eq!(SCENE_KINDS[1], "mutes");
    assert_eq!(s.scenes()[0].scope, EVERYTHING, "a scene applies everything by default");
    s.note(true, 60, 1.0, 0)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.125), "chorus: A at half, B muted: {}", x[0]);
    s.select_scene(verse)?;
    let x = run(&mut s)?;
    assert!(near(x[FRAMES - 1], 0.75), "verse: both at full, B's gain back to .5 (every automatable parameter): {}", x[FRAMES - 1]);
    // Switching back and forth while the note is held never goes silent.
    let mut gap = false;
    for i in 0..6 {
        s.select_scene(if i % 2 == 1 { verse } else { chorus })?;
        for _ in 0..3 {
            gap = gap || run(&mut s)?[0] <= 0.0;
        }
    }
    assert!(!gap, "the held note sounds through every scene change");
    s.select_scene(chorus)?;
    run(&mut s)?;
    s.set_part_level(pb, 1.0, false)?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x[FRAMES - 1], 0.125 + 0.75), "B unmuted with the chorus gain: {}", x[FRAMES - 1]);
    // A parameter set aside: no scene touches it; taken back, it gets its current value in every scene.
    s.set_scene_untouched(vec![(b, GAIN)])?;
    s.select_scene(verse)?;
    let x = run(&mut s)?;
    assert!(near(s.parameter(b, GAIN)? as f32, 0.75) && near(x[FRAMES - 1], 0.25 + 0.75), "B's gain left alone by the verse: {}", x[FRAMES - 1]);
    s.set_scene_untouched(vec![])?;
    for sc in s.scenes() {
        assert!(sc.values.iter().any(|v| v.0 == (b, GAIN) && (v.1 - 0.75).abs() < 1e-6), "taken back at its current value in {}", sc.name);
    }
    assert!(s.set_scene_untouched(vec![(a, GAIN), (a, GAIN)]).is_err(), "a parameter listed twice is refused");
    // Scope: a chorus that only mutes leaves levels and parameters as they are.
    s.select_scene(verse)?;
    s.set_parameter(b, GAIN, 0.5)?;
    s.store_scene(verse)?;
    s.set_scene_scope(chorus, MUTES)?;
    s.select_scene(chorus)?;
    let x = run(&mut s)?;
    assert!(near(x[FRAMES - 1], 0.25), "the chorus mutes B, A stays at full: {}", x[FRAMES - 1]);
    assert!(s.set_scene_scope(chorus, 64).is_err(), "an unknown kind is refused");
    s.set_scene_scope(chorus, EVERYTHING)?;
    // A full pending store does not stop a scene: its values wait their turn.
    s.set_parameter(a, GAIN, 0.1)?;
    run(&mut s)?;
    run(&mut s)?; // a's gain away from the chorus's .25
    let mut queued = 0;
    while queued <= COMMAND_CAPACITY + 8 && s.parameter_gesture(b, GAIN, queued % 2 == 0)? {
        queued += 1;
    }
    assert_eq!(queued, COMMAND_CAPACITY, "the pending store filled");
    s.select_scene(chorus)?;
    let mut x = Vec::new();
    for _ in 0..400 {
        x = run(&mut s)?;
    }
    assert!(near(s.parameter(a, GAIN)? as f32, 0.25) && near(x[0], 0.125), "the chorus's values applied past a full store: {} {}", s.parameter(a, GAIN)?, x[0]);
    s.set_scene_name(verse, "Intro")?;
    assert_eq!(s.scenes()[0].name, "Intro", "renamed");
    s.note(false, 60, 0.0, 0)?;
    run(&mut s)?;
    s.remove_scene(chorus)?;
    assert!(s.scenes().len() == 1 && s.selected_scene() == 0, "removing the selected scene");
    Ok(())
}

// Scenes switch plugins off and on, ringing out; mappings are off in the scenes they are off in; all of it is saved.
#[test]
fn scenes_switch_plugins_and_mappings() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("scenes-switching")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (a, b, _, _) = two_parts(&mut s, &fixture, [0.25, 0.5])?;
    s.set_node_enabled(b, false)?;
    s.commit()?;
    let verse = s.add_scene("Verse")?; // a on, b off
    s.set_node_enabled(a, false)?;
    s.set_node_enabled(b, true)?;
    s.commit()?;
    let chorus = s.add_scene("Chorus")?; // a off, b on
    let knob = s.add_macro("Knob", 0)?;
    s.set_macro_targets(knob, &[MacroTarget { node: a, param: GAIN, off_in: vec![chorus], ..MacroTarget::default() }])?;
    s.select_scene(verse)?;
    s.note(true, 60, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25), "the verse plays a: {}", x[0]);
    s.select_scene(chorus)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25) && s.ringing(a), "into the chorus, a's held note plays on: {}", x[0]);
    s.note(false, 60, 0.0, 0)?;
    run(&mut s)?;
    s.note(true, 62, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.5), "a new note in the chorus plays b alone: {}", x[0]);
    s.set_macro(knob, 1.0)?;
    assert!(near(s.parameter(a, GAIN)? as f32, 0.25), "the knob's mapping is off in the chorus");
    s.select_scene(verse)?;
    s.set_macro(knob, 1.0)?;
    assert!(near(s.parameter(a, GAIN)? as f32, 1.0), "and on in the verse");
    s.note(false, 62, 0.0, 0)?;
    run(&mut s)?;
    s.set_scene_scope(chorus, ENABLED | MAPPINGS)?;
    let folder = home.path("scenes");
    s.save_performance(&folder)?;
    let mut u = session(FRAMES)?;
    u.load_performance(&folder, false)?;
    let c = &u.scenes()[1];
    assert!(
        u.scenes().len() == 2
            && u.scenes()[0].off.len() == 1
            && c.off.len() == 1
            && c.scope == (ENABLED | MAPPINGS)
            && u.macros().len() == 1
            && u.macros()[0].targets[0].off_in == [chorus]
            && u.selected_scene() == verse,
        "scenes round-trip with the Performance: what is off, the scope and the mappings' scenes"
    );
    u.select_scene(chorus)?;
    u.note(true, 60, 1.0, 0)?;
    run(&mut u)?;
    let y = run(&mut u)?;
    assert!(near(y[0], 0.5), "the loaded chorus plays b alone: {}", y[0]);
    Ok(())
}

// Scene transitions: a glide over time along a curve, a part muted on the way fading to silence, a hand on a fader stopping the
// glide, a scene waiting for the next beat, and a control morphing between two scenes.
#[test]
fn scene_transitions_heard() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("scenes-transitions")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (a, _, pa, pb) = two_parts(&mut s, &fixture, [0.5, 0.5])?;
    s.set_part_level(pb, 1.0, true)?;
    s.commit()?;
    let verse = s.add_scene("Verse")?; // A at 1, B muted
    s.set_part_level(pa, 0.2, false)?;
    s.commit()?;
    let low = s.add_scene("Low")?; // A at .2
    s.set_part_level(pa, 1.0, true)?;
    s.commit()?;
    let quiet = s.add_scene("Quiet")?; // A muted
    s.set_part_level(pa, 1.0, false)?;
    s.set_part_level(pb, 1.0, false)?;
    s.set_node_enabled(a, false)?;
    s.commit()?;
    let other = s.add_scene("Other")?; // A off, B on
    let step = FRAMES as f64 / 48000.0;
    s.select_scene(verse)?;
    s.note(true, 60, 1.0, 0)?;
    let x = run_for(&mut s, 0.01)?;
    assert!(near(x[0], 0.5), "the verse: A alone at full: {}", x[0]);

    // A glide of 100 ms: halfway, halfway there; then exactly there.
    s.set_scene_transition(low, 100, SceneCurve::Linear, Launch::Now)?;
    s.select_scene(low)?;
    let x = run_for(&mut s, 0.05)?;
    // Each step reads the glide before its block, so it lags by up to a block or two, and the run is a block short of 50 ms.
    assert!(f64::from((x[0] - 0.5 * 0.6).abs()) < 0.5 * 0.8 * 3.5 * step / 0.1, "halfway through the glide: {}", x[0]);
    let x = run_for(&mut s, 0.06)?;
    assert!(near(x[0], 0.1) && s.parts()[0].level == 0.2, "the glide ends exactly on the scene: {}", x[0]);

    // Equal power: halfway from silence to full is at half the power, not half the level.
    s.set_scene_transition(verse, 100, SceneCurve::EqualPower, Launch::Now)?;
    s.select_scene(quiet)?;
    let x = run_for(&mut s, 0.01)?; // at once: no glide on Quiet
    assert!(near(x[0], 0.0), "Quiet mutes A at once: {}", x[0]);
    s.select_scene(verse)?;
    let x = run_for(&mut s, 0.05)?;
    assert!(f64::from((x[0] - 0.5 * 0.5f32.sqrt()).abs()) < 0.04 && !s.parts()[0].mute, "unmuted, A fades in by power: {}", x[0]);
    let x = run_for(&mut s, 0.06)?;
    assert!(near(x[0], 0.5), "and arrives: {}", x[0]);

    // A part muted on the way fades to silence, then is muted at its scene's level.
    s.set_scene_transition(quiet, 100, SceneCurve::Linear, Launch::Now)?;
    s.select_scene(quiet)?;
    let x = run_for(&mut s, 0.05)?;
    assert!(f64::from((x[0] - 0.25).abs()) < 0.04, "fading out: {}", x[0]);
    let x = run_for(&mut s, 0.06)?;
    assert!(near(x[0], 0.0) && s.parts()[0].mute && s.parts()[0].level == 1.0, "muted at the end, its level kept: {}", x[0]);

    // A hand on a fader stops the glide where it is.
    s.set_scene_transition(verse, 1000, SceneCurve::Linear, Launch::Now)?;
    s.select_scene(verse)?;
    run_for(&mut s, 0.05)?;
    s.set_part_level(pa, 0.7, false)?;
    s.commit()?;
    let x = run_for(&mut s, 0.2)?;
    assert!(near(x[0], 0.35), "the fader moved during the glide stays where it was put: {}", x[0]);

    // On the beat: while playing, the scene waits for the next beat (120 BPM: every half second).
    s.set_scene_transition(low, 0, SceneCurve::Linear, Launch::Beat)?;
    s.set_playing(true);
    run_for(&mut s, 0.1)?;
    let before = s.transport_state().beat;
    s.select_scene(low)?;
    let x = run_for(&mut s, 0.02)?;
    assert!(near(x[0], 0.35) && s.transport_state().beat < before.floor() + 1.0, "it waits for the beat: {}", x[0]);
    let x = run_for(&mut s, 0.5)?;
    assert!(near(x[0], 0.1) && s.selected_scene() == low, "and comes on it: {}", x[0]);
    s.set_playing(false);

    // A control morphing between two scenes: levels in between, A's plugin switching halfway.
    let morph = s.add_macro("Morph", 0)?;
    let t = MacroTarget { kind: TargetKind::Morph, scene_from: verse, scene_to: other, ..MacroTarget::default() };
    s.set_macro_targets(morph, std::slice::from_ref(&t))?;
    s.set_macro(morph, 0.0)?;
    s.commit()?;
    let x = run_for(&mut s, 0.01)?;
    assert!(near(x[0], 0.5) && s.enabled(a), "at 0: the verse");
    s.set_macro(morph, 0.25)?;
    s.commit()?;
    let x = run_for(&mut s, 0.01)?;
    assert!(near(x[0], 0.5 + 0.5 * 0.25) && s.enabled(a), "a quarter of the way: B fading in, A still on: {}", x[0]);
    s.set_macro(morph, 0.75)?;
    run_for(&mut s, 0.01)?;
    assert!(!s.enabled(a) && s.macros()[0].value == 0.75, "past halfway: A off, the control where it was put");
    s.set_macro(morph, 1.0)?;
    run_for(&mut s, 0.01)?;
    assert!(s.set_macro_targets(morph, &[MacroTarget { scene_to: verse, ..t }]).is_err(), "a morph between a scene and itself is refused");
    s.note(false, 60, 0.0, 0)?;
    run(&mut s)?;
    Ok(())
}

// Seamless Performance changes (RFC 0021): the one before rings out beside the new one, an edit to the new one leaves it ringing.
#[test]
fn a_performance_change_rings_the_last_one_out() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("scenes-change")?;
    place("", 0);
    for (name, gain) in [("change-a", 0.25), ("change-b", 0.5)] {
        let mut p = session(FRAMES)?;
        let synth = p.add("synth", &fixture, SYNTH)?;
        p.set_parameter(synth, GAIN, gain)?;
        let part = p.add_part("Part", PartInput::default(), None)?;
        p.insert_into_part(part, 0, synth, Default::default())?;
        p.commit()?;
        run(&mut p)?;
        p.save_performance(&home.path(name))?;
    }
    let mut s = session(FRAMES)?;
    s.load_performance(&home.path("change-a"), false)?;
    s.note(true, 60, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25), "A plays: {}", x[0]);
    s.load_performance(&home.path("change-b"), false)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25) && s.leaving().len() == 1 && mine(&s) == 1, "A's held note plays on, A hidden: {}", x[0]);
    let part = s.parts()[0].id;
    s.set_part_level(part, 0.5, false)?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25), "an edit to B leaves A ringing: {}", x[0]);
    s.note(false, 60, 0.0, 0)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.0), "A's note released: {}", x[0]);
    s.note(true, 62, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25), "a new note plays B alone, at half: {}", x[0]);
    s.note(false, 62, 0.0, 0)?;
    ring_out(&mut s, |s| !s.leaving().is_empty())?;
    assert!(s.leaving().is_empty(), "A goes after three seconds of silence");
    Ok(())
}

// A part has three states a scene stores: mute silences audio only (the notes still reach the engine), input off takes no new notes and
// lets held ones end, a plugin off is not run once rung out, costs no CPU then, keeps its memory and its state.
#[test]
fn a_scene_stores_a_parts_mute_input_and_plugin() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("scenes-part-states")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (a, b, c) = (s.add("a", &fixture, SYNTH)?, s.add("b", &fixture, SYNTH)?, s.add("c", &fixture, SYNTH)?);
    s.set_parameter(a, GAIN, 0.25)?;
    s.set_parameter(b, GAIN, 0.5)?;
    s.set_parameter(c, GAIN, 0.125)?;
    let (pa, pb, pc) = (s.add_part("A", PartInput::default(), None)?, s.add_part("B", PartInput::default(), None)?, s.add_part("C", PartInput::default(), None)?);
    for (part, node) in [(pa, a), (pb, b), (pc, c)] {
        s.insert_into_part(part, 0, node, Default::default())?;
    }
    s.commit()?;

    // Muted, a held note still reaches the engine: unmuted mid-note, its sound is heard.
    s.set_part_level(pa, 1.0, true)?;
    s.set_part_level(pb, 0.0, false)?;
    s.set_part_level(pc, 0.0, false)?;
    s.note(true, 60, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.0), "muted: silent: {}", x[0]);
    s.set_part_level(pa, 1.0, false)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25), "unmuted mid-note: the note is heard: {}", x[0]);
    s.note(false, 60, 0.0, 0)?;
    run(&mut s)?;
    s.set_part_level(pb, 1.0, false)?;
    s.set_part_level(pc, 1.0, false)?;

    // A scene stores all three, and recalling it applies each.
    let base = s.add_scene("Base")?;
    s.set_part_level(pa, 1.0, true)?;
    let input = input_wire(&s, pb);
    s.set_wire_enabled(input, false)?;
    s.set_node_enabled(c, false)?;
    s.commit()?;
    let states = s.add_scene("States")?;
    s.select_scene(base)?;
    run(&mut s)?;
    s.note(true, 60, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.875), "the base: all three sound: {}", x[0]);
    s.select_scene(states)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.625), "the states with a note held: A muted, B and C's held notes play on: {}", x[0]);
    s.note(false, 60, 0.0, 0)?;
    run(&mut s)?;
    s.note(true, 62, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    let input_off = s.wires().iter().any(|w| w.part == pb && w.kind == WireKind::Notes && w.from == GRAPH_INPUT && !w.enabled);
    let muted = s.parts().iter().any(|p| p.id == pa && p.mute);
    assert!(near(x[0], 0.0) && muted && input_off && !s.enabled(c), "the states with a new note: muted, input off and plugin off all take it: {}", x[0]);
    s.note(false, 62, 0.0, 0)?;
    ring_out(&mut s, |s| s.ringing(c))?;
    assert!(!s.ringing(c), "the plugin off has rung out");

    // Rung out, it is not run: no CPU, its memory kept, its state kept.
    let off = s.estimate("")?;
    s.select_scene(base)?;
    run(&mut s)?;
    let on = s.estimate("")?;
    assert!(off.cpu < on.cpu && off.memory == on.memory, "off and rung out: less CPU, the same memory: {} {}", off.cpu, on.cpu);
    s.note(true, 64, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.875) && near(s.parameter(c, GAIN)? as f32, 0.125), "on again: the same sound, no reload: {}", x[0]);
    s.note(false, 64, 0.0, 0)?;
    run(&mut s)?;

    // Saved and loaded, the scene brings the same three.
    let folder = home.path("part-states");
    s.save_performance(&folder)?;
    let mut t = session(FRAMES)?;
    t.load_performance(&folder, false)?;
    t.select_scene(states)?;
    run(&mut t)?;
    let (pa, c) = (t.parts().iter().find(|p| p.name == "A").map_or(0, |p| p.id), node(&t, "c")?);
    assert!(t.parts().iter().any(|p| p.id == pa && p.mute) && !t.enabled(c), "the loaded scene recalls the mute and the plugin off");
    t.note(true, 60, 1.0, 0)?;
    run(&mut t)?;
    let y = run(&mut t)?;
    assert!(near(y[0], 0.0), "and the input off: nothing sounds: {}", y[0]);
    Ok(())
}

// A plugin switched off takes no new notes but plays out the ones it holds, then stops; an off effect is passed around; an off note
// wire takes no new notes; undo and saving keep it.
#[test]
fn a_plugin_and_a_wire_switched_off_and_on() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("scenes-on-off")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (a, b, pa, pb) = two_parts(&mut s, &fixture, [0.25, 0.5])?;
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.75), "both play: {}", x[0]);
    s.set_node_enabled(a, false)?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.75) && !s.enabled(a) && s.ringing(a), "a held note plays on through the switch: {}", x[0]);
    assert_eq!(s.history().0, "Turn off a", "an edit");
    s.note(false, 60, 0.0, 0)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.0), "its release reaches it: {}", x[0]);
    s.note(true, 62, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.5), "a new note goes only to what is on: {}", x[0]);
    s.note(false, 62, 0.0, 0)?;
    ring_out(&mut s, |s| s.ringing(a))?;
    assert!(!s.ringing(a), "it has rung out after three seconds of silence");
    s.undo()?;
    s.commit()?;
    s.note(true, 64, 1.0, 0)?;
    let x = faded(&mut s)?;
    assert!(s.enabled(a) && near(x[0], 0.75), "undone: on again and playing: {}", x[0]);
    s.note(false, 64, 0.0, 0)?;
    run(&mut s)?;

    // An effect off is passed around: the part sounds dry.
    let fx = s.add("fx", &fixture, EFFECT)?;
    s.set_parameter(fx, GAIN, 0.5)?;
    s.insert_into_part(pb, 1, fx, Default::default())?;
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25 + 0.25), "B through the effect at half: {}", x[0]);
    s.set_node_enabled(fx, false)?;
    s.commit()?;
    let x = faded(&mut s)?;
    assert!(near(x[0], 0.25 + 0.5), "the effect off: B dry: {}", x[0]);
    s.set_node_enabled(fx, true)?;
    s.commit()?;
    let x = faded(&mut s)?;
    assert!(near(x[0], 0.25 + 0.25), "and on again: {}", x[0]);
    s.note(false, 60, 0.0, 0)?;
    run(&mut s)?;

    // An off note wire: the held note is released, a new one does not pass.
    s.note(true, 60, 1.0, 0)?;
    run(&mut s)?;
    let wire = input_wire(&s, pa);
    s.set_wire_enabled(wire, false)?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.5), "A's held note plays on: {}", x[0]);
    s.note(false, 60, 0.0, 0)?;
    run(&mut s)?;
    s.note(true, 62, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25), "A's input off: only B takes the new note: {}", x[0]);
    s.note(false, 62, 0.0, 0)?;
    run(&mut s)?;

    // Saved and loaded.
    s.set_node_enabled(b, false)?;
    s.commit()?;
    let folder = home.path("on-off");
    s.save_performance(&folder)?;
    let mut t = session(FRAMES)?;
    t.load_performance(&folder, false)?;
    let off_nodes = t.graph().nodes().filter(|(id, _)| !t.enabled(*id)).count();
    let ringing = t.graph().nodes().any(|(id, _)| t.ringing(id));
    let input_off = t.wires().iter().any(|w: &Wire| w.kind == WireKind::Notes && w.from == GRAPH_INPUT && !w.enabled);
    assert!(off_nodes == 1 && !ringing && input_off, "the off plugin and wire round-trip, not ringing");
    t.note(true, 60, 1.0, 0)?;
    run(&mut t)?;
    let y = run(&mut t)?;
    assert!(near(y[0], 0.0), "nothing on plays: {}", y[0]);
    Ok(())
}

// Audition (RFC 0021) of a Performance in this one's place: its held note plays on through it and back, the other's new note beside
// it, stopped it is put back as it was (the history too) or kept, and the one set aside goes once rung out.
#[test]
fn an_audition_mixes_the_held_note_with_the_new_one() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("scenes-audition")?;
    place("", 0);
    let (half, b);
    {
        let mut p = session(FRAMES)?;
        let synth = p.add("synth", &fixture, SYNTH)?;
        p.set_parameter(synth, GAIN, 0.5)?;
        let part = p.add_part("Part", PartInput::default(), None)?;
        p.insert_into_part(part, 0, synth, Default::default())?;
        p.commit()?;
        half = p.save_part_as_sound(part, "Half", false)?.id;
        b = p.save_performance_to_library("B", true)?;
    }
    let mut s = session(FRAMES)?;
    let synth = s.add("synth", &fixture, SYNTH)?;
    s.set_parameter(synth, GAIN, 0.25)?;
    let part = s.add_part("A", PartInput::default(), None)?;
    s.insert_into_part(part, 0, synth, Default::default())?;
    s.commit()?;
    s.set_performance_info(&PerformanceInfo { name: "A".into(), ..PerformanceInfo::default() })?;
    let undo_before = s.history().0;
    // Played first, as on a device: a parameter change reaches a plugin with its next block.
    s.note(true, 61, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25), "A plays before any audition: {}", x[0]);
    s.note(false, 61, 0.0, 0)?;
    run(&mut s)?;
    run(&mut s)?;

    // A Sound in the part's place, then stopped: the part's own chain is back, its held note ringing on.
    s.audition_start(&half, part, &[]).map_err(|e| format!("{e:?}"))?;
    s.note(true, 60, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.5), "the part plays the Sound: {}", x[0]);
    s.audition_stop(false)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.5) && s.leaving().len() == 1, "its held note rings on: {}", x[0]);
    s.note(false, 60, 0.0, 0)?;
    ring_out(&mut s, |s| !s.leaving().is_empty())?;
    assert!(s.parts()[0].chain == [synth] && s.audition().id.is_empty() && s.history().0 == undo_before, "the part's own plugin is back, the history as it was");
    s.note(true, 62, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25), "and plays: {}", x[0]);
    s.note(false, 62, 0.0, 0)?;
    run(&mut s)?;

    // A Performance in this one's place: A's held note plays on through it and back.
    s.note(true, 60, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25), "A plays: {}", x[0]);
    s.audition_start(&b, 0, &[]).map_err(|e| format!("{e:?}"))?;
    assert!(s.audition().kind == "performance" && s.performance_info().name == "B" && mine(&s) == 1, "B open, A set aside");
    s.note(true, 64, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.75), "A's held note and B's new one: {}", x[0]);
    s.note(false, 64, 0.0, 0)?;
    run(&mut s)?;
    s.audition_stop(false)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(
        near(x[0], 0.25) && s.performance_info().name == "A" && s.parts()[0].chain == [synth],
        "stopped, A is back with its note still held, the same plugin: {}",
        x[0]
    );
    s.note(false, 60, 0.0, 0)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.0), "A's note released: {}", x[0]);
    ring_out(&mut s, |s| !s.leaving().is_empty())?;
    assert!(s.leaving().is_empty() && mine(&s) == 1, "B gone once rung out");
    assert!(s.history().0 == undo_before, "the history as it was after a discard");
    s.note(true, 62, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x[0], 0.25), "A plays new notes: {}", x[0]);
    s.note(false, 62, 0.0, 0)?;
    run(&mut s)?;

    // Kept: B is the Performance, A rings out and goes.
    s.audition_start(&b, 0, &[]).map_err(|e| format!("{e:?}"))?;
    s.audition_stop(true)?;
    ring_out(&mut s, |s| !s.leaving().is_empty())?;
    assert!(s.performance_info().name == "B" && s.leaving().is_empty() && mine(&s) == 1 && s.audition().id.is_empty(), "kept, B is open and A gone");
    drop(home);
    Ok(())
}

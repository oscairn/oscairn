// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! parts.cpp's checks on controls that no other Rust test makes: the Super and Assign tree's audio values and the part-level
//! ramp, the summing rule, a range set to where its destination is now, a part's level curves, live gains (a control's
//! level, glides, an empty bus's fader, a loaded Performance's faders) and a control's target on a part's send. The C++'s
//! counts of compiled plans are not ported: they read a counter only the C++ session has.
mod common;
use common::*;
use oscairn_control::session::{Curve, InputKind, Launch, MacroTarget, OffMode, PartInput, SceneCurve, Session, TargetKind, Wire, WireKind, WireOwner, GRAPH_INPUT, GRAPH_OUTPUT};
use oscairn_engine_core::graph::Port;

const GAIN: u32 = 7;
const SYNTH: &str = "org.kick.test.synth";
const EFFECT: &str = "org.kick.test.effect";
const BLOCK: usize = 64;

fn near(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() < 1e-6
}
fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}
fn bus() -> PartInput {
    PartInput { kind: InputKind::Bus, ..PartInput::default() }
}
fn level_of(s: &Session, part: u32) -> f64 {
    s.parts().iter().find(|p| p.id == part).map_or(-1.0, |p| p.level)
}
/// parts.cpp's setRangeToPresent: a target's start (or end) set to where its destination is now (an absolute target alone: the
/// value less the others' offsets; none or several: the target's point), so a control at that end leaves it where it is.
fn set_range_to_present(s: &mut Session, control: u32, target: usize, end: bool) -> Res {
    let macros = s.macros().to_vec();
    let m = macros.iter().find(|m| m.id == control).ok_or("no such control")?;
    let mut targets = m.targets.clone();
    let t = targets.get(target).ok_or("no such control target")?.clone();
    let mut info = None;
    let now = match t.kind {
        TargetKind::Parameter => {
            let i = s.find_parameter(t.node, t.param)?;
            let now = if i.maximum > i.minimum { (s.parameter(t.node, t.param)? - i.minimum) / (i.maximum - i.minimum) } else { 0.0 };
            info = Some(i);
            now
        }
        TargetKind::PartLevel => level_of(s, t.part),
        other => return Err(format!("not ported: {other:?}")),
    }
    .clamp(0.0, 1.0);
    let mut others = 0.0;
    let mut absolute = 0;
    if t.sums() {
        for x in &macros {
            for (i, o) in x.targets.iter().enumerate().filter(|(_, o)| o.same_destination(&t)) {
                absolute += i32::from(!o.relative);
                if !(x.id == control && i == target) {
                    others += if o.relative { o.point(x.value) - 0.5 } else { o.point(x.value) };
                }
            }
        }
    }
    let mut v = if !t.sums() {
        if t.relative { now - t.base + 0.5 } else { now }
    } else if absolute == 1 {
        now - others + if t.relative { 0.5 } else { 0.0 }
    } else {
        t.point(m.value)
    };
    if let Some(i) = info.filter(|i| i.flags & clap_sys::ext::params::CLAP_PARAM_IS_STEPPED != 0 && i.maximum > i.minimum) {
        v = ((i.minimum + v * (i.maximum - i.minimum)).round() - i.minimum) / (i.maximum - i.minimum);
    }
    let v = v.clamp(0.0, 1.0);
    if end { targets[target].end = v } else { targets[target].start = v }
    s.set_macro_targets(control, &targets)
}

#[test]
fn super_and_assign_controls_drive_audio() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("parts-controls")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let (a, b) = (s.add("a", &fixture, SYNTH)?, s.add("b", &fixture, SYNTH)?);
    s.set_parameter(a, GAIN, 0.5)?;
    s.set_parameter(b, GAIN, 0.5)?;
    let (pa, pb) = (s.add_part("A", PartInput::default(), None)?, s.add_part("B", PartInput::default(), None)?);
    s.insert_into_part(pa, 0, a, Default::default())?;
    s.insert_into_part(pb, 0, b, Default::default())?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    let (assign, sup) = (s.add_macro("Assign 1", 0)?, s.add_macro("Super", 0)?);
    let gain = MacroTarget { node: a, param: GAIN, start: 0.2, end: 0.8, ..MacroTarget::default() };
    let level = MacroTarget { kind: TargetKind::PartLevel, part: pb, start: 1.0, end: 0.0, ..MacroTarget::default() };
    s.set_macro_targets(assign, &[gain.clone(), level])?;
    let child = MacroTarget { kind: TargetKind::Macro, macro_id: assign, curve: Curve::Exponential, ..MacroTarget::default() };
    let around = MacroTarget { node: b, param: GAIN, relative: true, ..MacroTarget::default() }; // base: b's gain now, .5
    s.set_macro_targets(sup, &[child, around])?;
    // A control moving a part level ramps it over 5 ms (four 64-frame blocks): read past the ramp.
    let render = |s: &mut Rig| -> Res<f32> {
        s.note(true, 60, 1.0, 0)?;
        let mut first = 0.0;
        for _ in 0..5 {
            first = block(s, BLOCK)?.0[0];
        }
        Ok(first)
    };
    let e = (2f64.exp() - 1.0) / (4f64.exp() - 1.0); // the exponential curve at .5
    s.set_macro(sup, 0.5)?;
    let expected = (0.2 + 0.6 * e) * 1.0 + 0.5 * (1.0 - e);
    let heard = render(&mut s)?;
    assert!(near(heard, expected), "Super at .5: A's gain, B at its gain .5 and level {}: {heard}", 1.0 - e);
    // Swept from .5 to 1, B's level ramps down rather than stepping to 0: the first sample after the move still has nearly all
    // of B's .5 * (1 - e) (A's gain is a plugin parameter, so it steps).
    s.set_macro(sup, 1.0)?;
    let heard = block(&mut s, BLOCK)?.0[0];
    assert!(f64::from(heard) > 0.8 + 0.45 * (1.0 - e), "a control moving a part level ramps it, not steps: {heard}");
    let heard = render(&mut s)?;
    assert!(near(heard, 0.8), "Super at 1: A's gain .8, B's level 0: {heard}");
    s.set_macro(sup, 0.0)?;
    let heard = render(&mut s)?;
    assert!(near(heard, 0.2), "Super at 0: A's gain .2, B's gain 0 around its base: {heard}");
    assert_eq!(s.macros()[0].value, 0.0, "the Assign control follows the Super");
    // The control moved last sets a shared target: Assign 1 moved by itself.
    s.set_macro(assign, 1.0)?;
    let heard = render(&mut s)?;
    assert!(near(heard, 0.8), "Assign 1 moved directly: A .8, B's level 0: {heard}");
    // No loops.
    let back = MacroTarget { kind: TargetKind::Macro, macro_id: sup, ..MacroTarget::default() };
    assert!(s.set_macro_targets(assign, &[back]).is_err(), "a control may not drive the one above it");
    let wide = MacroTarget { end: 3.5, ..gain };
    assert!(s.set_macro_targets(assign, &[wide]).is_err(), "a range beyond -2..3 is refused");
    // Scenes store control values.
    s.set_macro(sup, 0.5)?;
    let verse = s.add_scene("Verse")?;
    s.set_macro(sup, 1.0)?;
    s.select_scene(verse)?;
    let heard = render(&mut s)?;
    assert!(near(heard, expected) && s.macros()[1].value == 0.5, "a scene restores the controls: {heard}");
    // Saved with the Performance.
    s.note(false, 60, 0.0, 0)?;
    block(&mut s, BLOCK)?;
    let folder = home.path("controls");
    s.save_performance(&folder)?;
    let mut t = session(BLOCK)?;
    t.load_performance(&folder, false)?;
    let m = t.macros().to_vec();
    assert!(
        m.len() == 2
            && m[1].name == "Super"
            && m[1].targets.len() == 2
            && m[1].targets[0].curve == Curve::Exponential
            && m[1].targets[1].relative
            && m[1].targets[1].base == 0.5
            && m[0].targets[1].kind == TargetKind::PartLevel
            && m[0].targets[1].start == 1.0,
        "controls round-trip with the Performance"
    );
    t.set_macro(m[1].id, 1.0)?;
    t.note(true, 60, 1.0, 0)?;
    block(&mut t, BLOCK)?;
    let heard = block(&mut t, BLOCK)?.0[0];
    assert!(near(heard, 0.8), "the loaded Super still drives the tree: {heard}");
    s.remove_macro(assign)?;
    assert!(s.macros().len() == 1 && s.macros()[0].targets.len() == 1, "removing a control drops it from the controls above it");
    Ok(())
}

// RFC 0011's summing rule: two controls on one parameter add their offsets to its base, clamped to its range; the base survives
// the clamp; a direct edit moves the base under the offsets.
#[test]
fn controls_on_one_parameter_sum_around_its_base() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-summing")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let a = s.add("a", &fixture, EFFECT)?;
    s.set_parameter(a, GAIN, 0.4)?;
    let pa = s.add_part("A", PartInput::default(), None)?;
    s.insert_into_part(pa, 0, a, Default::default())?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    let (wheel, knob) = (s.add_macro("Wheel", 0)?, s.add_macro("Knob", 0)?);
    let up = MacroTarget { node: a, param: GAIN, relative: true, start: 0.5, end: 0.9, ..MacroTarget::default() }; // no change at 0, +.4 at 1
    s.set_macro_targets(wheel, std::slice::from_ref(&up))?;
    s.set_macro_targets(knob, &[up])?;
    let gain = |s: &Rig| s.parameter(a, GAIN).unwrap_or(f64::NAN);
    s.set_macro(wheel, 1.0)?;
    assert!(close(gain(&s), 0.8), "one control: the base .4 and +.4: {}", gain(&s));
    s.set_macro(knob, 0.5)?;
    assert!(close(gain(&s), 1.0), "two controls add up: .4 + .4 + .2: {}", gain(&s));
    s.set_macro(knob, 1.0)?;
    assert!(close(gain(&s), 1.0), "the sum is clamped to the range: {}", gain(&s));
    s.set_macro(wheel, 0.0)?;
    assert!(close(gain(&s), 0.8), "the base survives the clamp: .4 + .4: {}", gain(&s));
    s.set_macro(knob, 0.5)?;
    s.set_parameter(a, GAIN, 0.5)?;
    s.set_macro(wheel, 1.0)?;
    assert!(close(gain(&s), 0.9), "a direct edit to .5 sets the base under the knob's +.2, to .3: .3 + .2 + .4: {}", gain(&s));
    // An absolute target sets the value; a relative one beside it adds its offset.
    s.set_macro_targets(knob, &[MacroTarget { node: a, param: GAIN, ..MacroTarget::default() }])?;
    s.set_macro(knob, 0.25)?;
    assert!(close(gain(&s), 0.25 + 0.4), "an absolute .25 and the wheel's +.4: {}", gain(&s));
    assert_eq!(s.macros()[0].targets[0].base, s.macros()[1].targets[0].base, "one base per destination");
    Ok(())
}

// RFC 0011's target editor: either end of a target's range set to its destination's present value, so with the control at that
// end it stays where it is; an edit. The wheel's relative targets sum into the value (the effect fixture's gain takes no CLAP
// modulation).
#[test]
fn a_range_end_set_to_where_its_destination_is_now() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-present-ends")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let a = s.add("a", &fixture, EFFECT)?;
    s.set_parameter(a, GAIN, 0.4)?;
    let pa = s.add_part("A", PartInput::default(), None)?;
    s.insert_into_part(pa, 0, a, Default::default())?;
    s.commit()?;
    let (knob, wheel) = (s.add_macro("Knob", 0)?, s.add_macro("Wheel", 0)?);
    let info = s.find_parameter(a, GAIN)?;
    let gain = |s: &Rig| s.parameter(a, GAIN).unwrap_or(f64::NAN);
    let fraction = |s: &Rig| (gain(s) - info.minimum) / (info.maximum - info.minimum);
    let range = |s: &Rig, control: usize| (s.macros()[control].targets[0].start, s.macros()[control].targets[0].end);
    let set = MacroTarget { node: a, param: GAIN, ..MacroTarget::default() }; // absolute, 0 to 1
    s.set_macro_targets(knob, std::slice::from_ref(&set))?;
    s.service()?;
    // The knob at its top and the parameter then set by hand: End = now keeps it there.
    s.set_macro(knob, 1.0)?;
    s.set_parameter(a, GAIN, 0.7)?;
    s.service()?;
    let top = gain(&s);
    set_range_to_present(&mut s, knob, 0, true)?;
    s.service()?;
    assert!(close(range(&s, 0).1, fraction(&s)) && close(range(&s, 0).0, 0.0), "End = now stores the parameter's value .7: {}", range(&s, 0).1);
    s.set_macro(knob, 1.0)?;
    assert!(close(gain(&s), top), "the knob at its top leaves it at .7: {}", gain(&s));
    assert_eq!(s.history().0, "Control Knob", "an edit Undo names");
    s.undo()?;
    s.service()?;
    assert_eq!(range(&s, 0), (0.0, 1.0), "undone, the range is 0 to 1 again: {}", range(&s, 0).1);
    // At its bottom, a relative wheel adding +.2 beside it: Start = now keeps it, the wheel's offset left out.
    let up = MacroTarget { relative: true, start: 0.5, end: 0.7, ..set };
    s.set_macro_targets(wheel, &[up])?;
    s.set_macro(wheel, 1.0)?;
    s.set_macro(knob, 0.0)?;
    assert!(close(gain(&s), 0.2), "the knob at 0 and the wheel's +.2: {}", gain(&s));
    s.set_parameter(a, GAIN, 0.3)?;
    s.service()?;
    let bottom = gain(&s);
    set_range_to_present(&mut s, knob, 0, false)?;
    s.service()?;
    assert!(close(range(&s, 0).0, 0.1), "Start = now stores .3 less the wheel's +.2: {}", range(&s, 0).0);
    s.set_macro(knob, 0.0)?;
    assert!(close(gain(&s), bottom), "the knob at its bottom leaves it at .3: {}", gain(&s));
    s.set_macro(knob, 1.0)?;
    assert!(gain(&s) > bottom + 0.5, "and the knob still moves it: {}", gain(&s));
    s.set_macro(knob, 0.0)?;
    // A relative target: its end becomes the offset that gives the value now.
    s.set_parameter(a, GAIN, 0.45)?;
    s.service()?;
    set_range_to_present(&mut s, wheel, 0, true)?;
    s.service()?;
    assert!(close(range(&s, 1).1, 0.85), "the wheel's End = now: .5 + .45 less the knob's .1: {}", range(&s, 1).1);
    s.set_macro(wheel, 1.0)?;
    assert!(close(gain(&s), 0.45), "the wheel at its top leaves it at .45: {}", gain(&s));
    // With no absolute target the base counts and takes the edit, so the end stays as it is.
    s.set_macro_targets(knob, &[])?;
    s.set_parameter(a, GAIN, 0.5)?;
    s.service()?;
    set_range_to_present(&mut s, wheel, 0, true)?;
    s.service()?;
    s.set_macro(wheel, 1.0)?;
    assert!(close(range(&s, 1).1, 0.85) && close(gain(&s), 0.5), "relative alone, End = now leaves it at .5: end {}, {}", range(&s, 1).1, gain(&s));
    // A part's level, by the same rule.
    let level = MacroTarget { kind: TargetKind::PartLevel, part: pa, ..MacroTarget::default() };
    s.set_macro_targets(knob, &[level])?;
    s.set_macro(knob, 0.0)?;
    s.set_part_level(pa, 0.6, false)?;
    s.service()?;
    set_range_to_present(&mut s, knob, 0, false)?;
    s.service()?;
    s.set_macro(knob, 0.0)?;
    assert!(close(range(&s, 0).0, 0.6) && close(level_of(&s, pa), 0.6), "a part level's Start = now: {}, {}", range(&s, 0).0, level_of(&s, pa));
    Ok(())
}

// Level curves: a part's fader in dB, and a power law; their numbers checked.
#[test]
fn a_part_level_follows_its_db_and_power_curves() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-level-curves")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let a = s.add("a", &fixture, SYNTH)?;
    let (pa, pb) = (s.add_part("A", PartInput::default(), None)?, s.add_part("B", PartInput::default(), None)?);
    s.insert_into_part(pa, 0, a, Default::default())?;
    s.commit()?;
    let volume = s.add_macro("Volume", 0)?;
    let db = MacroTarget { kind: TargetKind::PartLevel, part: pa, curve: Curve::Db, low: -96.0, high: 0.0, ..MacroTarget::default() };
    let power = MacroTarget { part: pb, curve: Curve::Power, exponent: 2.0, ..db.clone() };
    s.set_macro_targets(volume, &[db.clone(), power.clone()])?;
    s.set_macro(volume, 0.5)?;
    assert!(close(level_of(&s, pa), 10f64.powf(-48.0 / 20.0)), "dB: half way is -48 dB: {}", level_of(&s, pa));
    assert!(close(level_of(&s, pb), 0.25), "power 2: half way is .25: {}", level_of(&s, pb));
    s.set_macro(volume, 1.0)?;
    assert!(close(level_of(&s, pa), 1.0) && close(level_of(&s, pb), 1.0), "both at 0 dB at the top");
    s.set_macro(volume, 0.75)?;
    assert!(close(level_of(&s, pa), 10f64.powf(-24.0 / 20.0)), "dB: three quarters is -24 dB: {}", level_of(&s, pa));
    s.set_macro(volume, 0.0)?;
    assert!(level_of(&s, pa) == 0.0 && level_of(&s, pb) == 0.0, "silence at the bottom");
    for (low, high) in [(0.0, -6.0), (-200.0, 0.0), (-96.0, 6.0)] {
        let wrong = MacroTarget { low, high, ..db.clone() };
        assert!(s.set_macro_targets(volume, &[wrong]).is_err(), "a dB curve from {low} to {high} is refused");
    }
    let wrong = MacroTarget { exponent: 20.0, ..power };
    assert!(s.set_macro_targets(volume, &[wrong]).is_err(), "a power curve's exponent beyond 10 is refused");
    Ok(())
}

// Live gains (RFC 0011's instant controls): a control playing a part's level (as "Drifting"'s mod wheel does), a fader, a mute,
// the master and an empty bus's fader reach the sound in the next block, ramped across it.
#[test]
fn live_gains_reach_the_next_block_ramped() -> Res {
    let Some([fixture, audio]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let home = Home::new("parts-live-gains")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let a = s.add("a", &fixture, SYNTH)?;
    s.set_parameter(a, GAIN, 0.5)?;
    let part = s.add_part("A", PartInput::default(), None)?;
    s.insert_into_part(part, 0, a, Default::default())?;
    s.commit()?;
    let wheel = s.add_macro("Mod Wheel", 0)?;
    let t = MacroTarget { kind: TargetKind::PartLevel, part, curve: Curve::Logarithmic, start: 0.707, end: 0.0021, ..MacroTarget::default() };
    s.set_macro_targets(wheel, std::slice::from_ref(&t))?;
    s.set_macro(wheel, 0.0)?;
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    block(&mut s, BLOCK)?;
    let mut x = block(&mut s, BLOCK)?;
    let last = |x: &(Vec<f32>, Vec<f32>)| x.0[BLOCK - 1];
    assert!(near(last(&x), 0.5 * 0.707), "the wheel at 0: the part at .707: {}", last(&x));
    let (mut levels, mut ramps) = (true, true);
    for v in [0.25, 0.5, 1.0, 0.1, 0.0] {
        let before = last(&x);
        s.set_macro(wheel, v)?;
        x = block(&mut s, BLOCK)?;
        let expected = 0.5 * (t.start + (t.end - t.start) * t.shape(v));
        levels = levels && near(last(&x), expected);
        // Each sample on the way from the last block's level to the new one, never past it.
        let (low, high) = (f64::from(before).min(expected), f64::from(before).max(expected));
        ramps = ramps && x.0.iter().all(|&l| f64::from(l) >= low - 1e-6 && f64::from(l) <= high + 1e-6);
        ramps = ramps && (before == expected as f32 || x.0[0] != expected as f32);
    }
    assert!(levels, "each move of the wheel is the part's level by the end of the next block");
    assert!(ramps, "ramped across that block, from the last level to the new");
    assert!((s.parts()[0].level - t.map(0.0)).abs() < 1e-9, "the part's level in the model, for the views");
    s.set_part_level(part, 0.25, false)?;
    s.commit()?;
    x = block(&mut s, BLOCK)?;
    assert!(near(last(&x), 0.125), "a fader through the control API, committed: {}", last(&x));
    s.set_part_level(part, 0.25, true)?;
    s.commit()?;
    x = block(&mut s, BLOCK)?;
    assert!(near(last(&x), 0.0), "muted");
    s.set_part_level(part, 1.0, false)?;
    s.set_master(0.5, 0.0)?;
    s.commit()?;
    x = block(&mut s, BLOCK)?;
    assert!(near(last(&x), 0.25), "unmuted, the master at half: {}", last(&x));
    for w in s.wires().iter().filter(|w| w.fader) {
        assert!(w.level == 1.0 && !w.mute, "the fader wire shows the level, for the views");
    }
    // A pan, a send's level and a scene's glide are live gains too.
    s.set_part_pan(part, -0.5)?;
    s.commit()?;
    x = block(&mut s, BLOCK)?;
    assert!(near(last(&x), 0.25) && near(x.1[BLOCK - 1], 0.125), "a pan, heard by the end of the next block: {} {}", last(&x), x.1[BLOCK - 1]);
    s.set_part_pan(part, 0.0)?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    // A send into a bus with a box (passing its sound on): routes of its own, so a live gain of its own.
    let room = s.add_part("Room", bus(), None)?;
    let thru = s.add("thru", &audio, "org.oscairn.test.audio-ports")?;
    s.insert_into_part(room, 0, thru, Default::default())?;
    s.set_send(part, room, Some(0.5))?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    x = block(&mut s, BLOCK)?;
    assert!(near(last(&x), 0.375), "a send into the bus, with the part: {}", last(&x));
    s.set_send(part, room, Some(0.25))?;
    s.commit()?;
    x = block(&mut s, BLOCK)?;
    assert!(near(last(&x), 0.3125), "a send's level moved, heard at the next block: {}", last(&x));
    s.set_send(part, room, None)?;
    s.remove_part(room)?;
    s.remove(thru, false)?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    // A scene's glide: every step a live gain, from the last block's value to the next.
    let center = s.add_scene("Center")?;
    s.set_part_pan(part, -1.0)?;
    s.set_part_level(part, 0.5, false)?;
    s.commit()?;
    let left = s.add_scene("Left")?;
    s.set_scene_transition(left, 40, SceneCurve::Linear, Launch::Now)?;
    s.select_scene(center)?;
    block(&mut s, BLOCK)?;
    s.service()?;
    x = block(&mut s, BLOCK)?;
    assert!(near(x.1[BLOCK - 1], 0.25), "the center scene: {}", x.1[BLOCK - 1]);
    s.select_scene(left)?;
    let mut right = Vec::new();
    for _ in 0..60 {
        x = block(&mut s, BLOCK)?;
        s.service()?;
        right.push(x.1[BLOCK - 1]);
    }
    x = block(&mut s, BLOCK)?;
    let between = right.iter().any(|&v| v > 0.01 && v < 0.24);
    assert!(between && near(x.1[BLOCK - 1], 0.0) && near(last(&x), 0.125), "the glide moves through the values between to the scene's: {} {}", last(&x), x.1[BLOCK - 1]);
    s.remove_scene(center)?;
    s.remove_scene(left)?;
    s.set_part_pan(part, 0.0)?;
    s.set_part_level(part, 1.0, false)?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    // Through an empty bus: its fader is a live gain too, multiplied with the part's.
    let empty = s.add_part("Bus", bus(), None)?;
    s.set_part_output(part, empty, None)?;
    s.commit()?;
    block(&mut s, BLOCK)?;
    s.set_part_level(empty, 0.5, false)?;
    s.commit()?;
    x = block(&mut s, BLOCK)?;
    assert!(near(last(&x), 0.125), "the empty bus's fader: {}", last(&x));
    s.set_part_level(part, 0.5, false)?;
    s.commit()?;
    x = block(&mut s, BLOCK)?;
    assert!(near(last(&x), 0.0625), "with the part's: {}", last(&x));
    // A Performance loaded: its faders are live from the start.
    let folder = home.path("live");
    s.save_performance(&folder)?;
    let mut u = session(BLOCK)?;
    u.load_performance(&folder, false)?;
    u.note(true, 60, 1.0, 0)?;
    block(&mut u, BLOCK)?;
    let y = block(&mut u, BLOCK)?;
    assert!(near(last(&y), 0.0625), "loaded, it plays the same: {}", last(&y));
    u.set_part_level(part, 1.0, false)?;
    u.commit()?;
    let y = block(&mut u, BLOCK)?;
    assert!(near(last(&y), 0.125), "and its faders move: {}", last(&y));
    Ok(())
}

// A control's target on a part's send to a bus (RFC 0011): summed with another control's around one base, a live gain ramped
// across the next block, refused where it is not the part's own for a part's control, saved and loaded, and gone with its send.
#[test]
fn a_control_targets_a_parts_send() -> Res {
    let Some([fixture, audio]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_AUDIO"]) else { return Ok(()) };
    let home = Home::new("parts-send-targets")?;
    place("", 0);
    let mut s = session(BLOCK)?;
    let a = s.add("a", &fixture, SYNTH)?;
    s.set_parameter(a, GAIN, 0.5)?;
    let part = s.add_part("A", PartInput::default(), None)?;
    let room = s.add_part("Room", bus(), None)?;
    let other = s.add_part("B", PartInput::default(), None)?;
    let thru = s.add("thru", &audio, "org.oscairn.test.audio-ports")?;
    s.insert_into_part(part, 0, a, Default::default())?;
    s.insert_into_part(room, 0, thru, Default::default())?;
    s.set_send(part, room, Some(0.5))?;
    s.set_send(other, room, Some(0.5))?;
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    block(&mut s, BLOCK)?;
    let mut x = block(&mut s, BLOCK)?;
    assert!(near(x.0[BLOCK - 1], 0.75), "A and its send at .5: {}", x.0[BLOCK - 1]);
    let (reverb, wheel) = (s.add_macro("Reverb", 0)?, s.add_macro("Wheel", 0)?);
    let send = MacroTarget { kind: TargetKind::SendLevel, part, bus: room, ..MacroTarget::default() }; // absolute, 0 to 1
    let more = MacroTarget { relative: true, start: 0.5, end: 0.9, ..send.clone() }; // +.4 at its top
    s.set_macro_targets(reverb, std::slice::from_ref(&send))?;
    s.set_macro_targets(wheel, &[more])?;
    assert_eq!(s.macros()[0].targets[0].base, 0.5, "a new destination's base is the send's level now");
    let level = |s: &Rig| s.parts()[0].sends[0].level;
    s.set_macro(reverb, 0.25)?;
    x = block(&mut s, BLOCK)?;
    let ramped = f64::from(x.0[0]) > 0.5 + 0.5 * 0.25 + 1e-4;
    assert!(close(level(&s), 0.25) && near(x.0[BLOCK - 1], 0.5 + 0.5 * 0.25) && ramped, "the control sets the send, ramped across the next block: {} to {}", x.0[0], x.0[BLOCK - 1]);
    s.set_macro(wheel, 1.0)?;
    x = block(&mut s, BLOCK)?;
    assert!(close(level(&s), 0.65) && near(x.0[BLOCK - 1], 0.5 + 0.5 * 0.65), "a second control adds its offset: .25 + .4: {}", level(&s));
    s.set_macro(reverb, 1.0)?;
    block(&mut s, BLOCK)?;
    assert!(close(level(&s), 1.0), "the sum is clamped to the range: {}", level(&s));
    assert_eq!(s.parts()[2].sends[0].level, 0.5, "B's send to the same bus is its own");
    // A part's own control reaches its own sends only.
    let own = s.add_macro("Assign 1", part)?;
    s.set_macro_targets(own, std::slice::from_ref(&send))?;
    let theirs = MacroTarget { part: other, ..send.clone() };
    assert!(s.set_macro_targets(own, &[theirs]).is_err(), "a part's control may not target another part's send");
    let none = MacroTarget { bus: other, ..send };
    assert!(s.set_macro_targets(reverb, &[none]).is_err(), "a send the part does not have is refused");
    s.set_macro(reverb, 0.5)?;
    s.set_macro(wheel, 0.5)?;
    block(&mut s, BLOCK)?;
    let folder = home.path("sends");
    s.save_performance(&folder)?;
    let mut t = session(BLOCK)?;
    t.load_performance(&folder, false)?;
    let loaded = t.macros().to_vec();
    let named = |name: &str| t.parts().iter().find(|p| p.name == name).map_or(0, |p| p.id);
    assert!(
        loaded.len() == 3
            && loaded[0].targets.len() == 1
            && loaded[0].targets[0].kind == TargetKind::SendLevel
            && loaded[0].targets[0].part == named("A")
            && loaded[0].targets[0].bus == named("Room")
            && loaded[2].part == named("A")
            && loaded[2].targets.len() == 1,
        "send targets round-trip with the Performance"
    );
    t.set_macro(loaded[0].id, 0.0)?;
    t.note(true, 60, 1.0, 0)?;
    block(&mut t, BLOCK)?;
    let y = block(&mut t, BLOCK)?;
    assert!(near(y.0[BLOCK - 1], 0.5), "the loaded control still drives the send: {}", y.0[BLOCK - 1]);
    // Gone with its send.
    s.set_send(part, room, None)?;
    s.commit()?;
    assert!(s.macros()[0].targets.is_empty() && s.macros()[1].targets.is_empty(), "removing the send drops the targets on it");
    Ok(())
}

/// A Session with a stereo input and output at Main (an interface's), the fixtures' folders bundled.
fn stereo_in() -> Res<Rig> {
    let folders = session(BLOCK)?.bundled_plugins().to_vec();
    let mut s = Session::with_layout(48000.0, BLOCK as u32, vec![Port { id: 0, channels: 2 }], vec![Port { id: 0, channels: 2 }])?;
    s.set_bundled_plugins(folders);
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}
/// A block with the steady stereo input `(left, right)`.
fn feed(s: &mut Rig, input: (f32, f32)) -> Res<(Vec<f32>, Vec<f32>)> {
    let (il, ir) = (vec![input.0; BLOCK], vec![input.1; BLOCK]);
    let (mut l, mut r) = (vec![0f32; BLOCK], vec![0f32; BLOCK]);
    s.service()?;
    assert!(forbid_allocation(|| s.audio.process_with(&[il.as_ptr(), ir.as_ptr()], &[l.as_mut_ptr(), r.as_mut_ptr()], BLOCK as u32, &[], &[], &[])), "render");
    Ok((l, r))
}
/// The parts and wires as text, in no order, for comparing a Session with its loaded copy.
fn describe(s: &Session) -> Vec<String> {
    let name = |n: u32| match n {
        GRAPH_INPUT => "input".to_owned(),
        GRAPH_OUTPUT => "output".to_owned(),
        n => s.node_name(n).unwrap_or("?").to_owned(),
    };
    let mut out = Vec::new();
    for p in s.parts() {
        let chain: Vec<String> = p.chain.iter().map(|&n| name(n)).collect();
        out.push(format!("part {} {} {chain:?} {:?} {:?} {} bus {} sends {:?}", p.id, p.name, p.input.kind, p.input.zones, p.output, p.bus, p.sends));
    }
    for w in s.wires() {
        out.push(format!(
            "wire {:?} {:?} {} {}:{} {}:{} {:?} {:?} send {} {} {} {}{}{}",
            w.kind, w.owner, w.part, name(w.from), w.from_port, name(w.to), w.to_port, w.channels, w.zones, w.send, w.level, w.pan, w.mute, w.solo, w.connected
        ));
    }
    out.sort();
    out
}

// What a saved Performance keeps of its parts and wires: an audio-input part, the owner and flags of wires, a user wire's Mix and
// channel pairs; loaded, it plays the same; a file with a node in two parts, or an unsupported format version, is refused with the
// session as it was.
#[test]
fn parts_and_wires_round_trip_and_hostile_files_are_refused() -> Res {
    let Some([fixture, audio, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_AUDIO", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("parts-persistence")?;
    place("", 0);
    let mut s = stereo_in()?;
    let synth = s.add("synth", &fixture, SYNTH)?;
    let a = s.add("a", &audio, "org.oscairn.test.audio-ports")?;
    let fx = s.add("fx", &delay, "")?;
    let upper = oscairn_control::session::NoteZone { low_key: 48, transpose: -12, curve: 1.5, ..Default::default() };
    let keys = s.add_part("Keys", PartInput { zones: vec![upper], ..PartInput::default() }, None)?;
    s.insert_into_part(keys, 0, synth, Default::default())?;
    s.insert_into_part(keys, 1, fx, Default::default())?;
    let guitar = s.add_part("Guitar", PartInput { kind: InputKind::Audio, ..PartInput::default() }, None)?;
    s.insert_into_part(guitar, 0, a, Default::default())?;
    let room = s.add_part("Room", bus(), None)?;
    s.set_send(keys, room, Some(0.4))?;
    s.set_part_output(guitar, room, None)?;
    s.connect_audio(synth, a)?; // synth's mono into a's stereo main: a user wire into a Mix with the guitar's input
    let user = s.wires().iter().find(|w| w.from == synth && w.to == a && w.kind == WireKind::Audio).map(|w| w.id).ok_or("no wire")?;
    s.set_mix(user, 0.5, 0.25, false, false)?;
    s.connect_ports(Wire { from: GRAPH_INPUT, from_port: 0, to: a, to_port: 20, channels: vec![(1, 0)], ..Wire::default() })?;
    s.set_parameter(synth, GAIN, 0.5)?;
    s.commit()?;
    feed(&mut s, (0.3, 0.1))?;
    let saved = home.path("saved");
    s.save_performance(&saved)?;
    let mut t = stereo_in()?;
    t.load_performance(&saved, false)?;
    assert_eq!(describe(&t), describe(&s), "parts and wires round-trip");
    assert!(s.wires().iter().any(|w| w.owner == WireOwner::User && w.channels == [(1, 0)]), "a user wire with a channel pair is among them");
    assert!(t.parts()[0].input.zones.len() == 1 && t.parts()[0].input.zones[0].transpose == -12, "the part's zone round-trips");
    s.note(true, 60, 1.0, 0)?;
    t.note(true, 60, 1.0, 0)?;
    let (mut same, mut energy) = (true, 0.0f64);
    for _ in 0..20 {
        let (x, y) = (feed(&mut s, (0.3, 0.1))?, feed(&mut t, (0.3, 0.1))?);
        same = same && x == y;
        energy += x.0.iter().map(|v| f64::from(v.abs())).sum::<f64>();
    }
    assert!(same && energy > 0.0, "the loaded Performance plays the same");
    // A file listing one node in two parts is refused, the session untouched.
    let text = std::fs::read_to_string(std::path::Path::new(&saved).join("performance.json")).map_err(|e| e.to_string())?;
    let key_after = |text: &str, name: &str| -> Res<(usize, usize)> {
        let at = text.find(&format!("\"name\":\"{name}\"")).ok_or("no part")?;
        let at = text[at..].find("\"chain\":[\"").ok_or("no chain")? + at + 10;
        Ok((at, text[at..].find('"').ok_or("no end")? + at))
    };
    let (ks, ke) = key_after(&text, "Keys")?;
    let (gs, ge) = key_after(&text, "Guitar")?;
    let twice_text = format!("{}{}{}", &text[..gs], &text[ks..ke], &text[ge..]);
    let copy = |name: &str, text: &str| -> Res<String> {
        let folder = home.path(name);
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(&saved).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if entry.path().is_file() {
                std::fs::copy(entry.path(), std::path::Path::new(&folder).join(entry.file_name())).map_err(|e| e.to_string())?;
            }
        }
        std::fs::write(std::path::Path::new(&folder).join("performance.json"), text).map_err(|e| e.to_string())?;
        Ok(folder)
    };
    let before = describe(&t);
    let said = t.load_performance(&copy("twice", &twice_text)?, false).err().unwrap_or_default();
    assert!(said.contains("two parts") && describe(&t) == before, "a node in two parts is refused in a file: {said}");
    // An earlier format version is refused clearly, the session untouched.
    let old = text.replacen("\"version\":14", "\"version\":12", 1);
    assert_ne!(old, text, "the manifest names version 14");
    let said = t.load_performance(&copy("version-12", &old)?, false).err().unwrap_or_default();
    assert!(said.contains("unsupported format version") && describe(&t) == before, "an unsupported version is refused and the session kept: {said}");
    Ok(())
}

fn tail_peak(s: &mut Rig) -> Res<f64> {
    let mut peak = 0.0f64;
    for _ in 0..(48000.0 * 0.6 / BLOCK as f64) as usize {
        peak = peak.max(f64::from(block(s, BLOCK)?.0[0].abs()));
    }
    Ok(peak)
}
/// The blocks a switch or a mode change fades over (the engine's 5 ms ramp), and then some.
fn faded(s: &mut Rig) -> Res<(Vec<f32>, Vec<f32>)> {
    let mut last = block(s, BLOCK)?;
    for _ in 0..5 {
        last = block(s, BLOCK)?;
    }
    Ok(last)
}
fn wet_only(s: &mut Rig, fx: u32) -> Res {
    s.set_parameter(fx, 1, 0.75)?;
    s.set_parameter(fx, 2, 0.0)?;
    s.set_parameter(fx, 3, 1.0).map(|_| ())
}
/// A synth at gain .25 and the delay (wet only) in one part's chain.
fn delay_part(fixture: &str, delay: &str) -> Res<(Rig, u32, u32)> {
    let mut s = session(BLOCK)?;
    let (synth, fx) = (s.add("synth", fixture, SYNTH)?, s.add("fx", delay, "")?);
    s.set_parameter(synth, GAIN, 0.25)?;
    wet_only(&mut s, fx)?;
    let part = s.add_part("A", PartInput::default(), None)?;
    s.insert_into_part(part, 0, synth, Default::default())?;
    s.insert_into_part(part, 1, fx, Default::default())?;
    s.commit()?;
    Ok((s, synth, fx))
}

// What a plugin does when it is off: a series chain passes the dry signal around it, with its tail or not, or nothing (silent).
#[test]
fn an_off_plugin_follows_its_off_mode_in_a_series_chain() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("parts-off-series")?;
    place("", 0);
    {
        let mut s = session(BLOCK)?;
        let (synth, fx) = (s.add("synth", &fixture, SYNTH)?, s.add("fx", &fixture, EFFECT)?);
        s.set_parameter(synth, GAIN, 0.25)?;
        s.set_parameter(fx, GAIN, 0.5)?;
        let part = s.add_part("A", PartInput::default(), None)?;
        s.insert_into_part(part, 0, synth, Default::default())?;
        s.insert_into_part(part, 1, fx, Default::default())?;
        s.commit()?;
        assert!(s.off_mode(synth) == OffMode::BypassTrails && s.off_mode(fx) == OffMode::BypassTrails, "a series chain's default is bypass with trails");
        s.note(true, 60, 1.0, 0)?;
        block(&mut s, BLOCK)?;
        let heard = block(&mut s, BLOCK)?.0[0];
        assert!(near(heard, 0.125), "the series effect on: {heard}");
        s.set_node_enabled(fx, false)?;
        s.commit()?;
        let heard = faded(&mut s)?.0[0];
        assert!(near(heard, 0.25), "off in a series chain: what reached it passes around it: {heard}");
        s.set_node_off_mode(fx, OffMode::Silent)?;
        s.commit()?;
        let heard = faded(&mut s)?.0[0];
        assert!(near(heard, 0.0), "silent in a series chain: nothing passes: {heard}");
        s.set_node_off_mode(fx, OffMode::BypassNoTrails)?;
        s.commit()?;
        let heard = faded(&mut s)?.0[0];
        assert!(near(heard, 0.25), "bypass, no trails, in a series chain: the dry signal passes: {heard}");
        s.note(false, 60, 0.0, 0)?;
        block(&mut s, BLOCK)?;
    }
    // A series wet/dry delay off in each mode: with trails the tail rings out on top of the dry; no trails cuts at once; silent
    // passes nothing and the tail rings out.
    {
        let (mut s, _, fx) = delay_part(&fixture, &delay)?;
        s.note(true, 60, 1.0, 0)?;
        block(&mut s, BLOCK)?;
        block(&mut s, BLOCK)?;
        s.note(false, 60, 0.0, 0)?;
        let heard = block(&mut s, BLOCK)?.0[0];
        assert!(near(heard, 0.0), "the delay's dry note has ended: {heard}");
        s.set_node_enabled(fx, false)?;
        s.commit()?;
        assert!(tail_peak(&mut s)? > 1e-4, "off with trails: the tail rings out");
    }
    {
        let (mut s, _, fx) = delay_part(&fixture, &delay)?;
        s.set_node_off_mode(fx, OffMode::BypassNoTrails)?;
        s.commit()?;
        s.note(true, 60, 1.0, 0)?;
        block(&mut s, BLOCK)?;
        let heard = block(&mut s, BLOCK)?.0[0];
        assert!(near(heard, 0.25), "bypass, no trails: the dry signal passes around: {heard}");
        s.note(false, 60, 0.0, 0)?;
        block(&mut s, BLOCK)?;
        s.set_node_enabled(fx, false)?;
        s.commit()?;
        let cut = tail_peak(&mut s)?;
        assert!(cut == 0.0, "bypass, no trails: the output is cut at once, no tail: {cut}");
    }
    {
        let (mut s, _, fx) = delay_part(&fixture, &delay)?;
        s.note(true, 60, 1.0, 0)?;
        block(&mut s, BLOCK)?;
        block(&mut s, BLOCK)?;
        s.set_node_off_mode(fx, OffMode::Silent)?;
        s.commit()?;
        s.set_node_enabled(fx, false)?;
        s.commit()?;
        let heard = faded(&mut s)?.0[0];
        assert!(near(heard, 0.0), "silent: nothing passes, the dry signal does not: {heard}");
        s.note(false, 60, 0.0, 0)?;
        block(&mut s, BLOCK)?;
        assert!(tail_peak(&mut s)? > 1e-4, "silent: the tail rings out");
    }
    Ok(())
}

// Trails ring out without a click: switched off as its tail rings, with trails or silent, the delay plays on sample for sample as
// it would have left on.
#[test]
fn a_ringing_tail_switched_off_plays_on_without_a_click() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("parts-off-trails")?;
    place("", 0);
    for mode in [OffMode::BypassTrails, OffMode::Silent] {
        let ((mut on, _, on_fx), (mut off, _, off_fx)) = (delay_part(&fixture, &delay)?, delay_part(&fixture, &delay)?);
        on.set_node_off_mode(on_fx, mode)?;
        on.commit()?;
        off.set_node_off_mode(off_fx, mode)?;
        off.commit()?;
        on.note(true, 60, 1.0, 0)?;
        off.note(true, 60, 1.0, 0)?;
        for _ in 0..4 {
            block(&mut on, BLOCK)?;
            block(&mut off, BLOCK)?;
        }
        on.note(false, 60, 0.0, 0)?;
        off.note(false, 60, 0.0, 0)?;
        block(&mut on, BLOCK)?;
        block(&mut off, BLOCK)?;
        off.set_node_enabled(off_fx, false)?;
        off.commit()?;
        let (mut worst, mut peak) = (0.0f64, 0.0f64);
        for _ in 0..(48000.0 * 0.6 / BLOCK as f64) as usize {
            let (a, b) = (block(&mut on, BLOCK)?.0, block(&mut off, BLOCK)?.0);
            for (x, y) in a.iter().zip(&b) {
                worst = worst.max(f64::from((x - y).abs()));
                peak = peak.max(f64::from(x.abs()));
            }
        }
        assert!(peak > 1e-3, "the delay's tail sounds: {mode:?}");
        assert!(worst < 1e-6, "off as its tail rings, it rings out as if left on, no click: {mode:?}, {worst}");
    }
    Ok(())
}

/// The last sample of each channel, and the largest step between two samples since: a click's measure.
struct Track {
    last: [f32; 2],
    ramp: f64,
}
impl Track {
    fn run(&mut self, s: &mut Rig, n: usize) -> Res<f64> {
        let mut step = 0.0f64;
        for _ in 0..n {
            let (l, r) = block(s, BLOCK)?;
            for (c, y) in [l, r].iter().enumerate() {
                for &v in y {
                    step = step.max(f64::from((v - self.last[c]).abs()));
                    self.last[c] = v;
                }
            }
        }
        Ok(step)
    }
    /// An edit, committed, and what it did: the level it moved by, and no step past twice a linear fade's.
    fn change(&mut self, s: &mut Rig, what: &str, edit: &dyn Fn(&mut Rig) -> Res, moves: bool) -> Res {
        let before = self.last;
        edit(s)?;
        s.commit()?;
        let step = self.run(s, (48000.0 * 0.03 / BLOCK as f64) as usize)?; // the ramp and the plan settling after it
        let level = f64::from((self.last[0] - before[0]).abs().max((self.last[1] - before[1]).abs()));
        assert!(!moves || level > 0.02, "{what}: the level changes: {level}");
        assert!(step <= 2.0 * level / self.ramp + 1e-6, "{what}: a fade, no click: {step} against a fade's {}", level / self.ramp);
        Ok(())
    }
}

// A cut or a change of mode, done, undone or redone, fades over the engine's ramp (5 ms), no click: a held note through the delay,
// steady on both sides, so the only steps are the change's. Each change's largest step between two samples is at most twice a
// linear fade's over the level it changes by.
#[test]
fn a_cut_or_a_mode_change_fades_over_the_ramp() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let _home = Home::new("parts-off-fade")?;
    place("", 0);
    let ramp = 48000.0 * 0.005;
    let (mut s, _, fx) = delay_part(&fixture, &delay)?;
    s.set_node_off_mode(fx, OffMode::BypassNoTrails)?;
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    let mut track = Track { last: [0f32; 2], ramp };
    track.run(&mut s, (48000.0 * 0.6 / BLOCK as f64) as usize)?; // the echo of the held note sounds, steady after the note on
    track.change(&mut s, "a ringing delay switched off, no trails", &|s| s.set_node_enabled(fx, false), true)?;
    track.change(&mut s, "switched on again", &|s| s.set_node_enabled(fx, true), true)?;
    track.change(&mut s, "switching it on undone", &|s| s.undo().map(|done| assert!(done, "undo")), true)?;
    track.change(&mut s, "and redone", &|s| s.redo().map(|done| assert!(done, "redo")), true)?;
    s.set_node_off_mode(fx, OffMode::BypassTrails)?;
    s.commit()?;
    track.run(&mut s, (48000.0 * 0.6 / BLOCK as f64) as usize)?;
    track.change(&mut s, "off with trails: its input crosses to the path around it", &|s| s.set_node_enabled(fx, false), false)?;
    track.change(&mut s, "its ringing tail cut, bypass with trails to no trails", &|s| s.set_node_off_mode(fx, OffMode::BypassNoTrails), true)?;
    track.change(&mut s, "its tail back, no trails to bypass with trails", &|s| s.set_node_off_mode(fx, OffMode::BypassTrails), true)?;
    track.run(&mut s, (48000.0 * 0.4 / BLOCK as f64) as usize)?; // the tail has rung out: only the dry path sounds
    track.change(&mut s, "the dry path out, bypass with trails to silent", &|s| s.set_node_off_mode(fx, OffMode::Silent), true)?;
    track.change(&mut s, "the dry path back, silent to bypass with trails", &|s| s.set_node_off_mode(fx, OffMode::BypassTrails), true)?;
    track.change(&mut s, "the mode change undone: silent again", &|s| s.undo().map(|done| assert!(done, "undo")), true)?;
    track.change(&mut s, "and redone", &|s| s.redo().map(|done| assert!(done, "redo")), true)?;
    s.note(false, 60, 0.0, 0)?;
    block(&mut s, BLOCK)?;
    Ok(())
}

// A split lane's, a user wire branch's and a bus's default is silent; the mode is stored per node and kept by the Performance.
#[test]
fn an_off_plugin_in_a_lane_a_branch_or_a_bus_is_silent_by_default() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("parts-off-places")?;
    place("", 0);
    let three = |s: &mut Rig| -> Res<(u32, u32, u32)> {
        let (synth, fx1, fx2) = (s.add("synth", &fixture, SYNTH)?, s.add("fx1", &fixture, EFFECT)?, s.add("fx2", &fixture, EFFECT)?);
        s.set_parameter(synth, GAIN, 0.25)?;
        s.set_parameter(fx1, GAIN, 0.5)?;
        s.set_parameter(fx2, GAIN, 0.5)?;
        Ok((synth, fx1, fx2))
    };
    // A split lane: one lane off leaves the other; all off leaves nothing; an off plugin before an on one passes it nothing; an
    // empty lane stays dry.
    {
        let mut s = session(BLOCK)?;
        let (synth, fx1, fx2) = three(&mut s)?;
        let part = s.add_part("A", PartInput::default(), None)?;
        let split = s.add_split(part, 0, Default::default(), oscairn_control::session::SplitKind::Copy, 0, 0)?;
        s.insert_into_part(part, 0, synth, Default::default())?;
        s.insert_into_part(part, 0, fx1, oscairn_control::session::ChainPlace { split, lane: 0 })?;
        s.insert_into_part(part, 0, fx2, oscairn_control::session::ChainPlace { split, lane: 1 })?;
        s.commit()?;
        assert!(s.off_mode(fx1) == OffMode::Silent && s.off_mode(fx2) == OffMode::Silent, "a split lane's default is silent");
        s.note(true, 60, 1.0, 0)?;
        block(&mut s, BLOCK)?;
        let heard = block(&mut s, BLOCK)?.0[0];
        assert!(near(heard, 0.25), "both lanes on: {heard}");
        s.set_node_enabled(fx1, false)?;
        s.commit()?;
        let heard = faded(&mut s)?.0[0];
        assert!(near(heard, 0.125), "one lane off: only the other lane sounds: {heard}");
        s.set_node_enabled(fx2, false)?;
        s.commit()?;
        let heard = faded(&mut s)?.0[0];
        assert!(near(heard, 0.0), "all lanes off: nothing sounds: {heard}");
        s.set_node_enabled(fx1, true)?;
        s.set_node_enabled(fx2, true)?;
        s.commit()?;
        s.set_node_enabled(fx1, false)?;
        s.commit()?;
        let heard = faded(&mut s)?.0[0];
        assert!(near(heard, 0.125), "an off plugin before an on one in a lane: the on one is fed nothing: {heard}");
        s.set_node_enabled(fx1, false)?;
        s.commit()?;
        s.remove_from_part(part, fx2)?;
        s.commit()?;
        block(&mut s, BLOCK)?;
        let heard = block(&mut s, BLOCK)?.0[0];
        assert!(near(heard, 0.25), "an empty lane stays a dry path: {heard}");
        s.note(false, 60, 0.0, 0)?;
        block(&mut s, BLOCK)?;
    }
    // A user wire branch: one branch off leaves the other and the part.
    {
        let mut s = session(BLOCK)?;
        let (synth, fx1, fx2) = three(&mut s)?;
        let part = s.add_part("A", PartInput::default(), None)?;
        s.insert_into_part(part, 0, synth, Default::default())?;
        s.connect_audio(synth, fx1)?;
        s.connect_audio(fx1, GRAPH_OUTPUT)?;
        s.connect_audio(synth, fx2)?;
        s.connect_audio(fx2, GRAPH_OUTPUT)?;
        s.commit()?;
        assert!(s.off_mode(fx1) == OffMode::Silent && s.off_mode(fx2) == OffMode::Silent, "a user wire branch's default is silent");
        s.note(true, 60, 1.0, 0)?;
        block(&mut s, BLOCK)?;
        let heard = block(&mut s, BLOCK)?.0[0];
        assert!(near(heard, 0.5), "both branches on: {heard}");
        s.set_node_enabled(fx1, false)?;
        s.commit()?;
        let heard = faded(&mut s)?.0[0];
        assert!(near(heard, 0.375), "one branch off: the other and the part sound: {heard}");
        s.note(false, 60, 0.0, 0)?;
        block(&mut s, BLOCK)?;
    }
    // A bus: the send to it contributes nothing when its effect is off.
    {
        let mut s = session(BLOCK)?;
        let (synth, fx) = (s.add("synth", &fixture, SYNTH)?, s.add("fx", &fixture, EFFECT)?);
        s.set_parameter(synth, GAIN, 0.25)?;
        s.set_parameter(fx, GAIN, 0.5)?;
        let (part, room) = (s.add_part("A", PartInput::default(), None)?, s.add_part("Room", bus(), None)?);
        s.insert_into_part(part, 0, synth, Default::default())?;
        s.insert_into_part(room, 0, fx, Default::default())?;
        s.set_send(part, room, Some(0.5))?;
        s.commit()?;
        assert!(s.off_mode(fx) == OffMode::Silent, "a bus's default is silent");
        s.note(true, 60, 1.0, 0)?;
        block(&mut s, BLOCK)?;
        let heard = block(&mut s, BLOCK)?.0[0];
        assert!(near(heard, 0.3125), "the send on: {heard}");
        s.set_node_enabled(fx, false)?;
        s.commit()?;
        let heard = faded(&mut s)?.0[0];
        assert!(near(heard, 0.25), "the bus's effect off: only the part sounds: {heard}");
        s.set_node_off_mode(fx, OffMode::BypassTrails)?;
        s.commit()?;
        let heard = faded(&mut s)?.0[0];
        assert!(near(heard, 0.375), "the bus's effect off with trails: the send passes around it: {heard}");
        s.note(false, 60, 0.0, 0)?;
        block(&mut s, BLOCK)?;
    }
    // The mode is stored per node and kept by the Performance.
    {
        let mut s = session(BLOCK)?;
        let (synth, fx) = (s.add("synth", &fixture, SYNTH)?, s.add("fx", &fixture, EFFECT)?);
        s.set_parameter(synth, GAIN, 0.25)?;
        s.set_parameter(fx, GAIN, 0.5)?;
        let part = s.add_part("A", PartInput::default(), None)?;
        s.insert_into_part(part, 0, synth, Default::default())?;
        s.insert_into_part(part, 1, fx, Default::default())?;
        s.commit()?;
        s.set_node_off_mode(fx, OffMode::Silent)?;
        s.set_node_enabled(fx, false)?;
        s.commit()?;
        let folder = home.path("off-modes");
        s.save_performance(&folder)?;
        let mut t = session(BLOCK)?;
        t.load_performance(&folder, false)?;
        let loaded = t.node_id("fx").ok_or("no fx")?;
        assert!(t.off_mode(loaded) == OffMode::Silent, "the mode round-trips");
        t.note(true, 60, 1.0, 0)?;
        block(&mut t, BLOCK)?;
        let heard = block(&mut t, BLOCK)?.0[0];
        assert!(near(heard, 0.0), "and the loaded Performance applies it: {heard}");
    }
    Ok(())
}

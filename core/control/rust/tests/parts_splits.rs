// SPDX-License-Identifier: AGPL-3.0-or-later
#![allow(clippy::indexing_slicing)]
//! parts.cpp's splits and sound splits on the Rust Session, and the audition steps parts_scenes.rs left: two zoned layers joining
//! into an effect and a dry and a wet lane, each rendered exactly as the same graph wired by hand and again after a save; a
//! lane's solo, mute and Mix, a split inside a lane, removing a split, and a split bus; the zones a part's input and a lane pass
//! in turn; the Split and Join nodes (left/right, mid/side, bands) against a hand-wired graph; a Sound kept in a part and
//! undone, and a silent Performance auditioned over. Its own test binary: the environment and the data folder are the process's.
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, InputKind, Lane, NoteZone, PartInput, PerformanceInfo, Session, SplitKind, Wire, WireKind, GRAPH_INPUT, GRAPH_OUTPUT, SPLIT_MARK};
use oscairn_engine_core::graph::{Connection, Port};

const GAIN: u32 = 7;
const SYNTH: &str = "org.kick.test.synth";
const SPLIT: &str = "org.oscairn.split";
const JOIN: &str = "org.oscairn.join";

fn near(a: f32, b: f64) -> bool {
    (f64::from(a) - b).abs() < 1e-6
}
/// A block's first left sample.
fn run(s: &mut Rig) -> Res<f32> {
    Ok(block(s, FRAMES)?.0[0])
}
fn lane(level: f64) -> Lane {
    Lane { level, ..Lane::default() }
}
fn muted() -> Lane {
    Lane { mute: true, ..Lane::default() }
}

// Two zoned layers joining into one effect, inside the part's own zone, against the same graph wired by hand, saved and opened.
#[test]
fn two_zoned_layers_and_a_dry_and_a_wet_lane_render_as_wired_by_hand() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("parts-splits")?;
    place("", 0);
    let keyboard = NoteZone { low_key: 36, high_key: 96, ..NoteZone::default() };
    let mut s = session(FRAMES)?;
    let (low, high, fx) = (s.add("low", &fixture, SYNTH)?, s.add("high", &fixture, SYNTH)?, s.add("fx", &delay, "")?);
    s.set_parameter(low, GAIN, 0.25)?;
    s.set_parameter(high, GAIN, 0.5)?;
    let keys = s.add_part("Keys", PartInput { zones: vec![keyboard], ..PartInput::default() }, None)?;
    let split = s.add_split(keys, 0, ChainPlace::default(), SplitKind::Copy, 0, 0)?;
    s.insert_into_part(keys, 0, low, ChainPlace { split, lane: 0 })?;
    s.insert_into_part(keys, 0, high, ChainPlace { split, lane: 1 })?;
    s.insert_into_part(keys, 1, fx, ChainPlace::default())?; // after the split: both lanes join into it
    let (below, above) = (NoteZone { high_key: 59, ..NoteZone::default() }, NoteZone { low_key: 60, ..NoteZone::default() });
    s.set_lane(keys, split, 0, &Lane { zones: vec![below], level: 0.5, ..Lane::default() })?;
    s.set_lane(keys, split, 1, &Lane { zones: vec![above], level: 0.8, ..Lane::default() })?;
    s.commit()?;

    let by_hand = || -> Res<Rig> {
        let mut g = session(FRAMES)?;
        let (gl, gh, gr) = (g.add("low", &fixture, SYNTH)?, g.add("high", &fixture, SYNTH)?, g.add("fx", &delay, "")?);
        g.set_parameter(gl, GAIN, 0.25)?;
        g.set_parameter(gh, GAIN, 0.5)?;
        let (lower, upper) = (NoteZone { high_key: 59, ..keyboard }, NoteZone { low_key: 60, ..keyboard });
        for (node, zone, gain) in [(gl, lower, 0.5), (gh, upper, 0.8)] {
            g.connect_ports(Wire { kind: WireKind::Notes, from: GRAPH_INPUT, to: node, zones: vec![zone], ..Wire::default() })?;
            g.connect_audio(node, gr)?;
            let id = g.wires().iter().find(|w| w.from == node && w.to == gr).map(|w| w.id).ok_or("no wire into the effect")?;
            g.set_mix(id, gain, 0.0, false, false)?;
        }
        g.connect_audio(gr, GRAPH_OUTPUT)?;
        g.commit()?;
        Ok(g)
    };
    // Renders a session against a fresh hand-wired one, with keys outside, below and above the split.
    let compare = |x: &mut Rig| -> Res<bool> {
        let mut g = by_hand()?;
        let (mut same, mut energy) = (true, 0.0f64);
        for at in 0..300 {
            // The fixture sounds the same for one key or several, so the high key plays alone first.
            let keys: &[(bool, i32)] = match at {
                1 => &[(true, 72)],
                10 => &[(true, 30), (true, 40), (true, 100)],
                30 => &[(false, 30), (false, 40), (false, 72), (false, 100)],
                _ => &[],
            };
            for &(on, key) in keys {
                x.note(on, key, if on { 1.0 } else { 0.0 }, 0)?;
                g.note(on, key, if on { 1.0 } else { 0.0 }, 0)?;
            }
            let (a, b) = (block(x, FRAMES)?, block(&mut g, FRAMES)?);
            same = same && a == b;
            energy += a.0.iter().map(|v| f64::from(v.abs())).sum::<f64>();
        }
        Ok(same && energy > 0.0)
    };
    assert!(compare(&mut s)?, "two zoned layers joining into an effect render exactly as wired by hand");

    // Saved and opened again, it plays the same.
    let saved = home.path("splits");
    s.save_performance(&saved)?;
    let mut t = session(FRAMES)?;
    t.load_performance(&saved, false)?;
    let p = &t.parts()[0];
    assert!(
        t.parts().len() == 1
            && p.splits.len() == 1
            && p.splits[0].lanes[1].level == 0.8
            && p.splits[0].lanes[0].chain.len() == 1
            && p.chain.len() == 2
            && p.chain[0] & SPLIT_MARK != 0,
        "the split round-trips"
    );
    assert!(compare(&mut t)?, "the opened Performance also renders as wired by hand");

    // A dry lane and a wet lane after an instrument, joining where the part plays.
    let mut s = session(FRAMES)?;
    let (synth, fx) = (s.add("synth", &fixture, SYNTH)?, s.add("fx", &delay, "")?);
    s.set_parameter(synth, GAIN, 0.5)?;
    let lead = s.add_part("Lead", PartInput::default(), None)?;
    s.insert_into_part(lead, 0, synth, ChainPlace::default())?;
    let split = s.add_split(lead, 1, ChainPlace::default(), SplitKind::Copy, 0, 0)?;
    s.insert_into_part(lead, 0, fx, ChainPlace { split, lane: 1 })?;
    s.set_lane(lead, split, 0, &lane(0.5))?;
    s.set_lane(lead, split, 1, &lane(0.25))?;
    s.commit()?;
    let mut g = session(FRAMES)?;
    let (gs, gr) = (g.add("synth", &fixture, SYNTH)?, g.add("fx", &delay, "")?);
    g.set_parameter(gs, GAIN, 0.5)?;
    g.connect_notes(GRAPH_INPUT, gs)?;
    g.connect_audio(gs, GRAPH_OUTPUT)?;
    g.connect_audio(gs, gr)?;
    g.connect_audio(gr, GRAPH_OUTPUT)?;
    let wire = |g: &Rig, from: u32, to: u32| g.wires().iter().find(|w| w.from == from && w.to == to).map(|w| w.id).ok_or("no wire");
    let (dry, out) = (wire(&g, gs, GRAPH_OUTPUT)?, wire(&g, gr, GRAPH_OUTPUT)?);
    g.set_mix(dry, 0.5, 0.0, false, false)?;
    g.set_mix(out, 0.25, 0.0, false, false)?;
    g.commit()?;
    let mut same = true;
    for at in 0..200 {
        if at == 1 {
            s.note(true, 60, 1.0, 0)?;
            g.note(true, 60, 1.0, 0)?;
        }
        if at == 20 {
            s.note(false, 60, 0.0, 0)?;
            g.note(false, 60, 0.0, 0)?;
        }
        same = same && block(&mut s, FRAMES)? == block(&mut g, FRAMES)?;
    }
    assert!(same, "dry and wet lanes render exactly as wired by hand");
    Ok(())
}

// A lane's Mix, solo and mute heard through the fixture's steady output; a split inside a lane; removing a split; a bus that splits.
#[test]
fn a_lanes_mix_solo_nesting_and_a_split_bus_are_heard() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-lanes")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (low, high) = (s.add("low", &fixture, SYNTH)?, s.add("high", &fixture, SYNTH)?);
    s.set_parameter(low, GAIN, 0.25)?;
    s.set_parameter(high, GAIN, 0.5)?;
    let part = s.add_part("Layers", PartInput::default(), None)?;
    let split = s.add_split(part, 0, ChainPlace::default(), SplitKind::Copy, 0, 0)?;
    s.insert_into_part(part, 0, low, ChainPlace { split, lane: 0 })?;
    s.insert_into_part(part, 0, high, ChainPlace { split, lane: 1 })?;
    s.commit()?;
    run(&mut s)?;
    s.note(true, 60, 1.0, 0)?;
    let x = run(&mut s)?;
    assert!(near(x, 0.75), "both layers: {x}");
    s.set_lane(part, split, 1, &Lane { solo: true, ..Lane::default() })?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x, 0.5), "the soloed lane alone: {x}");
    s.set_lane(part, split, 1, &muted())?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x, 0.25), "the muted lane silent: {x}");
    s.set_lane(part, split, 1, &Lane::default())?;
    s.commit()?;
    let lane_wire = s.wires().iter().find(|w| w.split == split && w.kind == WireKind::Audio).map(|w| w.id).ok_or("no lane wire")?;
    assert!(s.set_mix(lane_wire, 1.0, 0.0, false, false).is_err(), "a lane's wire takes its Mix from the lane");

    // A split inside a lane: the high layer reaches Main twice, at half level each.
    let inner = s.add_split(part, 1, ChainPlace { split, lane: 1 }, SplitKind::Copy, 0, 0)?;
    s.set_lane(part, inner, 0, &lane(0.5))?;
    s.set_lane(part, inner, 1, &lane(0.5))?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x, 0.75), "a nested split joins at its lanes' levels: {x}");
    s.remove_lane(part, inner, 1)?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x, 0.5), "one nested lane left at half level: {x}");
    // Removing the outer split keeps its first lane's chain; the rest leave the part.
    s.remove_split(part, split)?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(s.parts()[0].chain == [low] && s.parts()[0].splits.is_empty(), "the first lane's chain stays, the nested split goes");
    assert!(near(x, 0.25), "only the low layer plays: {x}");

    // A bus that splits: a send enters each lane at its Mix; empty lanes go on to where the bus plays.
    let room = s.add_part("Room", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
    let bus_split = s.add_split(room, 0, ChainPlace::default(), SplitKind::Copy, 0, 0)?;
    s.set_lane(room, bus_split, 0, &lane(0.5))?;
    s.set_lane(room, bus_split, 1, &lane(0.25))?;
    s.set_send(part, room, Some(1.0))?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x, 0.25 + 0.25 * 0.75), "a send into a split bus: the low layer dry plus both bus lanes: {x}");
    s.set_lane(room, bus_split, 1, &muted())?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x, 0.25 + 0.25 * 0.5), "a muted bus lane silences its share of the send: {x}");
    s.set_part_output(part, room, None)?;
    s.commit()?;
    let x = run(&mut s)?;
    assert!(near(x, 0.25 * 0.5 + 0.25 * 0.5), "playing through the split bus too: {x}");
    let join_wire = s.wires().iter().find(|w| w.part == part && w.split == bus_split).map(|w| w.id).ok_or("no wire into the bus lane")?;
    assert!(s.set_mix(join_wire, 1.0, 0.0, false, false).is_err(), "a wire into a bus lane takes its Mix from the lane");
    s.note(false, 60, 0.0, 0)?;
    run(&mut s)?;
    Ok(())
}

// Zones in turn: the lane sees the part zone's transposed keys and shaped velocity (parts.cpp's intersectZones, seen on the wire into
// the lane's plugin), the velocity bits the same on every platform.
#[test]
fn a_lane_sees_the_part_zones_transposed_keys_and_shaped_velocity() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("parts-lane-zones")?;
    place("", 0);
    let zones_into_lane = |part_zone: NoteZone, lane_zone: NoteZone| -> Res<(Vec<NoteZone>, f32)> {
        let mut s = session(FRAMES)?;
        let synth = s.add("synth", &fixture, SYNTH)?;
        s.set_parameter(synth, GAIN, 0.5)?;
        let part = s.add_part("P", PartInput { zones: vec![part_zone], ..PartInput::default() }, None)?;
        let split = s.add_split(part, 0, ChainPlace::default(), SplitKind::Copy, 0, 0)?;
        s.insert_into_part(part, 0, synth, ChainPlace { split, lane: 0 })?;
        s.set_lane(part, split, 0, &Lane { zones: vec![lane_zone], ..Lane::default() })?;
        s.commit()?;
        let zones = s.wires().iter().find(|w| w.from == GRAPH_INPUT && w.to == synth && w.kind == WireKind::Notes).map(|w| w.zones.clone()).unwrap_or_default();
        s.note(true, 50, 1.0, 0)?;
        block(&mut s, FRAMES)?;
        Ok((zones, block(&mut s, FRAMES)?.0[FRAMES - 1]))
    };
    let a = NoteZone { low_key: 36, high_key: 96, transpose: 12, curve: 2.0, ..NoteZone::default() };
    let b = NoteZone { low_key: 60, low_velocity: 0.25, ..NoteZone::default() };
    let (z, _) = zones_into_lane(a, b)?;
    assert!(
        z.len() == 1 && z[0].low_key == 48 && z[0].high_key == 96 && z[0].transpose == 12 && (z[0].low_velocity - 0.5).abs() < 1e-12 && z[0].curve == 2.0,
        "keys 48-96 reach 60 and up after +12; velocity .5 reaches .25 after the curve: {z:?}"
    );
    let c = NoteZone { high_key: 40, ..NoteZone::default() };
    let (z, heard) = zones_into_lane(a, c)?;
    assert!(z.is_empty() && heard == 0.0, "no overlap: no zone, and a note the lane cannot take is not heard: {z:?} {heard}");
    // A velocity curve where macOS's libm and glibc's round apart: the same bits everywhere.
    let half = NoteZone { curve: 0.5, ..NoteZone::default() };
    let (z, _) = zones_into_lane(half, NoteZone { low_velocity: 119.0 / 127.0, ..NoteZone::default() })?;
    assert!(z.len() == 1 && z[0].low_velocity.to_bits() == 0x3fec_1871_63c9_9737, "velocity 119 after a curve of .5: macOS's pow(x, 2) is one ulp below: {z:?}");
    Ok(())
}

/// A Session with a stereo input and output at Main (an interface's), the fixtures' folders bundled.
fn stereo_in() -> Res<Rig> {
    let folders = session(FRAMES)?.bundled_plugins().to_vec();
    let mut s = Session::with_layout(48000.0, FRAMES as u32, vec![Port { id: 0, channels: 2 }], vec![Port { id: 0, channels: 2 }])?;
    s.set_bundled_plugins(folders);
    let audio = s.take_audio().ok_or("no audio half")?;
    Ok(Rig { audio, s })
}
/// A block with the stereo input `(left, right)` per sample.
fn feed(s: &mut Rig, input: &(Vec<f32>, Vec<f32>)) -> Res<(Vec<f32>, Vec<f32>)> {
    let (mut l, mut r) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
    s.service()?;
    assert!(forbid_allocation(|| s.audio.process_with(&[input.0.as_ptr(), input.1.as_ptr()], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, &[], &[], &[])), "render");
    Ok((l, r))
}
fn steady(left: f32, right: f32) -> (Vec<f32>, Vec<f32>) {
    (vec![left; FRAMES], vec![right; FRAMES])
}

// The Split and Join nodes (plugins/splitters): left/right with a delay on one side against the same graph wired by hand, saved and
// opened; its refusals; mid/side with the side muted; bands.
#[test]
fn left_right_mid_side_and_band_splits_are_heard_as_wired_by_hand() -> Res {
    let Some([delay, splitters]) = fixtures(["OSCAIRN_TEST_EFFECT", "OSCAIRN_TEST_SPLITTERS"]) else { return Ok(()) };
    let home = Home::new("parts-sound-splits")?;
    place("", 0);
    let mut s = stereo_in()?;
    let (fx, splitter, joiner) = (s.add("fx", &delay, "")?, s.add("split", &splitters, SPLIT)?, s.add("join", &splitters, JOIN)?);
    let guitar = s.add_part("Guitar", PartInput { kind: InputKind::Audio, ..PartInput::default() }, None)?;
    assert!(s.add_split(guitar, 0, ChainPlace::default(), SplitKind::LeftRight, splitter, 0).is_err(), "a left/right split needs its Join node");
    let split = s.add_split(guitar, 0, ChainPlace::default(), SplitKind::LeftRight, splitter, joiner)?;
    s.insert_into_part(guitar, 0, fx, ChainPlace { split, lane: 0 })?; // the delay on the left side only
    s.set_lane(guitar, split, 1, &lane(0.5))?;
    s.commit()?;

    let by_hand = || -> Res<Rig> {
        let mut g = stereo_in()?;
        let (gd, gs, gj) = (g.add("fx", &delay, "")?, g.add("split", &splitters, SPLIT)?, g.add("join", &splitters, JOIN)?);
        let main = |g: &Rig, node: u32, input: bool| -> Res<u32> {
            Ok(*g.graph().node(node).ok_or("no node")?.host.main_ports(input)?.first().ok_or("no main port")?)
        };
        let (din, dout) = (main(&g, gd, true)?, main(&g, gd, false)?);
        let route = |g: &mut Rig, from: (u32, u32), to: (u32, u32), gain: f64| g.connect_route(&Connection { from: (from.0, from.1, 0), to: (to.0, to.1, 0), channels: 2, gain, live: [0; 4] });
        route(&mut g, (GRAPH_INPUT, 0), (gs, 0), 1.0)?;
        route(&mut g, (gs, 0), (gd, din), 1.0)?;
        route(&mut g, (gd, dout), (gj, 0), 1.0)?;
        route(&mut g, (gs, 1), (gj, 1), 0.5)?;
        route(&mut g, (gj, 0), (GRAPH_OUTPUT, 0), 1.0)?;
        g.set_parameter(gs, 1, 0.0)?;
        g.set_parameter(gj, 1, 0.0)?;
        g.commit()?;
        Ok(g)
    };
    let compare = |x: &mut Rig| -> Res<bool> {
        let mut g = by_hand()?;
        let (mut same, mut energy) = (true, 0.0f64);
        for at in 0..200u32 {
            let input = if at > 100 { steady(0.0, 0.0) } else { // the delay's tail after it
                let t = |i: usize, hz: f64| (f64::from(at) * FRAMES as f64 + i as f64) / 48000.0 * hz * std::f64::consts::TAU;
                ((0..FRAMES).map(|i| (0.5 * t(i, 440.0).sin()) as f32).collect(), (0..FRAMES).map(|i| (0.3 * t(i, 660.0).sin()) as f32).collect())
            };
            let (a, b) = (feed(x, &input)?, feed(&mut g, &input)?);
            same = same && a == b;
            energy += a.0.iter().map(|v| f64::from(v.abs())).sum::<f64>();
        }
        Ok(same && energy > 0.0)
    };
    assert!(compare(&mut s)?, "a left/right split with a delay on one side renders exactly as wired by hand");
    let saved = home.path("sound-splits");
    s.save_performance(&saved)?;
    let mut t = stereo_in()?;
    t.load_performance(&saved, false)?;
    let p = &t.parts()[0].splits;
    assert!(p.len() == 1 && p[0].kind == SplitKind::LeftRight && p[0].splitter != 0 && p[0].joiner != 0, "the split and its nodes round-trip");
    assert!(compare(&mut t)?, "the opened Performance also renders as wired by hand");

    assert!(s.add_lane(guitar, split).is_err(), "left/right keeps two lanes");
    assert!(s.remove(splitter, false).is_err(), "a split's node goes with the split, not alone");
    let nodes = s.graph().nodes().count();
    s.remove_split(guitar, split)?;
    s.commit()?;
    assert!(s.graph().nodes().count() == nodes - 2 && s.parts()[0].chain == [fx], "removing the split removes its nodes; the left lane's delay stays");
    s.remove_from_part(guitar, fx)?;
    s.commit()?;

    // Mid/side with the side lane muted: mono.
    let (ms, ms_join) = (s.add("ms", &splitters, SPLIT)?, s.add("ms join", &splitters, JOIN)?);
    let side = s.add_split(guitar, 0, ChainPlace::default(), SplitKind::MidSide, ms, ms_join)?;
    s.set_lane(guitar, side, 1, &muted())?;
    s.commit()?;
    let input = steady(0.5, 0.25);
    feed(&mut s, &input)?;
    let (l, r) = feed(&mut s, &input)?;
    assert!((l[10] - 0.375).abs() < 1e-6 && l[10] == r[10], "mid/side with the side muted is mono: {} {}", l[10], r[10]);
    s.remove_split(guitar, side)?;
    s.commit()?;

    // Bands: the band count follows the lanes; a steady input lives in the lowest band.
    let bands = s.add("bands", &splitters, SPLIT)?;
    let band_split = s.add_split(guitar, 0, ChainPlace::default(), SplitKind::Bands, bands, 0)?;
    s.add_lane(guitar, band_split)?;
    s.commit()?;
    feed(&mut s, &input)?;
    assert!(s.parameter(bands, 1)? == 2.0 && s.parameter(bands, 2)? == 3.0, "bands mode, three bands");
    s.set_lane(guitar, band_split, 0, &muted())?;
    s.commit()?;
    let mut out = feed(&mut s, &input)?;
    for _ in 0..200 {
        out = feed(&mut s, &input)?;
    }
    assert!(out.0[10].abs() < 1e-3, "muting the lowest band removes a steady input: {}", out.0[10]);
    s.set_lane(guitar, band_split, 0, &Lane::default())?;
    s.set_lane(guitar, band_split, 1, &muted())?;
    s.set_lane(guitar, band_split, 2, &muted())?;
    s.commit()?;
    for _ in 0..200 {
        out = feed(&mut s, &input)?;
    }
    assert!((out.0[10] - 0.5).abs() < 1e-3 && (out.1[10] - 0.25).abs() < 1e-3, "the lowest band alone keeps it: {} {}", out.0[10], out.1[10]);
    s.remove_lane(guitar, band_split, 2)?;
    s.commit()?;
    feed(&mut s, &input)?;
    assert!(s.parameter(bands, 2)? == 2.0, "two bands again");
    assert!(s.remove_lane(guitar, band_split, 1).is_err(), "bands keep at least two lanes");
    Ok(())
}

// A Sound kept in a part is one step to undo and marks the Sound used; a silent Performance auditioned over plays its own sound again.
#[test]
fn a_kept_sound_undoes_and_a_silent_performance_auditioned_over_plays_again() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("parts-audition-steps")?;
    let [fixture] = bundle(&home, [fixture])?; // a library query scans the folder: only the fixture is in it
    place("", 0);
    let (half, b);
    {
        let mut p = session(FRAMES)?;
        let synth = p.add("synth", &fixture, SYNTH)?;
        p.set_parameter(synth, GAIN, 0.5)?;
        let part = p.add_part("Part", PartInput::default(), None)?;
        p.insert_into_part(part, 0, synth, ChainPlace::default())?;
        p.commit()?;
        half = p.save_part_as_sound(part, "Half", false)?.id;
        b = p.save_performance_to_library("B", true)?;
    }
    let mut s = session(FRAMES)?;
    let synth = s.add("synth", &fixture, SYNTH)?;
    s.set_parameter(synth, GAIN, 0.25)?;
    let part = s.add_part("A", PartInput::default(), None)?;
    s.insert_into_part(part, 0, synth, ChainPlace::default())?;
    s.commit()?;
    s.set_performance_info(&PerformanceInfo { name: "A".into(), ..PerformanceInfo::default() })?;
    let ring = |s: &mut Rig| -> Res {
        for _ in 0..(48000.0 * 3.2 / FRAMES as f64) as usize {
            if s.leaving().is_empty() {
                break;
            }
            run(s)?;
        }
        Ok(())
    };
    let used = |s: &mut Rig| -> Res<bool> {
        let query = oscairn_control::files::library::LibraryQuery { recent: true, ..Default::default() };
        Ok(s.library_query(&query)?.items.iter().any(|i| i.item.id == half))
    };
    // Played first, as on a device: a parameter change reaches a plugin with its next block.
    s.note(true, 61, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x, 0.25), "A plays before any audition: {x}");
    s.note(false, 61, 0.0, 0)?;
    run(&mut s)?;
    run(&mut s)?;
    // A Sound auditioned and put back is not marked used; kept, it is the part's, one step to undo.
    s.audition_start(&half, part, &[]).map_err(|e| format!("{e:?}"))?;
    s.audition_stop(false)?;
    run(&mut s)?;
    ring(&mut s)?;
    assert!(!used(&mut s)?, "a Sound auditioned and put back is not marked used");
    s.audition_start(&half, part, &[]).map_err(|e| format!("{e:?}"))?;
    s.audition_stop(true)?;
    assert!(s.parts()[0].chain != [synth] && s.audition().id.is_empty(), "kept, the Sound is the part's");
    assert!(used(&mut s)?, "kept, it is");
    assert!(s.undo()? && s.parts()[0].chain == [synth], "and undone, the part's own plugin is back");
    s.commit()?;
    s.note(true, 60, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x, 0.25), "and the part plays its own sound again: {x}");
    s.note(false, 60, 0.0, 0)?;
    run(&mut s)?;
    ring(&mut s)?;

    // A silent A auditioned over: an audition takes over nothing it sets aside, and stopping puts back A's own sound.
    s.save_performance(&home.path("audition-a"))?;
    s.load_performance(&home.path("audition-a"), false)?;
    ring(&mut s)?;
    for _ in 0..(48000.0 * 3.2 / FRAMES as f64) as usize {
        run(&mut s)?;
    }
    s.audition_start(&b, 0, &[]).map_err(|e| format!("{e:?}"))?;
    s.audition_stop(false)?;
    run(&mut s)?;
    run(&mut s)?;
    s.note(true, 62, 1.0, 0)?;
    run(&mut s)?;
    let x = run(&mut s)?;
    assert!(near(x, 0.25), "a silent A auditioned over plays its own sound again: {x}");
    s.note(false, 62, 0.0, 0)?;
    run(&mut s)?;
    Ok(())
}

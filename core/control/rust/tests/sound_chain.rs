// SPDX-License-Identifier: AGPL-3.0-or-later
//! A part's chain replaced by a Sound's while it plays (RFC 0007, issue 48): the new chain is prepared beside the old one,
//! which keeps its held notes and its tails, takes nothing new, is no part of the Performance any more and goes by itself
//! once it has rung out; undo brings it back, ringing or gone; without room for both, the old one fades out, with a notice.
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::session::{Budget, ChainPlace, InputKind, PartInput};

const SYNTH: &str = "org.kick.test.synth";
const GAIN: u32 = 7;
/// Uneven blocks.
const SIZES: [usize; 7] = [64, 17, 128, 1, 50, 99, 3];

/// A service tick and a block of `frames`, whose rendering allocates and frees nothing; the left channel.
fn step(s: &mut Rig, frames: usize) -> Res<Vec<f32>> {
    s.service()?;
    let (mut l, mut r) = (vec![0f32; frames], vec![0f32; frames]);
    let out = [l.as_mut_ptr(), r.as_mut_ptr()];
    forbid_allocation(|| s.audio.process(&out, frames as u32));
    Ok(l)
}
/// `count` uneven blocks, `at` acting before each.
fn render(s: &mut Rig, count: usize, mut at: impl FnMut(&mut Rig, usize) -> Res) -> Res<Vec<f32>> {
    let mut out = Vec::new();
    for (i, &frames) in (0..count).zip(SIZES.iter().cycle()) {
        at(s, i)?;
        out.extend(step(s, frames)?);
    }
    Ok(out)
}
fn on(s: &mut Rig, key: i32) -> Res {
    s.note(true, key, 1.0, 0).map(|_| ())
}
fn off(s: &mut Rig, key: i32) -> Res {
    s.note(false, key, 0.0, 0).map(|_| ())
}
/// Until what rang out has gone, for at most `seconds` of audio.
fn gone(s: &mut Rig, seconds: usize) -> Res<bool> {
    for _ in 0..48000 * seconds / FRAMES {
        if s.leaving().is_empty() {
            return Ok(true);
        }
        step(s, FRAMES)?;
    }
    Ok(false)
}
fn names(s: &Rig) -> Vec<String> {
    s.graph().nodes().filter_map(|(id, _)| s.node_name(id)).map(str::to_owned).collect()
}
/// A part of `plugins`, in a chain.
fn chain(s: &mut Rig, name: &str, plugins: &[(&str, &str, &str)]) -> Res<u32> {
    let part = s.add_part(name, PartInput::default(), None)?;
    for (i, (node, path, id)) in (0..).zip(plugins) {
        let node = s.add(node, path, id)?;
        s.insert_into_part(part, i, node, ChainPlace::default())?;
    }
    s.commit()?;
    Ok(part)
}
/// The old Sound: a synth into an echo, its fader down a little, so that what is frozen of it is no plain 1.
fn old(fixture: &str, delay: &str) -> Res<(Rig, u32)> {
    let mut s = session(FRAMES)?;
    let part = chain(&mut s, "Keys", &[("Old Synth", fixture, SYNTH), ("Old Echo", delay, "")])?;
    let (synth, echo) = (node(&s, "Old Synth")?, node(&s, "Old Echo")?);
    s.set_parameter(synth, GAIN, 0.25)?;
    let first = s.graph().node(echo).and_then(|n| n.host.parameters(|ps| ps.first().map(|p| p.id))).ok_or("no parameter")?;
    s.map_parameter(synth, 0, echo, first)?; // the synth sends nothing on it: it is only there to go and come back
    s.set_part_level(part, 0.7, false)?;
    s.commit()?;
    Ok((s, part))
}
/// The new Sound, saved to the library: another synth, louder, without the echo.
fn bright(fixture: &str) -> Res<String> {
    let mut s = session(FRAMES)?;
    let part = chain(&mut s, "Lead", &[("New Synth", fixture, SYNTH)])?;
    let synth = node(&s, "New Synth")?;
    s.set_parameter(synth, GAIN, 0.6)?;
    step(&mut s, FRAMES)?; // the value reaches the plugin
    Ok(s.save_part_as_sound(part, "Bright", false)?.id)
}

#[test]
fn a_held_note_and_its_tail_play_on_beside_the_new_sound() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("chain-held")?;
    let [fixture, delay] = bundle(&home, [fixture, delay])?;
    place("", 0);
    let sound = bright(&fixture)?;
    let (hold, swap, play, release, stop, count) = (2, 10, 20, 40, 60, 3000);

    let (mut a, _) = old(&fixture, &delay)?;
    let alone = render(&mut a, count, |s, i| if i == hold { on(s, 60) } else if i == release { off(s, 60) } else { Ok(()) })?;
    let (mut n, part) = old(&fixture, &delay)?;
    n.load_sound(part, &sound)?;
    let fresh = render(&mut n, count, |s, i| if i == play { on(s, 64) } else if i == stop { off(s, 64) } else { Ok(()) })?;

    let (mut s, part) = old(&fixture, &delay)?;
    let undo = std::cell::RefCell::new(String::new());
    let both = render(&mut s, count, |s, i| {
        if i == hold {
            on(s, 60)?;
        } else if i == swap {
            s.load_sound(part, &sound)?;
            assert_eq!((names(s), s.leaving().len()), (vec!["New Synth".to_owned()], 2), "the old chain is hidden at once, and rings out");
            undo.replace(s.history().0);
        } else if i == play {
            on(s, 64)?;
        } else if i == release {
            off(s, 60)?;
        } else if i == stop {
            off(s, 64)?;
        }
        Ok(())
    })?;
    let second = alone.get(48000..).ok_or("over a second")?;
    assert!(peak(second) > 1e-4 && peak(&fresh) > 1e-2, "the echo sounds a second later, and the new Sound");
    let worst = both.iter().zip(alone.iter().zip(&fresh)).map(|(b, (x, y))| (b - (x + y)).abs()).fold(0.0, f32::max);
    assert!(worst < 1e-5, "the old chain's note and tail and the new Sound, sample for sample: off by {worst}");
    assert!(gone(&mut s, 31)?, "the old chain goes by itself");
    assert_eq!(s.graph().nodes().count(), 1, "out of the graph");
    s.service()?;
    assert_eq!(s.history().0, undo.take(), "its going is no edit");
    Ok(())
}

/// Undone while the old chain rings, the note held through both is still its own; undone once it has gone, the instance held
/// by the history comes back. What is saved meanwhile is the new chain alone.
#[test]
fn undo_brings_the_old_chain_back() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("chain-undo")?;
    let [fixture, delay] = bundle(&home, [fixture, delay])?;
    place("", 0);
    let sound = bright(&fixture)?;
    let (mut s, part) = old(&fixture, &delay)?;
    let (mut a, _) = old(&fixture, &delay)?;
    for x in [&mut s, &mut a] {
        on(x, 60)?;
        step(x, FRAMES)?;
    }
    s.load_sound(part, &sound)?;
    assert_eq!(step(&mut s, FRAMES)?, step(&mut a, FRAMES)?, "the note plays on");
    s.save_performance(&home.path("mid"))?;
    let mut saved = session(FRAMES)?;
    saved.load_performance(&home.path("mid"), false)?;
    assert_eq!(names(&saved), ["New Synth"], "saved while it rings, the Performance is the new chain");
    s.undo()?;
    assert!(s.leaving().is_empty() && names(&s) == ["Old Synth", "Old Echo"], "back in its part: {:?}", names(&s));
    assert!(peak(&step(&mut s, FRAMES)?) > 1e-2, "its note still held");
    off(&mut s, 60)?;
    blocks(&mut s, FRAMES, 48000 * 20 / FRAMES)?;
    assert!(peak(&step(&mut s, FRAMES)?) < 1e-3, "and released by its key: no note is stuck");

    s.redo()?;
    assert_eq!(names(&s), ["New Synth"]);
    s.undo()?;
    s.load_sound(part, &sound)?;
    assert!(gone(&mut s, 31)?);
    s.undo()?;
    on(&mut s, 60)?;
    step(&mut s, FRAMES)?;
    assert!(names(&s) == ["Old Synth", "Old Echo"] && peak(&step(&mut s, FRAMES)?) > 1e-2, "back once gone, and it plays");
    assert_eq!(s.graph().mappings().len(), 1, "its mapping too");
    Ok(())
}

/// A part on an instance shared with others (RFC 0021): its sound rings out on it, and undo finds that sound again.
#[test]
fn a_shared_parts_sound_comes_back() -> Res {
    let Some([synth, fixture]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("chain-shared")?;
    let [synth, fixture] = bundle(&home, [synth, fixture])?;
    place("", 0);
    let sound = bright(&fixture)?;
    let mut s = session(FRAMES)?;
    let first = chain(&mut s, "One", &[("One", &synth, "")])?;
    let source = node(&s, "One")?;
    let second = share(&mut s, "Two", source)?;
    let part = s.add_part("Two", PartInput::default(), None)?;
    s.insert_into_part(part, 0, second, ChainPlace::default())?;
    s.set_part_level(first, 0.0, true)?;
    s.commit()?;
    let plays = |s: &mut Rig| -> Res<f32> {
        on(s, 60)?;
        let sound = render(s, 20, |_, _| Ok(()))?;
        off(s, 60)?;
        blocks(s, FRAMES, 1500)?;
        Ok(peak(&sound))
    };
    let before = plays(&mut s)?;
    assert!(before > 1e-3, "the shared part sounds: {before}");
    s.load_sound(part, &sound)?;
    assert!(gone(&mut s, 31)?);
    s.undo()?;
    let after = plays(&mut s)?;
    assert!((after - before).abs() < before * 0.05, "and sounds as before once put back: {before}, then {after}");
    Ok(())
}

/// A bus's old effects are fed no more: their tail ends, though the parts playing into the bus go on.
#[test]
fn a_buss_old_chain_is_no_longer_fed() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("chain-bus")?;
    let [fixture, delay] = bundle(&home, [fixture, delay])?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let keys = chain(&mut s, "Keys", &[("Synth", &fixture, SYNTH)])?;
    let bus = s.add_part("Room", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
    let echo = s.add("Echo", &delay, "")?;
    s.insert_into_part(bus, 0, echo, ChainPlace::default())?;
    s.set_part_output(keys, bus, None)?;
    s.commit()?;
    let sound = s.save_part_as_sound(bus, "Room", false)?.id;
    on(&mut s, 60)?;
    blocks(&mut s, FRAMES, 10)?;
    s.load_sound(bus, &sound)?;
    let into = |s: &Rig, node: u32| s.graph().audio_routes().iter().filter(|r| r.to.0 == node).count();
    let chained = |s: &Rig| s.parts().iter().find(|p| p.id == bus).and_then(|p| p.chain.first().copied()).ok_or("the bus has no echo");
    let new = chained(&s)?;
    assert!(new != echo && into(&s, new) > 0 && into(&s, echo) == 0, "the bus plays into the new echo alone");
    assert!(peak(&step(&mut s, FRAMES)?) > 1e-3, "and sounds");
    assert!(gone(&mut s, 29)?, "the old echo ends with the note still held: its tail is over, no limit cuts it");

    // An audition's chain the same, put back.
    s.audition_start(&sound, bus, &[]).map_err(|e| format!("{e:?}"))?;
    blocks(&mut s, FRAMES, 10)?;
    let tried = chained(&s)?;
    s.audition_stop(false)?;
    assert!(chained(&s)? == new && into(&s, new) > 0 && into(&s, tried) == 0, "what was tried is fed no more");
    assert!(gone(&mut s, 29)?, "and goes");
    Ok(())
}

/// With no room for the two chains together, the new one plays and the old one fades out, and the player is told.
#[test]
fn without_room_for_both_the_old_chain_fades() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("chain-budget")?;
    let [fixture] = bundle(&home, [fixture])?;
    place("", 0);
    std::env::set_var("OSCAIRN_AUDIO_CORES", "1");
    let sound = bright(&fixture)?;
    // The synth's cost as measured over many blocks: 0.3 of a block, sounding or not.
    let file = home.0.join("home/measurements.json");
    {
        let mut s = session(FRAMES)?;
        s.set_budget(Budget { cpu: 64.0, ..Budget::default() })?;
        s.add("", &fixture, SYNTH)?;
        s.commit()?;
        blocks(&mut s, FRAMES, 1000)?;
    } // saves what it measured
    let doc = std::fs::read(&file).ok().and_then(|text| json::parse(&text)).ok_or("no measurements saved")?;
    let Some(Value::Object(all)) = doc.member("plugins") else { return Err("no plugin measured".into()) };
    let all: Vec<String> = all.iter().map(|(key, _)| format!(r#"{}:{{"cpu":0.3,"rest":0.3,"voice":0,"voices":0,"memory":1048576,"samples":1000000,"sounds":1,"declared":1048576,"contexts":8,"perContext":1048576}}"#, json::quote(key))).collect();
    std::fs::write(&file, format!(r#"{{"version":6,"plugins":{{{}}}}}"#, all.join(","))).map_err(|e| e.to_string())?;

    for (cpu, rings) in [(1.0, 2), (0.7, 1)] {
        let mut s = session(FRAMES)?;
        s.set_budget(Budget { cpu, ..Budget::default() })?;
        let part = chain(&mut s, "Keys", &[("Old Synth", &fixture, SYNTH)])?;
        on(&mut s, 60)?;
        blocks(&mut s, FRAMES, 10)?;
        s.load_sound(part, &sound)?; // two at 0.3: room for both in either
        assert_eq!(s.leaving().len(), 1, "one chain rings out beside the new one at {cpu}");
        assert!(s.session_status().notices.is_empty(), "no notice: {:?}", s.session_status().notices);
        blocks(&mut s, FRAMES, 10)?;
        s.load_sound(part, &sound)?;
        let notices = s.session_status().notices;
        assert_eq!((s.leaving().len(), notices.iter().any(|n| n.contains("could not ring out"))), (rings, rings == 1), "at {cpu}: {notices:?}");
        assert_eq!(names(&s).len(), 1, "the new Sound plays in either");
    }
    Ok(())
}

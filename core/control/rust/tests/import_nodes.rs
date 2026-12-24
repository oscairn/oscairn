// SPDX-License-Identifier: AGPL-3.0-or-later
//! What an import (importPerformance) takes of a Performance's plugins: one saved where it is not found is the bundled one
//! of its ID, a sound asset must be there before any plugin loads unless it may be missing, and one saved off stays off.
//! What it takes of a whole Performance (import.cpp): all of it sounds as the Performance opened on its own, sample for
//! sample and without the audio thread allocating; a note held through an import plays on; into a Performance whose names
//! it shares, the open Performance's scenes keep the arriving parts and its controls follow its parts.
//! Its own test binary: the environment is the process's.
mod common;
use common::*;
use oscairn_control::session::{Budget, ChainPlace, InputKind, Lane, MacroTarget, NoteZone, PartInput, SplitKind, TargetKind};
use std::path::Path;
use std::sync::atomic::Ordering::SeqCst;

const SYNTH: &str = "org.kick.test.synth";

/// One synth's Performance, its document as `change` leaves it.
fn saved(home: &Home, enabled: bool, change: impl Fn(&str) -> String) -> Res<Option<String>> {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(None) };
    let [fixture] = bundle(home, [fixture])?;
    place("", 0);
    let folder = home.path("saved");
    let _ = std::fs::remove_dir_all(&folder); // the last one's
    let mut s = session(FRAMES)?;
    let node = s.add("synth", &fixture, SYNTH)?;
    let part = s.add_part("Lead", PartInput::default(), None)?;
    s.insert_into_part(part, 0, node, ChainPlace::default())?;
    s.commit()?;
    s.set_parameter(node, 7, 0.8)?;
    s.set_node_enabled(node, enabled)?;
    s.commit()?;
    blocks(&mut s, FRAMES, 2)?;
    s.save_performance(&folder)?;
    let document = Path::new(&folder).join("performance.json");
    let text = std::fs::read_to_string(&document).map_err(|e| e.to_string())?;
    std::fs::write(&document, change(&text)).map_err(|e| e.to_string())?;
    Ok(Some(folder))
}

#[test]
fn a_plugin_saved_elsewhere_is_the_bundled_one_of_its_id() -> Res {
    let home = Home::new("import-bundled")?;
    let elsewhere = |text: &str| {
        let (before, hint) = text.split_once(r#""pathHint":""#).unwrap_or_default();
        format!(r#"{before}"pathHint":"/gone/elsewhere.clap"{}"#, hint.split_once('"').unwrap_or_default().1)
    };
    let Some(folder) = saved(&home, true, elsewhere)? else { return Ok(()) };
    let mut s = session(FRAMES)?;
    s.import_performance(&folder, &[], &[])?;
    assert!(failures(&s).is_empty(), "it plays: {}", failures(&s));
    assert!((s.parameter(node(&s, "synth")?, 7)? - 0.8).abs() < 1e-6, "with its saved state");
    Ok(())
}

#[test]
fn a_sound_asset_is_there_or_may_be_missing() -> Res {
    let home = Home::new("import-assets")?;
    let with = |optional: &str| {
        let assets = format!(r#""assets":[{{"library":"org.example.gone","path":"Samples/a.wav","sha256":"{}"{optional}}}],"pathGone":"#, "0".repeat(64));
        move |text: &str| text.replacen(r#""assets":"#, &assets, 1).replace(r#""pathGone":[],"#, "").replace(r#","pathGone":[]"#, "")
    };
    let Some(folder) = saved(&home, true, with(""))? else { return Ok(()) };
    let mut s = session(FRAMES)?;
    let why = s.import_performance(&folder, &[], &[]).err().ok_or("a missing sound asset is refused")?;
    assert!(why.contains("missing sound asset: "), "{why}");
    assert!(s.node_id("synth").is_none() && s.parts().is_empty(), "nothing of it stays");

    let Some(folder) = saved(&home, true, with(r#","optional":true"#))? else { return Ok(()) };
    let mut s = session(FRAMES)?;
    s.import_performance(&folder, &[], &[])?;
    let notices = s.session_status().notices;
    assert!(notices.iter().any(|n| n.starts_with("synth: optional Samples/a.wav unavailable")), "said: {notices:?}");
    node(&s, "synth").map(|_| ())
}

/// The lock entries of a Performance whose import is refused do not reach the one that is open, whose saved copy would carry
/// them to other devices; those of one that comes in do.
#[test]
fn a_refused_import_leaves_no_lock_entry() -> Res {
    let home = Home::new("import-lock")?;
    let entry = format!(r#""lock":{{"plugins":[{{"format":"clap","id":"{SYNTH}","version":"1","platform":"elsewhere","sha256":"{}"}},"#, "0".repeat(64));
    let gone = format!(r#""assets":[{{"library":"org.example.gone","path":"Samples/a.wav","sha256":"{}"}}],"pathGone":"#, "0".repeat(64));
    let locked = |text: &str| text.replace(r#""lock":{"plugins":["#, &entry);
    let refused = |text: &str| locked(text).replacen(r#""assets":"#, &gone, 1).replace(r#""pathGone":[],"#, "").replace(r#","pathGone":[]"#, "");
    let Some(mine) = saved(&home, true, str::to_owned)? else { return Ok(()) };
    let mut s = session(FRAMES)?;
    s.load_performance(&mine, false)?;
    let elsewhere = |s: &mut Rig, name: &str| -> Res<bool> {
        let again = home.path(name);
        s.save_performance(&again)?;
        Ok(std::fs::read_to_string(Path::new(&again).join("performance.json")).map_err(|e| e.to_string())?.contains("elsewhere"))
    };
    let folder = saved(&home, true, refused)?.ok_or("no fixture")?;
    s.import_performance(&folder, &[], &[]).err().ok_or("a missing sound asset is refused")?;
    assert!(!elsewhere(&mut s, "without")?, "a refused import's entry was saved");
    let folder = saved(&home, true, locked)?.ok_or("no fixture")?;
    s.import_performance(&folder, &[], &[])?;
    assert!(elsewhere(&mut s, "with")?, "an import's entry is kept");
    Ok(())
}

/// One saved off has never sounded here: there is no tail of it to wait for, so it costs no CPU.
#[test]
fn a_plugin_saved_off_costs_nothing() -> Res {
    let home = Home::new("import-off")?;
    for enabled in [false, true] {
        let Some(folder) = saved(&home, enabled, str::to_owned)? else { return Ok(()) };
        let mut s = session(FRAMES)?;
        s.set_budget(Budget { cpu: 64.0, ..Budget::default() })?;
        s.import_performance(&folder, &[], &[])?;
        assert_eq!(s.enabled(node(&s, "synth")?), enabled);
        let cpu = s.estimate("")?.cpu;
        assert_eq!(cpu > 0.0, enabled, "{cpu} of a block");
    }
    Ok(())
}

const GAIN: u32 = 7;
const BLOCK: usize = 64;

/// A block of audio as a device plays one: a service tick, then the audio thread's process, counted for what it allocates.
fn counted(s: &mut Rig) -> Res<(Vec<f32>, Vec<f32>)> {
    s.service()?;
    let (mut l, mut r) = (vec![0f32; BLOCK], vec![0f32; BLOCK]);
    COUNTING.with(|c| c.set(true));
    let before = ALLOCATIONS.load(SeqCst);
    let ok = s.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], BLOCK as u32);
    let allocated = ALLOCATIONS.load(SeqCst) - before;
    COUNTING.with(|c| c.set(false));
    assert!(ok && allocated == 0, "the audio thread renders and allocates nothing ({allocated} allocations)");
    Ok((l, r))
}

fn target(node: u32) -> MacroTarget {
    MacroTarget { node, param: GAIN, ..MacroTarget::default() }
}

/// The Performance to import, saved at `folder`: Keys (a split, an echo after it, a user wire, two controls of its own)
/// sending to a Hall bus, a Lead, a Super on Keys and its Tone, an Other on Lead, and two scenes. The IDs of Keys, Hall.
fn gig(folder: &str, fixture: &str, delay: &str) -> Res<(u32, u32)> {
    let mut a = session(BLOCK)?;
    let (low, high, fx) = (a.add("Low", fixture, SYNTH)?, a.add("High", fixture, SYNTH)?, a.add("Echo", delay, "")?);
    let (room, solo) = (a.add("Room", delay, "")?, a.add("Solo", fixture, SYNTH)?);
    a.set_parameter(low, GAIN, 0.25)?;
    a.set_parameter(high, GAIN, 0.5)?;
    a.set_parameter(solo, GAIN, 0.3)?;
    let keys = a.add_part("Keys", PartInput::default(), None)?;
    let split = a.add_split(keys, 0, ChainPlace::default(), SplitKind::Copy, 0, 0)?;
    a.insert_into_part(keys, 0, low, ChainPlace { split, lane: 0 })?;
    a.insert_into_part(keys, 0, high, ChainPlace { split, lane: 1 })?;
    a.insert_into_part(keys, 1, fx, ChainPlace::default())?;
    a.set_lane(keys, split, 0, &Lane { zones: vec![NoteZone { high_key: 59, ..NoteZone::default() }], level: 0.5, ..Lane::default() })?;
    a.set_lane(keys, split, 1, &Lane { zones: vec![NoteZone { low_key: 60, ..NoteZone::default() }], level: 0.8, ..Lane::default() })?;
    a.connect_audio(low, fx)?;
    let hall = a.add_part("Hall", PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?;
    a.insert_into_part(hall, 0, room, ChainPlace::default())?;
    a.set_send(keys, hall, Some(0.4))?;
    let lead = a.add_part("Lead", PartInput::default(), None)?;
    a.insert_into_part(lead, 0, solo, ChainPlace::default())?;
    a.set_part_level(lead, 0.6, false)?;
    a.commit()?;
    let tone = a.add_macro("Tone", keys)?;
    a.set_macro_targets(tone, &[target(low)])?;
    let over = a.add_macro("Super", 0)?;
    a.set_macro_targets(over, &[MacroTarget { kind: TargetKind::PartLevel, part: keys, ..MacroTarget::default() }, MacroTarget { kind: TargetKind::Macro, macro_id: tone, ..MacroTarget::default() }])?;
    let other = a.add_macro("Other", 0)?;
    a.set_macro_targets(other, &[target(solo)])?;
    a.add_scene("Verse")?;
    a.add_scene("Scene 3")?;
    a.save_performance(folder)?;
    Ok((keys, hall))
}

/// Both Sessions given the same notes: every sample matches, there is sound and nothing allocates.
fn same(x: &mut Rig, y: &mut Rig) -> Res<bool> {
    let (mut equal, mut energy) = (true, 0.0);
    for at in 0..300 {
        for s in [&mut *x, &mut *y] {
            let notes: &[(bool, i32)] = match at {
                1 => &[(true, 72)],
                10 => &[(true, 40), (true, 100)],
                30 => &[(false, 40), (false, 72), (false, 100)],
                _ => &[],
            };
            for &(on, key) in notes {
                s.note(on, key, f64::from(u8::from(on)), 0)?;
            }
        }
        let (a, b) = (counted(x)?, counted(y)?);
        equal &= a == b;
        energy += a.0.iter().map(|v| v.abs()).sum::<f32>();
    }
    Ok(equal && energy > 0.0)
}

#[test]
fn a_whole_import_sounds_as_the_performance_opened_and_a_held_note_plays_on() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("import-render")?;
    place("", 0);
    let folder = home.path("Gig.oscairn");
    gig(&folder, &fixture, &delay)?;

    // All of it into an empty Performance sounds as the Performance itself.
    let mut opened = session(BLOCK)?;
    opened.load_performance(&folder, false)?;
    let mut into = session(BLOCK)?;
    let r = into.import_performance(&folder, &[], &[])?;
    assert!(r.parts.len() == 3 && r.notes.is_empty(), "three parts arrive, nothing renamed: {:?}", r.notes);
    assert!(same(&mut opened, &mut into)?, "imported whole, it renders as the Performance opened");

    // A note held while importing plays on as if nothing happened (the imported parts had no note-on, so its release does
    // nothing there).
    let held = |importing: bool| -> Res<Vec<f32>> {
        let mut h = session(BLOCK)?;
        let (synth, echo) = (h.add("Held", &fixture, SYNTH)?, h.add("Echo", &delay, "")?);
        let p = h.add_part("Held", PartInput::default(), None)?;
        h.insert_into_part(p, 0, synth, ChainPlace::default())?;
        h.insert_into_part(p, 1, echo, ChainPlace::default())?;
        h.commit()?;
        let mut out = Vec::new();
        for at in 0..300 {
            match at {
                2 => drop(h.note(true, 60, 1.0, 0)?),
                10 if importing => drop(h.import_performance(&folder, &[], &[])?),
                40 => drop(h.note(false, 60, 0.0, 0)?),
                _ => {}
            }
            out.extend(counted(&mut h)?.0);
        }
        Ok(out)
    };
    let (plain, through) = (held(false)?, held(true)?);
    assert!(plain.iter().map(|v| v.abs()).sum::<f32>() > 0.0 && plain == through, "a note held through an import plays on unchanged");
    Ok(())
}

#[test]
#[allow(clippy::indexing_slicing)]
fn into_a_performance_that_shares_its_names_the_scenes_keep_the_arriving_parts_and_controls_follow_them() -> Res {
    let Some([fixture, delay]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("import-names")?;
    place("", 0);
    let folder = home.path("Gig.oscairn");
    gig(&folder, &fixture, &delay)?;
    let mut b = session(BLOCK)?;
    let bass = b.add("Low", &fixture, SYNTH)?;
    let bass_part = b.add_part("Bass", PartInput::default(), None)?;
    b.insert_into_part(bass_part, 0, bass, ChainPlace::default())?;
    b.commit()?;
    b.add_macro("Super", 0)?;
    let verse = b.add_scene("Verse")?;
    b.add_scene("Scene 3")?;
    let before = b.parts().len();
    let r = b.import_performance(&folder, &[], &[])?;
    for note in ["the scene Verse is Verse 2 here", "the scene Scene 3 is Scene 4 here", "the control Super is Super 2 here"] {
        assert!(r.notes.iter().any(|n| n == note), "clashing names take the next number: {:?}", r.notes);
    }
    let scenes = b.scenes();
    assert!(scenes.len() == 4 && scenes.iter().any(|s| s.name == "Verse 2") && scenes.iter().any(|s| s.name == "Scene 4"), "its scenes added beside these");
    assert!(b.node_id("Low 2").is_some(), "a plugin whose name is taken takes the next number");
    let named = |name: &str| b.parts().iter().find(|p| p.name == name).cloned();
    let (keys, hall, lead) = (named("Keys").ok_or("no Keys")?, named("Hall").ok_or("no Hall")?, named("Lead").ok_or("no Lead")?);
    assert!(b.parts().len() == before + 3 && keys.sends.len() == 1 && keys.sends[0].bus == hall.id && keys.splits.len() == 1, "its parts arrive, sending to its own bus");
    let control = |name: &str| b.macros().iter().find(|m| m.name == name).cloned();
    let (super2, tone) = (control("Super 2").ok_or("no Super 2")?, control("Tone").ok_or("no Tone")?);
    assert!(tone.part == keys.id && super2.part == 0 && super2.targets.len() == 2 && super2.targets[0].part == keys.id && super2.targets[1].macro_id == tone.id, "its controls follow its parts and each other");
    let open = scenes.iter().find(|s| s.id == verse).ok_or("no Verse")?;
    assert!(open.parts.iter().any(|st| st.part == lead.id && st.level == 0.6), "this Performance's scenes keep the arriving parts as they arrive");
    assert!(b.undo()?);
    assert!(b.parts().len() == before && b.scenes().len() == 2 && b.macros().len() == 1, "one step to undo");
    Ok(())
}

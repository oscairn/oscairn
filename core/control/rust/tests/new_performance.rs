// SPDX-License-Identifier: AGPL-3.0-or-later
//! `performance.new` (#921): an empty Performance, or one whose one part plays a library Sound, in place of the open one.
//! Its own test binary: the data folder is the process's.
mod common;
use common::*;
use oscairn_control::session::{Budget, PartInput};
use oscairn_control::JsonRpc;

/// The defaults, whatever the last one had; in no library until it is saved, which makes a new item; and the next start
/// opens the last one saved.
#[test]
fn a_new_performance_is_empty_and_not_saved() -> Res {
    let _home = Home::new("new-blank")?;
    let mut rpc = JsonRpc::new();
    let mut s = session(FRAMES)?;
    s.reopen_performance()?; // from here what opens is remembered
    // With a budget the open estimates it first.
    s.set_budget(Budget { cpu: 0.9, memory: 0, device: 0, system: 0, floor: 0, margin: 0, available: 0, app_cap: 0 })?;
    s.add_part("Keys", PartInput::default(), None)?;
    s.commit()?;
    s.set_tempo(93.0)?;
    s.set_master(0.5, 0.25)?;
    let old = s.save_performance_to_library("Old", false)?;
    s.add_part("Bass", PartInput::default(), None)?; // an edit, not saved
    s.commit()?;

    let refused = ask(&mut rpc, &mut s, "performance.new", r#"{"sound":"missing"}"#);
    assert!(refused.contains("-32005") && refused.contains("no such Sound"), "{refused}");
    assert_eq!((s.parts().len(), s.performance_info().id), (2, old.clone()), "refused, it changes nothing");
    assert!(ask(&mut rpc, &mut s, "performance.new", r#"{"extra":1}"#).contains("-32602"));

    result("performance.new", &ask(&mut rpc, &mut s, "performance.new", "{}"))?;
    let info = s.performance_info();
    assert_eq!((info.id.as_str(), info.name.as_str(), info.unsaved), ("", "", false));
    assert_eq!((s.parts().len(), s.scenes().len(), s.master()), (0, 0, (1.0, 0.0)));
    assert_eq!(number(&result("transport.get", &ask(&mut rpc, &mut s, "transport.get", "{}"))?, "tempo")?, 120.0);
    assert!(s.reload_performance().is_err(), "it has no saved files");
    s.add_part("Lead", PartInput::default(), None)?;
    s.commit()?;
    assert!(s.performance_info().unsaved);
    drop(s);

    let mut s = session(FRAMES)?;
    assert_eq!(s.reopen_performance()?, "");
    assert_eq!((s.performance_info().id, s.parts().len()), (old.clone(), 1), "the next start opens the last one saved");
    s.new_performance(None)?;
    assert_ne!(s.save_performance_to_library("Fresh", false)?, old, "a new item, not over the last one");
    s.load_performance_from_library(&old, false)?;
    assert_eq!(s.parts().len(), 1);
    Ok(())
}

/// One part, which sounds and comes from the Sound, named after it; a Sound that cannot be read leaves the open one as it is.
#[test]
fn a_new_performance_from_a_sound_plays_it() -> Res {
    let Some([synth, delay]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_EFFECT"]) else { return Ok(()) };
    let home = Home::new("new-sound")?;
    let mut rpc = JsonRpc::new();
    let mut s = session(FRAMES)?;
    let (node, echo) = (s.add("synth", &synth, "")?, s.add("delay", &delay, "")?);
    let part = s.add_part("Keys", PartInput::default(), None)?;
    s.insert_into_part(part, 0, node, Default::default())?;
    s.insert_into_part(part, 1, echo, Default::default())?;
    s.commit()?;
    s.set_parameter(echo, 2, 0.7)?;
    blocks(&mut s, FRAMES, 4)?;
    let sound = s.save_part_as_sound(part, "Soft Felt", true)?.id;
    s.add_part("Other", PartInput::default(), None)?;
    s.commit()?;
    s.set_tempo(93.0)?;
    s.set_master(0.5, 0.25)?;

    let ask_new = format!(r#"{{"sound":"{sound}"}}"#);
    result("performance.new", &ask(&mut rpc, &mut s, "performance.new", &ask_new))?;
    let info = s.performance_info();
    assert_eq!((info.id.as_str(), info.name.as_str(), info.unsaved), ("", "Soft Felt", false));
    let [p] = s.parts() else { return Err(format!("{} parts", s.parts().len())) };
    assert_eq!((p.name.as_str(), p.from.sound.as_str(), p.from.modified, p.chain.len()), ("Soft Felt", sound.as_str(), false, 2));
    assert_eq!(s.parameter(common::node(&s, "delay")?, 2)?, 0.7, "as the Sound was saved");
    assert_eq!(s.master(), (1.0, 0.0), "not the last Performance's");
    blocks(&mut s, FRAMES, 4)?;
    s.note(true, 60, 0.9, 0)?;
    let mut loudest = 0f32;
    for _ in 0..40 {
        loudest = loudest.max(peak(&block(&mut s, FRAMES)?.0));
    }
    assert!(loudest > 0.001, "its part is wired to the notes and the output: {loudest}");

    // Saved and opened again it is the same.
    let saved = s.save_performance_to_library("Mine", false)?;
    s.new_performance(None)?;
    s.load_performance_from_library(&saved, true)?;
    assert_eq!(s.parts().iter().map(|p| p.from.sound.as_str()).collect::<Vec<_>>(), [sound.as_str()]);

    let mut sounds = std::fs::read_dir(home.0.join("home/Sounds")).map_err(|e| e.to_string())?.flatten().map(|e| e.path().join("sound.json"));
    std::fs::write(sounds.find(|f| f.is_file()).ok_or("the Sound's file")?, "{").map_err(|e| e.to_string())?;
    assert!(ask(&mut rpc, &mut s, "performance.new", &ask_new).contains("-32005"));
    assert_eq!((s.performance_info().id, s.parts().len()), (saved, 1), "refused, it changes nothing");
    Ok(())
}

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

/// RFC 0048 step 11, the Oscairn-shell standalone (#402): one part playing the plugin, named after it, with nothing to save
/// or undo; it plays a note; Save Sound and Open Sound go through the part, and a file that is no plugin is refused.
#[test]
fn a_standalone_plays_its_one_plugin_and_saves_and_opens_its_sounds() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("standalone")?;
    let mut s = session(FRAMES)?;
    s.add_part("Other", PartInput::default(), None)?; // what was open goes
    s.commit()?;

    let part = s.new_standalone(&synth, "")?;
    let [p] = s.parts() else { return Err(format!("{} parts", s.parts().len())) };
    let (name, node) = (p.name.clone(), *p.chain.first().ok_or("an empty chain")?);
    assert_eq!((p.id, p.chain.len()), (part, 1));
    assert!(!name.is_empty(), "named after its plugin");
    let info = s.performance_info();
    assert_eq!((info.id.as_str(), info.name.as_str(), info.unsaved), ("", name.as_str(), false));
    assert_eq!(s.history(), (String::new(), String::new()), "nothing to undo");
    blocks(&mut s, FRAMES, 4)?;
    s.note(true, 60, 0.9, 0)?;
    let mut loudest = 0f32;
    for _ in 0..40 {
        loudest = loudest.max(peak(&block(&mut s, FRAMES)?.0));
    }
    assert!(loudest > 0.001, "its part is wired to the notes and the output: {loudest}");
    s.note(false, 60, 0.0, 0)?;

    // Save Sound, an edit, Open Sound: the saved value is back.
    let param = s.parameters(node)?.into_iter().find(|p| p.maximum > p.default_value).ok_or("a parameter to move")?;
    let saved = s.save_part_as_sound(part, "Bright", true)?.id;
    s.set_parameter(node, param.id, param.maximum)?;
    blocks(&mut s, FRAMES, 2)?;
    s.load_sound(part, &saved)?;
    let node = *s.parts().first().and_then(|p| p.chain.first()).ok_or("the Sound's plugin")?;
    assert_eq!(s.parameter(node, param.id)?, param.default_value, "as the Sound was saved");
    assert_eq!(s.parts().first().map(|p| (p.name.as_str(), p.from.sound.as_str())), Some(("Bright", saved.as_str())));

    let not_a_plugin = home.path("nothing.clap");
    std::fs::write(&not_a_plugin, "not a plugin").map_err(|e| e.to_string())?;
    assert!(s.new_standalone(&not_a_plugin, "").is_err(), "a file that is no plugin is refused");
    assert!(s.new_standalone(&synth, "org.example.none").is_err(), "an ID the file lacks is refused");
    Ok(())
}

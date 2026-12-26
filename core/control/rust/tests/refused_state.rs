// SPDX-License-Identifier: AGPL-3.0-or-later
//! refused_state.cpp on the Rust Session: a plugin that refuses its saved state is never left playing its default sound
//! unseen (oscairn#18, #331). The Performance opens with that part failed, silent and named, the others play, and a save
//! writes the refused state back byte for byte; a state file missing or damaged opens the same; a Sound refused leaves the
//! part as it was; at a Performance change, and in a worker restarted with a refused state, the same.
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, PartInput};
use oscairn_control::Session;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SYNTH: &str = "org.kick.test.synth";
const REJECTED: &str = "Plugin rejected state";

fn part(s: &mut Session, name: &str, part: &str, fixture: &str, id: &str) -> Res<(u32, u32)> {
    let n = s.add(name, fixture, id)?;
    let p = s.add_part(part, PartInput::default(), None)?;
    s.insert_into_part(p, 0, n, ChainPlace::default())?;
    s.commit()?;
    Ok((n, p))
}
fn refuse(file: &str, how: Option<&str>) -> Res {
    match how {
        #[cfg(unix)] // the fixture counts it down, as another user where the engine is root (#648)
        Some(text) => std::fs::write(file, text).and_then(|()| std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o666))),
        #[cfg(not(unix))]
        Some(text) => std::fs::write(file, text),
        None => std::fs::remove_file(file),
    }
    .map_err(|e| format!("{file}: {e}"))
}
/// Every file under a folder, by path, with its bytes.
fn files(folder: &Path) -> Res<BTreeMap<PathBuf, Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut left = vec![folder.to_path_buf()];
    while let Some(at) = left.pop() {
        for entry in std::fs::read_dir(&at).map_err(|e| format!("{}: {e}", at.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.is_dir() {
                left.push(path);
            } else {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                out.insert(path.strip_prefix(folder).unwrap_or(&path).to_path_buf(), bytes);
            }
        }
    }
    Ok(out)
}
/// The nodes' saved files, as their bytes alone (the nodes' keys may differ between saves).
fn node_states(performance: &str) -> Res<Vec<Vec<u8>>> {
    let mut all: Vec<_> = files(&Path::new(performance).join("nodes"))?.into_values().collect();
    all.sort();
    Ok(all)
}
/// The one failure names the synth with `why`, and nothing else has failed.
fn synth_failed(s: &Session, why: &str, what: &str) {
    let failed = failures(s);
    assert!(failed.contains("synth") && failed.contains(SYNTH) && failed.contains(why) && !failed.contains("bare"), "{what}: {failed}");
}
/// One notice, which names the synth and says `why`.
fn one_notice(s: &Session, why: &str) {
    let notices = s.session_status().notices;
    assert!(matches!(notices.as_slice(), [one] if one.contains("synth") && one.contains(why)), "one notice, with \"{why}\": {notices:?}");
}

struct Saved {
    refuse: String,
    alone: String,
    plain: String,
    both: String,
    sound: String,
}
fn save(home: &Home, fixture: &str) -> Res<Saved> {
    let saved = Saved { refuse: home.path("refuse"), alone: home.path("alone"), plain: home.path("plain"), both: home.path("both"), sound: String::new() };
    let mut s = session(FRAMES)?;
    let (n, p) = part(&mut s, "synth", "Lead", fixture, SYNTH)?;
    s.set_parameter(n, 7, 0.8)?;
    s.service()?;
    s.save_performance(&saved.alone)?;
    let sound = s.save_part_as_sound(p, "Lead", false)?.id;
    let mut s = session(FRAMES)?;
    part(&mut s, "bare", "Bare", fixture, "org.kick.test.no-state")?;
    s.save_performance(&saved.plain)?;
    let mut s = session(FRAMES)?;
    let (n, _) = part(&mut s, "synth", "Lead", fixture, SYNTH)?;
    part(&mut s, "bare", "Bare", fixture, "org.kick.test.no-state")?;
    s.set_parameter(n, 7, 0.8)?;
    s.service()?;
    s.save_performance(&saved.both)?;
    Ok(Saved { sound, ..saved })
}

fn opening(home: &Home, saved: &Saved) -> Res {
    let mut s = session(FRAMES)?;
    let before = s.session_status().refused_loads;
    s.load_performance(&saved.both, false)?;
    assert_eq!(s.session_status().refused_loads, before, "it is not counted a refused load");
    synth_failed(&s, REJECTED, "the part is failed, named with the reason, and only it");
    node(&s, "synth").and(node(&s, "bare"))?;
    let failed = failures(&s);
    block(&mut s, FRAMES)?;
    assert_eq!(failures(&s), failed, "the other part plays on and the failed one stays as it was");
    let resaved = home.path("resaved");
    s.save_performance(&resaved)?;
    assert!(node_states(&resaved)? == node_states(&saved.both)?, "a save writes the refused state back byte for byte");
    s.load_performance(&saved.plain, false).map_err(|e| format!("a plugin with no saved state is not refused anything: {e}"))?;
    refuse(&saved.refuse, None)?;
    s.load_performance(&resaved, false)?;
    assert!(failures(&s).is_empty() && s.session_status().notices.is_empty(), "the saved copy opens once the plugin takes the state: {}", failures(&s));
    assert!((s.parameter(node(&s, "synth")?, 7)? - 0.8).abs() < 1e-6, "with the state it was saved with");
    refuse(&saved.refuse, Some("x"))
}

/// The synth's saved state file in a Performance: the node whose folder holds a state.clap (the other plugin has none).
fn state_of(performance: &str) -> Res<Option<PathBuf>> {
    let nodes = Path::new(performance).join("nodes");
    Ok(files(&nodes)?.into_keys().find(|p| p.ends_with("state.clap")).map(|p| nodes.join(p)))
}
fn copy(from: &str, to: &str) -> Res {
    for (path, bytes) in files(Path::new(from))? {
        let at = Path::new(to).join(path);
        at.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&at, bytes)).map_err(|e| e.to_string())?;
    }
    Ok(())
}
fn damaged(home: &Home, saved: &Saved) -> Res {
    for (name, damage) in [("deleted", None), ("truncated", Some("tiny")), ("garbage", Some("not a state, not one"))] {
        let (broken, kept) = (home.path(&format!("broken-{name}")), home.path(&format!("kept-{name}")));
        copy(&saved.both, &broken)?;
        let state = state_of(&broken)?.ok_or("the synth node's state is saved")?;
        refuse(&state.to_string_lossy(), damage)?;
        let before = files(Path::new(&broken))?;
        let mut s = session(FRAMES)?;
        s.load_performance(&broken, false).map_err(|e| format!("a Performance with a {name} state file opens: {e}"))?;
        synth_failed(&s, "", name);
        let failed = failures(&s);
        block(&mut s, FRAMES)?;
        assert_eq!(failures(&s), failed, "{name}: the other part plays on and the failed one stays");
        assert!(files(Path::new(&broken))? == before, "{name}: the open changes nothing saved");
        s.save_performance(&kept)?;
        let after = state_of(&kept)?.map(std::fs::read).transpose().map_err(|e| e.to_string())?;
        assert_eq!(after.as_deref(), damage.map(str::as_bytes), "{name}: a save writes nothing over a missing state and keeps the damaged bytes");
    }
    Ok(())
}

fn sound(fixture: &str, saved: &Saved) -> Res {
    let mut s = session(FRAMES)?;
    let (_, p) = part(&mut s, "keep", "Other", fixture, "org.kick.test.effect")?;
    let why = s.load_sound(p, &saved.sound).err().unwrap_or_default();
    assert!(why.contains(REJECTED), "a Sound whose plugin refuses its state is not loaded: {why}");
    assert!(s.node_id("keep").is_some() && s.node_id("synth").is_none(), "and the part keeps its plugin");
    refuse(&saved.refuse, None)?;
    // Damaged where the plugin never sees it: not loaded either, though a Performance would open with it failed.
    // (Every Sound here: a library query would scan the folder of the fixtures, one of which crashes.)
    let data = std::env::var("OSCAIRN_DATA_HOME").map_err(|e| e.to_string())?;
    let snapshots: Vec<_> = files(Path::new(&data))?.into_iter().filter(|(path, _)| path.ends_with("snapshot")).collect();
    assert!(!snapshots.is_empty(), "the Sound's state is saved");
    for (path, _) in &snapshots {
        refuse(&Path::new(&data).join(path).to_string_lossy(), Some("sta"))?;
    }
    assert!(s.load_sound(p, &saved.sound).is_err(), "a Sound whose snapshot is damaged is not loaded");
    assert!(s.node_id("keep").is_some() && s.node_id("synth").is_none(), "and the part still keeps its plugin");
    for (path, was) in snapshots {
        std::fs::write(Path::new(&data).join(path), was).map_err(|e| e.to_string())?;
    }
    s.load_sound(p, &saved.sound)?;
    node(&s, "synth")?;
    refuse(&saved.refuse, Some("x"))
}

/// The instance the open Performance frees is offered to the next, whose state it refuses, and a fresh one refuses too.
fn change(home: &Home, saved: &Saved) -> Res {
    let (second, again) = (home.path("second"), home.path("again"));
    refuse(&saved.refuse, None)?;
    let mut s = session(FRAMES)?;
    s.load_performance(&saved.alone, false)?;
    let n = node(&s, "synth")?;
    s.set_parameter(n, 7, 0.3)?;
    s.service()?;
    s.save_performance(&second)?;
    s.load_performance(&saved.plain, false)?;
    refuse(&saved.refuse, Some("x"))?;
    s.load_performance(&second, false)?;
    synth_failed(&s, REJECTED, "a change opens with that part failed and named");
    assert!(s.node_id("synth").is_some() && s.node_id("bare").is_none(), "the change is what is open");
    s.save_performance(&again)?;
    assert!(node_states(&again)? == node_states(&second)?, "and a save keeps its state byte for byte");
    Ok(())
}
/// A playing instance nothing sounds through is taken over at the cue (RFC 0021), and its saved state is refused.
fn taken_over(home: &Home, saved: &Saved) -> Res {
    let next = home.path("change");
    refuse(&saved.refuse, None)?;
    let mut s = session(FRAMES)?;
    s.load_performance(&saved.both, false)?;
    let n = node(&s, "synth")?;
    s.set_parameter(n, 7, 0.3)?;
    blocks(&mut s, FRAMES, 3 * 48000 / FRAMES + 1)?;
    s.save_performance(&next)?;
    refuse(&saved.refuse, Some("x"))?;
    s.load_performance(&next, false)?;
    synth_failed(&s, REJECTED, "a change taking over a playing instance");
    node(&s, "synth").and(node(&s, "bare"))?;
    let failed = failures(&s);
    block(&mut s, FRAMES)?;
    assert_eq!(failures(&s), failed, "the rest plays on and the failed part stays as it was");
    Ok(())
}
/// In a worker: a state its plugin crashes on ends that worker, not the open: tried once more in a new one, then failed.
fn crashing(home: &Home, saved: &Saved) -> Res {
    let crash = home.path("crash");
    std::fs::write(&crash, "x").map_err(|e| e.to_string())?;
    let mut s = session(FRAMES)?;
    s.load_performance(&saved.both, false).map_err(|e| format!("a Performance with a state its plugin crashes on opens: {e}"))?;
    synth_failed(&s, "", "that part alone is failed");
    node(&s, "bare")?;
    let notices = s.session_status().notices;
    assert!(matches!(notices.as_slice(), [one] if one.contains("silent")), "one notice, saying silent: {notices:?}");
    let kept = home.path("crash-kept");
    s.save_performance(&kept)?;
    assert!(node_states(&kept)? == node_states(&saved.both)?, "and its state is kept byte for byte");
    std::fs::remove_file(&crash).map_err(|e| e.to_string())?;
    s.load_performance(&kept, false)?;
    assert!(failures(&s).is_empty(), "it plays once the plugin takes the state: {}", failures(&s));
    Ok(())
}
fn restarted(saved: &Saved) -> Res {
    refuse(&saved.refuse, None)?;
    let mut s = session(FRAMES)?;
    s.load_performance(&saved.alone, false)?;
    assert!(failures(&s).is_empty(), "opened with no refusal: {}", failures(&s));
    // Two refusals, then the plugin takes the state: a worker is restarted at most three times in a minute.
    refuse(&saved.refuse, Some("2"))?;
    kill_workers()?;
    let said = until(&mut s, FRAMES, Duration::from_secs(20), |s| failures(s).contains(REJECTED))?;
    assert!(said, "a restarted worker whose plugin refuses its state stays failed, saying why: {}", failures(&s));
    let back = until(&mut s, FRAMES, Duration::from_secs(20), |s| failures(s).is_empty())?;
    assert!(back && !Path::new(&saved.refuse).exists(), "and plays again once it takes the state: {}", failures(&s));
    Ok(())
}

#[test]
fn a_refused_state_is_never_a_default_sound() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("refused-state")?;
    fixture_env("KICK_FIXTURE_REFUSE_STATE", Some(&home.path("refuse")));
    fixture_env("OSCAIRN_PLUGIN_WRITES", Some(&home.path(""))); // the fixture counts the file down
    fixture_env("KICK_FIXTURE_CRASH_STATE", Some(&home.path("crash"))); // set before any worker starts
    for (mode, worker, hosts) in placements().into_iter().filter(|p| p.2 == 0) {
        eprintln!("{mode}");
        place(&worker, hosts);
        let saved = save(&home, &fixture)?;
        refuse(&saved.refuse, Some("x"))?;
        opening(&home, &saved)?;
        damaged(&home, &saved)?;
        let mut s = session(FRAMES)?;
        s.load_performance(&saved.alone, false)?;
        synth_failed(&s, REJECTED, "a Performance of one refusing plugin opens, failed");
        drop(s);
        sound(&fixture, &saved)?;
        change(&home, &saved)?;
        taken_over(&home, &saved)?;
        if !worker.is_empty() {
            refuse(&saved.refuse, None)?;
            crashing(&home, &saved)?;
            refuse(&saved.refuse, Some("x"))?;
        }
        if cfg!(unix) && !worker.is_empty() {
            // finds the workers with pgrep
            restarted(&saved)?;
        }
        let _ = std::fs::remove_file(&saved.refuse);
        for left in std::fs::read_dir(&home.0).map_err(|e| e.to_string())?.flatten().filter(|e| e.file_name() != "home") {
            let _ = std::fs::remove_dir_all(left.path());
        }
    }
    Ok(())
}

/// The first test's opens each say so once in session.status's notices.
#[test]
fn a_refused_state_is_noticed() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("refused-notice")?;
    fixture_env("KICK_FIXTURE_REFUSE_STATE", Some(&home.path("refuse")));
    fixture_env("OSCAIRN_PLUGIN_WRITES", Some(&home.path(""))); // the fixture counts the file down
    place("", 0);
    let saved = save(&home, &fixture)?;
    let mut s = session(FRAMES)?;
    s.load_performance(&saved.both, false)?;
    blocks(&mut s, FRAMES, 3 * 48000 / FRAMES + 1)?;
    refuse(&saved.refuse, Some("x"))?;
    s.load_performance(&saved.alone, false)?;
    one_notice(&s, "silent");
    // From a session of its own: a switch from a failed one says that its plugins had stopped too, as the C++ does.
    let mut s = session(FRAMES)?;
    s.load_performance(&saved.both, false)?;
    one_notice(&s, "silent");
    refuse(&state_of(&saved.both)?.ok_or("the synth node's state is saved")?.to_string_lossy(), None)?;
    let mut s = session(FRAMES)?;
    s.load_performance(&saved.both, false)?;
    one_notice(&s, "missing");
    Ok(())
}

/// Importing a part whose plugin refuses its state refuses the import, whose other parts are not left behind.
#[test]
fn an_import_refused_its_state_adds_nothing() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("refused-import")?;
    fixture_env("KICK_FIXTURE_REFUSE_STATE", Some(&home.path("refuse")));
    fixture_env("OSCAIRN_PLUGIN_WRITES", Some(&home.path(""))); // the fixture counts the file down
    place("", 0);
    let saved = save(&home, &fixture)?;
    let mut s = session(FRAMES)?;
    part(&mut s, "keep", "Other", &fixture, "org.kick.test.effect")?;
    refuse(&saved.refuse, Some("x"))?;
    let why = s.import_performance(&saved.both, &[], &[]).err().unwrap_or_default();
    assert_eq!(why, "CLAP state restore failed: Plugin rejected state", "the plugin's own refusal");
    assert!(s.node_id("synth").is_none() && s.node_id("bare").is_none() && s.parts().len() == 1, "nothing it added stays");
    node(&s, "keep")?;
    refuse(&saved.refuse, None)?;
    assert_eq!(s.import_performance(&saved.both, &[], &[])?.parts.len(), 2, "both parts once it takes the state");
    assert!(failures(&s).is_empty(), "{}", failures(&s));
    Ok(())
}

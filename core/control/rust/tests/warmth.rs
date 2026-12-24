// SPDX-License-Identifier: AGPL-3.0-or-later
//! Issue 475, engine part, ported from core/control/tests/warmth.cpp: Performances prepared ahead in a list (the next and
//! the previous slot). The open that matches an entry uses it (nothing is loaded at the cue); an entry the list no longer
//! names is let go; under memory pressure the farthest is let go first; warmth is reported only for what an open would
//! really reuse (a folder saved over since it was read is not warm); and with memory classes (RFC 0025) the further
//! entries are held only beside what is committed and the entries held so far. Its own test binary: the environment, the
//! data folder and the count of plugin instances loaded are the process's, so its two tests take one turn each.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;
use common::*;
use oscairn_control::session::Budget;
use oscairn_control::{JsonRpc, Session};
use std::fs;
use std::time::{Duration, SystemTime};

const MIB: u64 = 1 << 20;

fn list(dirs: &[&str]) -> String {
    format!("[{}]", dirs.iter().map(|d| oscairn_control::json::quote(d)).collect::<Vec<_>>().join(","))
}

fn warm(rpc: &mut JsonRpc, s: &mut Session, dirs: &[&str]) -> Res<Vec<bool>> {
    let reply = ask(rpc, s, "performance.warmth", &format!(r#"{{"directories":{}}}"#, list(dirs)));
    let result = result("performance.warmth", &reply)?;
    match result.member("warm") {
        Some(oscairn_control::json::Value::Array(a)) => Ok(a.iter().map(|v| *v == oscairn_control::json::Value::Bool(true)).collect()),
        other => Err(format!("no warm list: {other:?}")),
    }
}

fn prepared(rpc: &mut JsonRpc, s: &mut Session, dirs: &[&str]) -> String {
    ask(rpc, s, "performance.prepare", &format!(r#"{{"directories":{}}}"#, list(dirs)))
}

#[test]
fn a_prepared_entry_is_used_by_the_open_that_matches_it_and_let_go_otherwise() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("warmth")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    place("", 0);
    let mut s = Session::new(48_000.0, 127)?;
    let (a, b, c) = (home.path("a"), home.path("b"), home.path("c"));
    let n = s.add("synth", &synth, "")?;
    s.connect_notes(oscairn_control::session::GRAPH_INPUT, n)?;
    s.connect_audio(n, oscairn_control::session::GRAPH_OUTPUT)?;
    s.commit()?;
    s.clear_history();
    for folder in [&a, &b, &c] {
        s.save_performance(folder)?;
    }
    let mut rpc = JsonRpc::new();
    let both = |reply: &str| reply.contains(r#""result":{"prepared":true,"held":[true,true]}"#);
    // The list prepares both, nearest first, while nothing is open and nothing is kept warm.
    assert!(both(&prepared(&mut rpc, &mut s, &[&b, &c])), "both slots prepared");
    // The open that matches the further entry (the previous slot) uses it: nothing is playing and nothing is kept warm, so a
    // read at the cue would have to load a plugin, and none is loaded.
    let loaded = oscairn_clap_host::plugin_instances_loaded();
    s.load_performance(&c, false)?;
    assert_eq!(oscairn_clap_host::plugin_instances_loaded(), loaded, "the open used the further entry prepared for it");
    // An open that was not prepared reads its plugins (fresh: nothing is taken over either).
    let before = oscairn_clap_host::plugin_instances_loaded();
    s.load_performance(&a, true)?;
    assert!(oscairn_clap_host::plugin_instances_loaded() > before, "an open that was not prepared reads its plugins");
    // The open one is warm; the further entry was prepared for the open that was and went with it.
    assert_eq!(warm(&mut rpc, &mut s, &[&a, &b, &c])?, [true, false, false], "an open lets go of the further entries");
    // A new list is the neighbor set: what it does not name is no longer a neighbor and goes.
    assert!(prepared(&mut rpc, &mut s, &[&a]).contains(r#""result":{"prepared":true,"held":[true]}"#), "the new list holds the one it names");
    assert_eq!(warm(&mut rpc, &mut s, &[&a, &b, &c])?, [true, false, false], "an entry the list no longer names is let go");
    // A prepared entry is warm; one read from a folder saved over since is not, and an open of it reads it again
    // (save_performance cannot write over a folder, so the stamp is moved).
    s.load_performance(&b, false)?;
    assert!(prepared(&mut rpc, &mut s, &[&a]).contains(r#""held":[true]"#), "the folder is prepared");
    assert_eq!(warm(&mut rpc, &mut s, &[&a])?, [true], "a prepared entry is warm");
    let document = fs::File::options().write(true).open(format!("{a}/performance.json")).unwrap();
    document.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
    assert_eq!(warm(&mut rpc, &mut s, &[&a])?, [false], "a folder saved over since it was prepared is not warm");
    s.release_residents();
    s.load_performance(&a, false)?;
    let open = s.engine_timing(false).open;
    assert!(open.loaded > 0 || open.reused > 0, "an open of the saved-over folder reads it again");
    // Memory pressure lets the farthest go first, then the next entry.
    s.release_residents();
    assert!(both(&prepared(&mut rpc, &mut s, &[&b, &c])), "both slots prepared again");
    assert_eq!(warm(&mut rpc, &mut s, &[&b, &c])?, [true, true], "both warm before the pressure");
    assert!(s.memory_pressure(), "memory pressure");
    assert_eq!(warm(&mut rpc, &mut s, &[&b, &c])?, [true, false], "the farthest is let go first under pressure");
    assert!(s.memory_pressure(), "memory pressure again");
    assert_eq!(warm(&mut rpc, &mut s, &[&b, &c])?, [false, false], "then the next entry is let go");
    // An app names no folder outside the library in a list either (RFC 0022), as with `directory`.
    let mut app = JsonRpc::new();
    app.restrict(!0);
    let refused = ask(&mut app, &mut s, "performance.prepare", r#"{"directories":["/tmp"]}"#);
    assert!(refused.contains("takes no file path"), "an app's list naming a folder outside the library is refused: {refused}");
    Ok(())
}

/// With memory classes (RFC 0025), the fixture's memory effect (1 MiB and its gain times 16 MiB, declared): the further entries
/// are held only beside what is committed and the entries held so far, the list's own included; an open lets go of the rest;
/// a slot named twice is held once.
#[test]
fn further_entries_are_held_only_beside_what_is_committed() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("warmth-classes")?;
    std::env::set_var("OSCAIRN_LOAD_GUARD", "off");
    place("", 0);
    let root = home.0.join("classes");
    fs::create_dir_all(&root).unwrap();
    let save = |name: &str, count: u32, gain: f64| -> Res<String> {
        let mut s = Session::new(48_000.0, 127)?;
        for i in 0..count {
            let n = s.add(&format!("{name}{i}"), &fixture, "org.kick.test.memory")?;
            s.set_parameter(n, 7, gain)?;
        }
        s.commit()?;
        let folder = root.join(name).to_string_lossy().into_owned();
        s.save_performance(&folder)?;
        Ok(folder)
    };
    // A one at .5 (9 MiB); B, C, D two at .9 (30.8 MiB each).
    let (a, b, c, d) = (save("a", 1, 0.5)?, save("b", 2, 0.9)?, save("c", 2, 0.9)?, save("d", 2, 0.9)?);
    let data = home.0.join("home");
    let (half, most) = (MIB + (0.5 * (16 * MIB) as f64) as u64, MIB + (0.9 * (16 * MIB) as f64) as u64);
    let digest = oscairn_package::write::bundle_digest(std::path::Path::new(&fixture)).unwrap();
    let build = format!("org.kick.test.memory@1 {digest}#");
    fs::write(
        data.join("measurements.json"),
        format!(
            r#"{{"version":6,"plugins":{{"{build}{half}":{{"cpu":0.001,"rest":0.001,"voice":0,"voices":0,"memory":{half}}},"{build}{most}":{{"cpu":0.001,"rest":0.001,"voice":0,"voices":0,"memory":{most}}}}}}}"#
        ),
    )
    .unwrap();
    let mut s = Session::new(48_000.0, 127)?;
    let device = |mib: u64| Budget { cpu: 0.9, memory: 0, device: mib * MIB, system: 20 * MIB, floor: 40 * MIB, margin: 5 * MIB, ..Budget::default() };
    let fits = |s: &Session, what: &str| {
        let m = s.memory_state();
        assert!(m.reserved + m.margin + m.committed + m.opportunistic <= m.device, "{what}: committed {} MiB, opportunistic {} MiB", m.committed >> 20, m.opportunistic >> 20);
    };
    let dirs = |list: &[&String]| list.iter().map(|d| (*d).clone()).collect::<Vec<_>>();
    // A 110 MiB device: 20 for the system, a floor of 40, a margin of 5. Beside A open (9) and B prepared next (30.8, committed),
    // 45.2 MiB are left: room for C (30.8), not for C and D.
    s.set_budget(device(110))?;
    s.load_performance(&a, false)?;
    let held = s.prepare_performances(&dirs(&[&b, &c, &d]))?;
    assert_eq!(held, [true, true, false], "C held beside B, D not beside both");
    fits(&s, "what is held fits the device");
    assert_eq!(s.performance_warmth(&dirs(&[&b, &c, &d])), [true, true, false], "warmth follows what is held");
    // A further entry read from a folder saved over since is not warm, and the next list reads it again.
    let document = fs::File::options().write(true).open(format!("{c}/performance.json")).unwrap();
    document.set_modified(SystemTime::now() + Duration::from_secs(5)).unwrap();
    assert_eq!(s.performance_warmth(&dirs(&[&b, &c])), [true, false], "a further entry saved over is not warm");
    assert_eq!(s.prepare_performances(&dirs(&[&b, &c]))?, [true, true]);
    assert_eq!(s.performance_warmth(&dirs(&[&b, &c])), [true, true], "the list reads it again");
    // A slot named twice (the same Performance next and previous) is held once and stops nothing after it.
    assert_eq!(s.prepare_performances(&dirs(&[&b, &b, &c]))?, [true, true, true], "a slot named twice is held, and the one after it");
    fits(&s, "a slot named twice is held once");
    // An open lets go of what was prepared for the open that was: C is not a neighbor of B's slot unless a list says so.
    s.load_performance(&b, false)?;
    assert_eq!(s.performance_warmth(&dirs(&[&b, &c, &d])), [true, false, false], "an open lets go of the further entries");
    assert_eq!(s.memory_state().opportunistic, 0, "nothing is held after the open");
    // The room shrinks (budget.set): the further entry goes, the committed next entry stays.
    s.set_budget(device(100))?;
    assert_eq!(s.prepare_performances(&dirs(&[&c, &d]))?, [true, false], "C next, no room for D");
    s.set_budget(device(130))?;
    assert_eq!(s.prepare_performances(&dirs(&[&c, &d]))?, [true, true], "C next and D held");
    s.set_budget(device(100))?;
    assert!(s.performance_warmth(&dirs(&[&c, &d])) == [true, false] && s.memory_state().opportunistic == 0, "D goes when the room shrinks, C committed stays");
    Ok(())
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! What the budget lets in, and what its figures are made of (RFC 0025, RFC 0045), as session.cpp and budget.cpp: a
//! plugin or an effect context added past it is dropped again, uncertain figures open a Performance but add nothing, a
//! plugin's memory in the engine's process is measured, a worker's code is set aside once, the plugin hosts are told what
//! a plugin cost, and a plugin that failed is not kept warm. Imports and Sounds are held to it the same.
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::json::{self, Value};
use oscairn_control::session::{Budget, ChainPlace, PartInput};
use std::time::Duration;

const SYNTH: &str = "org.kick.test.synth";
const MIB: u64 = 1 << 20;

fn names(s: &Rig) -> Vec<String> {
    s.graph().nodes().filter_map(|(id, _)| s.node_name(id)).map(str::to_owned).collect()
}
fn part(s: &mut Rig, name: &str, plugin: &str, id: &str) -> Res<(u32, u32)> {
    let node = s.add(name, plugin, id)?;
    let part = s.add_part(name, PartInput::default(), None)?;
    s.insert_into_part(part, 0, node, ChainPlace::default())?;
    s.commit()?;
    Ok((node, part))
}
fn refusal<T>(result: Res<T>, what: &str) -> Res<String> {
    result.err().ok_or_else(|| format!("{what} is refused"))
}

/// The plugins' cost as measured over many blocks: `cpu` of a block at rest and `memory` each, under the keys a Session holding
/// them gives them.
fn measured(home: &Home, plugins: &[(&str, &str)], cpu: f64, memory: u64) -> Res {
    let file = home.0.join("home/measurements.json");
    {
        let mut s = session(FRAMES)?;
        s.set_budget(Budget { cpu: 64.0, ..Budget::default() })?;
        for (plugin, id) in plugins {
            s.add("", plugin, id)?;
        }
        s.commit()?;
        blocks(&mut s, FRAMES, 1000)?;
    } // saves what it measured
    let doc = std::fs::read(&file).ok().and_then(|text| json::parse(&text)).ok_or("no measurements saved")?;
    let Some(Value::Object(all)) = doc.member("plugins") else { return Err("no plugin measured".into()) };
    assert_eq!(all.len(), plugins.len(), "each measured: {all:?}");
    let one = |key: &String| format!(r#"{}:{{"cpu":{cpu},"rest":{cpu},"voice":0,"voices":0,"memory":{memory},"samples":1000000,"sounds":1,"declared":{MIB},"contexts":8,"perContext":{MIB}}}"#, json::quote(key));
    let all: Vec<String> = all.iter().map(|(key, _)| one(key)).collect();
    std::fs::write(&file, format!(r#"{{"version":6,"plugins":{{{}}}}}"#, all.join(","))).map_err(|e| e.to_string())
}

#[test]
fn an_add_past_the_budget_is_dropped_again() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("admission-add")?;
    place("", 0);
    fixture_env("KICK_FIXTURE_MEMORY_CONTEXTS", Some("1"));
    measured(&home, &[(&fixture, SYNTH), (&fixture, "org.kick.test.memory")], 0.5, MIB)?;
    std::env::set_var("OSCAIRN_AUDIO_CORES", "1");
    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 0.7, ..Budget::default() })?;
    let first = s.add("first", &fixture, "org.kick.test.memory")?;
    s.commit()?;
    let why = refusal(s.add("second", &fixture, SYNTH), "a plugin past the budget")?;
    assert!(why.starts_with("adding second: the Performance ") && why.contains("audio time"), "{why}");
    let why = refusal(s.add_effect_context("context", first), "an effect context past the budget")?;
    assert!(why.starts_with("adding context: the Performance "), "{why}");
    let why = refusal(s.add("", &fixture, SYNTH), "one with no name")?;
    assert!(why.starts_with("adding ") && !why.starts_with("adding :"), "is named by its plugin: {why}");
    assert_eq!(names(&s), ["first"], "none of them stays");
    s.set_budget(Budget { cpu: 4.0, ..Budget::default() })?;
    s.add("second", &fixture, SYNTH)?;
    s.add_effect_context("context", first)?;
    Ok(())
}

/// Figures too few to be sure of open a Performance, with a notice; nothing is added past the budget by them.
#[test]
fn uncertain_figures_add_nothing_past_the_budget() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("admission-uncertain")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    let (_, seat) = part(&mut s, "synth", &fixture, SYNTH)?;
    blocks(&mut s, FRAMES, 2)?;
    let (saved, sound) = (home.path("saved"), s.save_part_as_sound(seat, "Lead", false)?.id);
    s.save_performance(&saved)?;

    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 0.0001, ..Budget::default() })?;
    let e = s.estimate(&saved)?;
    assert!(e.fits && e.uncertain, "not measured yet: {e:?}");
    let why = refusal(s.add("synth", &fixture, SYNTH), "a plugin")?;
    assert!(why.starts_with("adding synth: the Performance "), "{why}");
    s.commit()?;
    let why = refusal(s.import_performance(&saved, &[], &[]), "an import")?;
    assert!(why.contains("adding synth: the Performance "), "{why}");
    let seat = s.add_part("Seat", PartInput::default(), None)?;
    s.commit()?;
    let why = refusal(s.load_sound(seat, &sound), "a Sound")?;
    assert!(why.contains("adding synth: the Performance "), "{why}");
    assert!(names(&s).is_empty() && s.parts().len() == 1, "none of them stays: {:?}", names(&s));
    s.load_performance(&saved, false)?;
    assert_eq!(names(&s), ["synth"], "a Performance opens on them");
    Ok(())
}

/// Parts saved apart that fit the memory only sharing an instance open sharing one, and the player is told (RFC 0045).
#[test]
fn parts_share_where_only_so_they_fit() -> Res {
    let Some([synth]) = fixtures(["OSCAIRN_TEST_PLUGIN"]) else { return Ok(()) };
    let home = Home::new("admission-sharing")?;
    place("", 0);
    std::env::set_var("OSCAIRN_SHARING", "cpu");
    let saved = home.path("saved");
    let mut s = session(FRAMES)?;
    for i in 0..3 {
        part(&mut s, &format!("synth {i}"), &synth, "")?;
    }
    s.save_performance(&saved)?;
    measured(&home, &[(&synth, "")], 0.01, 100 * MIB)?;
    for (memory, instances) in [(400, 3), (150, 1)] {
        let mut s = session(FRAMES)?;
        s.set_budget(Budget { cpu: 64.0, memory: memory * MIB, ..Budget::default() })?;
        s.load_performance(&saved, false)?;
        let playing = s.engine_timing(false).instances.iter().filter(|i| i.in_use).count();
        let notices = s.session_status().notices;
        assert_eq!((playing, notices.iter().any(|n| n.starts_with("Opened with "))), (instances, instances == 1), "in {memory} MiB: {notices:?}");
    }
    Ok(())
}

/// In the engine's process nothing else measures a plugin: what the process grew by as it loaded is its memory.
#[test]
fn a_plugin_in_the_engine_is_measured_by_what_it_loaded() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("admission-loaded")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 4.0, ..Budget::default() })?;
    fixture_env("KICK_FIXTURE_MEMORY_EXTRA_MB", Some("96")); // beside the few MiB it declares
    s.add("memory", &fixture, "org.kick.test.memory")?;
    fixture_env("KICK_FIXTURE_MEMORY_EXTRA_MB", None);
    s.commit()?;
    let held = |s: &mut Rig| s.estimate("").is_ok_and(|e| e.memory >= 90 * MIB);
    assert!(until(&mut s, FRAMES, Duration::from_secs(10), held)?, "measured: {:?}", s.estimate("")?.plugins);
    Ok(())
}

/// The worker program's code, which every worker shares, is set aside once beside the plugins (Linux; elsewhere a
/// process's figure leaves it out, and so does this).
#[test]
fn a_workers_code_is_set_aside() -> Res {
    let Some([worker]) = fixtures(["OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("admission-code")?;
    place("", 0);
    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 1.0, device: 1 << 40, ..Budget::default() })?;
    let alone = s.memory_state().reserved;
    place(&worker, 0);
    let code = s.memory_state().reserved - alone;
    place("", 0);
    if cfg!(target_os = "linux") {
        assert!(code > 0 && code < 256 * MIB, "the worker's code: {code} bytes");
    } else {
        assert_eq!(code, 0);
    }
    Ok(())
}

#[cfg(unix)]
fn pid(s: &Rig, node: u32) -> Res<Vec<i64>> {
    Ok(s.graph().node(node).ok_or("no node")?.host.workers().iter().map(|w| w.worker_pid()).collect())
}
/// The plugin hosts place by what each plugin cost when last measured, before its instances play.
#[cfg(unix)]
#[test]
fn plugin_hosts_place_by_the_measured_cost() -> Res {
    let Some([synth, fixture, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("admission-costs")?;
    // What it cost once it has played, with nothing saved.
    place(&worker, 2);
    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 64.0, ..Budget::default() })?;
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000");
    fixture_env("KICK_FIXTURE_WORK_US", Some("1000")); // of a block's 2667
    let (costly, _) = part(&mut s, "costly", &fixture, "org.kick.test.midi")?;
    fixture_env("KICK_FIXTURE_WORK_US", None);
    blocks(&mut s, FRAMES, 1500)?;
    let costly = pid(&s, costly)?;
    let mut hosts = Vec::new();
    for name in ["a", "b", "c"] {
        let node = s.add(name, &fixture, "org.kick.test.effect")?;
        hosts.push(pid(&s, node)?);
    }
    assert!(hosts.iter().all(|p| p != &costly), "the costly one, measured here, has a host to itself: {costly:?} beside {hosts:?}");
    drop(s);

    // And as last saved, before it plays.
    std::fs::remove_file(home.0.join("home/measurements.json")).map_err(|e| e.to_string())?;
    place("", 0);
    measured(&home, &[(&fixture, SYNTH)], 0.9, MIB)?;
    place(&worker, 2);
    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 64.0, ..Budget::default() })?;
    s.forget_measurements(); // reads what is saved
    let mut pids = Vec::new();
    for (name, plugin, id) in [("costly", &fixture, SYNTH), ("a", &synth, ""), ("b", &synth, ""), ("c", &synth, "")] {
        let node = s.add(name, plugin, id)?;
        pids.push(pid(&s, node)?);
    }
    s.commit()?;
    let [first, rest @ ..] = pids.as_slice() else { return Err("four plugins".into()) };
    assert!(rest.iter().all(|p| p != first && Some(p) == rest.first()), "the costly one has a host to itself: {pids:?}");
    drop(s);

    place("", 0);
    Ok(())
}

/// A plugin given up on is not kept for a Performance to take over.
#[cfg(unix)]
#[test]
fn a_failed_plugin_is_not_kept_warm() -> Res {
    let Some([crash, normal, worker]) = fixtures(["OSCAIRN_TEST_CRASH", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("admission-warm")?;
    let [crash, normal] = bundle(&home, [crash, normal])?;
    place(&worker, 0);
    let save = |name: &str, plugin: &str| -> Res<String> {
        let mut s = session(FRAMES)?;
        part(&mut s, name, plugin, "org.kick.test.midi")?;
        s.save_performance(&home.path(name))?; // before it plays
        Ok(home.path(name))
    };
    let empty = home.path("empty");
    session(FRAMES)?.save_performance(&empty)?;
    for (name, plugin, kept) in [("healthy", &normal, 1), ("crashing", &crash, 0)] {
        let file = save(name, plugin)?;
        let mut s = session(FRAMES)?;
        s.load_performance(&file, false)?;
        if kept == 0 {
            assert!(until(&mut s, FRAMES, Duration::from_secs(20), |s| failures(s).contains("not restarted"))?, "it crashes: {}", failures(&s));
        }
        blocks(&mut s, FRAMES, 4)?;
        s.load_performance(&empty, false)?;
        assert!(until(&mut s, FRAMES, Duration::from_secs(60), |s| s.leaving().is_empty())?, "rung out");
        assert_eq!(s.engine_timing(false).instances.iter().filter(|i| !i.in_use).count(), kept, "{name}");
    }
    place("", 0);
    Ok(())
}

/// A sound whose figure is far from the plugin's others is its own (parts.cpp's outlierSound): a Performance's state tied to the
/// measurement of its key, the plugin's ordinary sounds opened at their median without the "may not fit" notice, the loud one still
/// getting it, and an outlier unused for four weeks worn off.
#[test]
fn an_outlier_sound_keeps_its_own_figure_until_it_wears_off() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_MEMORY"]) else { return Ok(()) };
    let home = Home::new("admission-outlier")?;
    place("", 0);
    let memory = "org.kick.test.memory";
    let (ordinary, loud) = (home.path("outlier-ordinary"), home.path("outlier-loud"));
    {
        let mut s = session(FRAMES)?;
        for i in 0..3 {
            let (_, _) = part(&mut s, &format!("m{i}"), &fixture, memory)?;
        }
        s.save_performance(&ordinary)?;
    }
    {
        let mut s = session(FRAMES)?;
        let (node, _) = part(&mut s, "loud", &fixture, memory)?;
        s.set_parameter(node, 7, 0.75)?;
        blocks(&mut s, FRAMES, 4)?;
        s.save_performance(&loud)?;
    }
    {
        let mut s = session(FRAMES)?;
        s.set_budget(Budget { cpu: 0.9, ..Budget::default() })?;
        s.load_performance(&loud, false)?;
        blocks(&mut s, FRAMES, 400)?;
    } // saves what it measured
    let file = home.0.join("home/measurements.json");
    let doc = std::fs::read(&file).ok().and_then(|text| json::parse(&text)).ok_or("no measurements saved")?;
    let Some(Value::Object(states)) = doc.member("states") else { return Err("no states saved".into()) };
    let (state, tied) = match states.iter().map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>().as_slice() {
        [(k, Value::String(v))] => (k.clone(), v.clone()),
        other => return Err(format!("the loud Performance's state tied to its key: {other:?}")),
    };
    assert!(tied.ends_with(&format!("#{}", 13 * MIB)), "the loud sound's key names its 13 MiB: {tied}");
    let build = tied.rsplit_once('#').map(|(b, _)| format!("{b}#")).ok_or("no build in the key")?;
    let today = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs() / 86400; // days since the epoch
    let write = |outlier_day: u64| -> Res {
        let record = |key: &str, cpu: f64, day: u64| {
            format!(r#"{}:{{"cpu":{cpu},"rest":0.01,"voice":0,"voices":0,"memory":{},"samples":100000,"day":{day}}}"#, json::quote(key), 10 * MIB)
        };
        let plugins = [
            record(&format!("{build}{}", 5 * MIB), 0.02, today),
            record(&format!("{build}{}", 7 * MIB), 0.025, today),
            record(&format!("{build}{}", 9 * MIB), 0.03, today),
            record(&tied, 0.51, outlier_day),
        ];
        std::fs::write(&file, format!(r#"{{"version":6,"plugins":{{{}}},"states":{{{}:{}}}}}"#, plugins.join(","), json::quote(&state), json::quote(&tied))).map_err(|e| e.to_string())
    };
    let opened = |performance: &str| -> Res<(oscairn_control::session::Estimate, String)> {
        let mut s = session(FRAMES)?;
        s.set_budget(Budget { cpu: 0.3, ..Budget::default() })?;
        let e = s.estimate(performance)?;
        s.load_performance(performance, false)?;
        let said = s.session_status().notices.concat();
        Ok((e, said))
    };
    write(today)?;
    let (e, said) = opened(&ordinary)?;
    assert!(e.fits && !e.uncertain && e.longest < 0.1 && !said.contains("may not fit"), "ordinary parts of the plugin open without the notice, at its sounds' median: {} {said}", e.longest);
    let (e, said) = opened(&loud)?;
    assert!(e.uncertain && e.longest > 0.5 && said.contains("may not fit"), "the outlier's own sound still gets it: {} {said}", e.longest);
    write(today - 28)?;
    let (e, said) = opened(&loud)?;
    assert!(!e.uncertain && e.longest < 0.1 && !said.contains("may not fit"), "unused four weeks, its busiest figure has worn off: {} {said}", e.longest);
    Ok(())
}

/// admission.cpp: a chain whose busiest figures and rest are both past the budget is refused, naming its costliest part (a chain
/// whose rest fits opens, said, in admission.txt).
#[test]
fn a_chain_past_the_budget_at_rest_is_refused() -> Res {
    let Some([fixture]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let home = Home::new("admission-rest")?;
    place("", 0);
    const EFFECT: &str = "org.kick.test.effect";
    measured(&home, &[(&fixture, EFFECT)], 0.4, MIB)?; // 40 % of a block, at rest too
    let saved = home.path("chained");
    let mut s = session(FRAMES)?;
    let seat = s.add_part("Two", PartInput::default(), None)?;
    for (i, name) in ["first", "second"].into_iter().enumerate() {
        let node = s.add(name, &fixture, EFFECT)?;
        s.insert_into_part(seat, i as u32, node, ChainPlace::default())?;
    }
    s.commit()?;
    s.save_performance(&saved)?;
    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 0.75, ..Budget::default() })?;
    let why = refusal(s.load_performance(&saved, false), "a chain of two at 40 % each, at rest too, against 75 %")?;
    assert!(why.contains("costliest part") && why.contains("needs 80% of the audio time"), "{why}");
    Ok(())
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_sound_memory.cpp on the Rust Session (RFC 0025): a worker's memory limit follows the sounds its plugin prepares
//! after activating, each at the bytes it declares, so an instance that fills with sounds is not stopped at the limit its
//! activation set. A sound that does not fit the memory room is refused before the plugin allocates, and its worker plays
//! on; a plugin holding more per sound than it declares is still stopped. The fixture holds 16 MiB a sound.
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::session::{Budget, GRAPH_OUTPUT};
use oscairn_engine_core::pool::Host;
use std::sync::Arc;
use std::time::Duration;

const MIB: u64 = 1 << 20;

/// A Session of one growing synth, and its host.
fn growing(path: &str) -> Res<(Rig, Arc<Host>)> {
    let mut s = session(FRAMES)?;
    let n = s.add("synth", path, "")?;
    s.connect_audio(n, GRAPH_OUTPUT)?;
    s.commit()?;
    let host = s.graph().node(n).map(|x| x.host.clone()).ok_or("no host")?;
    Ok((s, host))
}
fn prepare(h: &Host, name: &str) -> Res<u32> {
    h.prepare_sound(name, &[], "", "", "", "", "").map_err(|f| f.message)
}
/// Blocks for a while, so the supervisor samples the worker's memory; its failure, if any.
fn play(s: &mut Rig) -> Res<String> {
    until(s, FRAMES, Duration::from_millis(300), |s| !failures(s).is_empty())?;
    Ok(failures(s))
}

#[test]
#[cfg_attr(feature = "sanitized", ignore = "a sanitizer's own memory counts against the worker's limit")]
fn a_workers_limit_follows_its_sounds() -> Res {
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_GROWING", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("sound-memory")?;
    place(&worker, 0);
    let (mut s, h) = growing(&synth)?;
    for i in 0..7 {
        prepare(&h, &format!("Sound {i}")).map_err(|e| format!("sound {i}, which it declares, is prepared: {e}"))?;
    }
    assert_eq!(play(&mut s)?, "", "seven sounds beside the Default, 112 MiB, where activating set the limit for 17");

    // Six sounds, 96 MiB: prepared beside the Default, refused beside it with 40 MiB left.
    let six = home.path("six");
    place("", 0);
    {
        let (_s, h) = growing(&synth)?; // in this process, without a limit
        for i in 0..5 {
            prepare(&h, &format!("Sound {i}"))?;
        }
        h.save_snapshot(&six).map_err(|f| f.message)?;
    }
    place(&worker, 0);
    let (mut s, h) = growing(&synth)?;
    h.prepare_snapshot(&six).map_err(|f| format!("a snapshot's six sounds are prepared: {}", f.message))?;
    assert_eq!((h.sound_contexts().len(), play(&mut s)?.as_str()), (7, ""), "beside the Default in a worker");
    let (mut s, h) = growing(&synth)?;
    h.set_memory_room(40 * MIB);
    let why = h.prepare_snapshot(&six).err().map(|f| f.message).unwrap_or_default();
    assert!(why.contains("96 MiB of memory where 40 MiB is left"), "a snapshot whose sounds do not fit the room is refused: {why}");
    assert_eq!((h.sound_contexts().len(), play(&mut s)?.as_str()), (1, ""), "its sounds are discarded and its worker plays on");

    let (mut s, h) = growing(&synth)?;
    h.set_memory_room(8 * MIB);
    let why = prepare(&h, "Too big").err().unwrap_or_default();
    assert!(why.contains("16 MiB of memory where 8 MiB is left"), "a sound past the memory room is refused: {why}");
    assert_eq!((h.sound_contexts().len(), play(&mut s)?.as_str()), (1, ""), "before it is prepared, and its worker plays on");
    h.set_memory_room(20 * MIB);
    prepare(&h, "Fits").map_err(|e| format!("one that fits is prepared: {e}"))?;
    assert_eq!(h.sound_contexts().len(), 2);

    // 100 MiB more per sound than it declares.
    std::env::set_var("OSCAIRN_GROWING_SYNTH_EXTRA_MB", "100");
    let (mut s, h) = growing(&synth)?;
    for _ in 0..2 {
        let _ = prepare(&h, "Liar"); // its worker may be stopped meanwhile
    }
    let stopped = until(&mut s, FRAMES, Duration::from_secs(5), |s| !failures(s).is_empty())?;
    std::env::remove_var("OSCAIRN_GROWING_SYNTH_EXTRA_MB");
    let why = failures(&s);
    // In its own cgroup the kernel may stop it first, under the request: a lost connection until the supervisor has reaped it (#824).
    let by_the_kernel = std::env::var_os("OSCAIRN_CGROUP").is_some() && ["Plugin worker crashed (signal 9)", "Plugin worker connection lost"].iter().any(|w| why.contains(w));
    assert!(stopped && (why.contains("Plugin used too much memory") || by_the_kernel), "a plugin holding more per sound than it declares is stopped: {why}");
    Ok(())
}

#[test]
#[cfg_attr(feature = "sanitized", ignore = "a sanitizer's own memory counts against the worker's limit")]
fn eight_parts_share_one_worker() -> Res {
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_GROWING", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("sound-memory-shared")?;
    place(&worker, 0);
    let (mut s, _) = growing(&synth)?;
    let first = node(&s, "synth")?;
    for i in 2..=8 {
        share(&mut s, &format!("Part {i}"), first)?;
    }
    s.commit()?;
    assert_eq!(play(&mut s)?, "", "eight parts share one instance in a worker");
    let most = s.session_status().workers.iter().map(|w| w.memory).max().unwrap_or(0);
    assert!(most >= 128 * MIB, "their eight sounds in one worker: {} MiB", most / MIB);
    Ok(())
}

/// With an 80 MiB budget, parts share the instance until the next sound's 16 MiB do not fit.
#[test]
#[cfg_attr(feature = "sanitized", ignore = "a sanitizer's own memory counts against the worker's limit")]
fn parts_share_an_instance_up_to_the_budget() -> Res {
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_GROWING", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("sound-memory-budget")?;
    place(&worker, 0);
    let (mut s, _) = growing(&synth)?;
    let first = node(&s, "synth")?;
    s.set_budget(Budget { cpu: 0.9, memory: 80 * MIB, ..Budget::default() })?;
    let (mut shared, mut why) = (0, String::new());
    for i in 2..=8 {
        match share(&mut s, &format!("Part {i}"), first) {
            Ok(_) => shared += 1,
            Err(e) => {
                why = e;
                break;
            }
        }
    }
    s.commit()?;
    assert!((1..7).contains(&shared) && why.contains("Plugin needs 16 MiB of memory where"), "a part past the memory budget does not share the instance, after {shared}: {why}");
    assert_eq!(play(&mut s)?, "", "and the instance plays on");
    Ok(())
}

/// A plugin or an effect context declaring more than the budget leaves is refused before it activates.
#[test]
fn what_is_added_is_held_to_the_budget() -> Res {
    let Some([synth, effect]) = fixtures(["OSCAIRN_TEST_GROWING", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("sound-memory-added")?;
    fixture_env("KICK_FIXTURE_MEMORY_CONTEXTS", Some("1"));
    place("", 0);
    let (mut s, _) = growing(&synth)?;
    let source = s.add("effect", &effect, "org.kick.test.memory")?;
    s.commit()?;
    s.set_budget(Budget { cpu: 0.9, memory: MIB, ..Budget::default() })?;
    let plugin = s.add("second", &synth, "").err().unwrap_or_default();
    assert!(plugin.contains("of memory where 0 MiB is left"), "a plugin: {plugin}");
    let context = s.add_effect_context("context", source).err().unwrap_or_default();
    assert!(context.contains("of memory where 0 MiB is left"), "an effect context: {context}");
    s.set_budget(Budget::default())?;
    s.add("second", &synth, "")?;
    s.add_effect_context("context", source)?;
    Ok(())
}

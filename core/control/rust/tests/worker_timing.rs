// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_timing.cpp and worker_bench.cpp on the Rust Session: RFC 0045's timing report, engine.timing, tells a worker's
//! scheduling from its work. One stalled block is silenced after the allowance, the blocks after it are not handed over
//! while the worker is still busy, none is followed by a panic, and then blocks are handed over again; the worst block's CPU
//! time says whether a stall slept or computed. An instrument two parts share is in it once, naming both; the events handed
//! to a plugin are counted; and a Performance of ten workers, played as a device's callback plays it, is timed whole.
//! Its own test binary: the environment and the placement policy are the process's.
mod common;
use common::*;
use oscairn_control::session::timing::{Histogram, Snapshot};
use oscairn_control::session::{Budget, ChainPlace, InputKind, NoteZone, PartInput, WorkerTimingReport, GRAPH_OUTPUT};
use oscairn_control::JsonRpc;
use oscairn_engine_core::Event;
use std::time::Duration;

const EFFECT: &str = "org.kick.test.effect";
const MS: i64 = 1_000_000;

fn count(s: &Snapshot) -> u64 {
    s.steady.count() + s.startup.count()
}
/// The window with the longest block, for its CPU time and when it was.
fn worst(s: &Snapshot) -> &Histogram {
    if s.startup.max_ns > s.steady.max_ns {
        &s.startup
    } else {
        &s.steady
    }
}
/// The one worker in engine.timing.
fn only(s: &mut Rig, reset: bool) -> Res<WorkerTimingReport> {
    let mut workers = s.engine_timing(reset).workers;
    match (workers.pop(), workers.len()) {
        (Some(w), 0) => Ok(w),
        (_, more) => Err(format!("one worker in engine.timing, not {}", more + 1)),
    }
}
/// A worker's `effect` whose 30th block stalls as `stall` says, heard. An effect is handed over and taken apart, as a plugin
/// with sound contexts is.
fn stalling(fixture: &str, stall: &str) -> Res<Rig> {
    std::env::set_var("KICK_FIXTURE_STALL", stall);
    let mut s = session(FRAMES)?;
    let n = s.add("Stalling", fixture, EFFECT)?;
    s.connect_audio(n, GRAPH_OUTPUT)?;
    s.commit()?;
    std::env::remove_var("KICK_FIXTURE_STALL");
    Ok(s)
}
/// Blocks a millisecond apart.
fn play(s: &mut Rig, count: usize) -> Res {
    for _ in 0..count {
        block(s, FRAMES)?;
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn a_stall_is_told_from_work() -> Res {
    let Some([fixture, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("timing-stall")?;
    place(&worker, 0);
    let timing = !relaxed();
    // Far from a busy machine's noise: a 10 ms allowance and a 100 ms stall (under the 250 ms hang limit), touching 4 MiB.
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "10000");
    for spin in ["", "300"] {
        std::env::set_var("OSCAIRN_WORKER_SPIN_US", spin); // the engine spins for each result, the worker for its next block
        let mut s = stalling(&fixture, "30:100000:4096")?;
        play(&mut s, 10)?;
        s.engine_timing(true);
        play(&mut s, 200)?; // the stall, its busy blocks while it lasts, and blocks handed over again after it
        let w = only(&mut s, false)?;
        let (round_trip, run) = (worst(&w.round_trip).max_ns, *worst(&w.run));
        eprintln!("spin {spin:?}: silent {}, busy {}, late {}; round trip {} us, run {} us, cpu {} us", w.silent, w.busy, w.late, round_trip / 1000, run.max_ns / 1000, run.max_cpu_ns / 1000);
        assert_eq!(w.miss_panics, 0, "no block not rendered is followed by a panic");
        assert!(worst(&w.cpu).max_ns > 0, "the audio thread's CPU time is measured");
        assert!(run.max_at > 0, "the worst block's time in the window");
        // The window's last block may have been given up on, its wake and run not yet recorded.
        assert!(count(&w.wake) == count(&w.run) && count(&w.round_trip) - count(&w.run) <= 1, "wake and run once for each block handed: {} of {}", count(&w.run), count(&w.round_trip));
        if cfg!(target_os = "linux") {
            assert!(w.minor_faults + w.major_faults >= 2, "the audio thread's page faults, 4 MiB first touched"); // one a 2 MiB page at least
        }
        if timing {
            assert!(w.busy >= 10 && (w.busy + 1..=w.busy + 3).contains(&w.silent), "the stalled block is waited for, the rest of the stall's are not handed: silent {}, busy {}", w.silent, w.busy);
            assert!((10 * MS..100 * MS).contains(&round_trip), "the longest round trip is the wait for the stalled block, no longer: {round_trip}");
            assert!(worst(&w.collect).max_ns < round_trip, "the engine came for it before it gave up on it");
            assert!(run.max_ns >= 100 * MS && run.max_cpu_ns < run.max_ns / 5, "a stall that sleeps: its CPU time is far below its run");
        }
        let reply = ask(&mut JsonRpc::new(), &mut s, "engine.timing", r#"{"reset":true}"#);
        for field in ["collect", "wake", "run", "busy", "missPanics", "minorFaults", "majorFaults", "cpu", "involuntarySwitches", "maxCpu", "called", "rested", "asleep"] {
            assert!(reply.contains(&format!("\"{field}\":")), "engine.timing gives each worker's {field}: {reply}");
        }
        play(&mut s, 5)?;
        let after = only(&mut s, false)?;
        assert_eq!((after.busy, after.miss_panics, after.silent), (0, 0, 0), "counted from the reset");
        if cfg!(target_os = "linux") {
            assert!(after.minor_faults + after.major_faults < w.minor_faults + w.major_faults, "page faults counted from the reset"); // as the C++, Linux only
        }

        let mut s = stalling(&fixture, "30:50000:0:1")?;
        play(&mut s, 120)?;
        let run = *worst(&only(&mut s, false)?.run);
        assert!(!timing || (run.max_ns >= 50 * MS && run.max_cpu_ns >= run.max_ns / 2 && run.max_cpu_ns <= run.max_ns + MS), "a stall that computes: its CPU time is close to its run: {run:?}");
    }
    std::env::remove_var("OSCAIRN_WORKER_SPIN_US");
    Ok(())
}

#[test]
fn a_shared_instrument_is_timed_once() -> Res {
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("timing-shared")?;
    place(&worker, 0);
    std::env::set_var("OSCAIRN_WORKER_BUDGET_US", "50000");
    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 0.9, ..Budget::default() })?; // the shared budget's lanes, which the load guard line gives
    let lead = s.add("Lead", &synth, "")?;
    let alpha = s.add_part("Alpha", PartInput::default(), None)?;
    s.insert_into_part(alpha, 0, lead, ChainPlace::default())?;
    s.commit()?;
    let pad = share(&mut s, "Pad", lead)?;
    let beta = s.add_part("Beta", PartInput::default(), None)?;
    s.insert_into_part(beta, 0, pad, ChainPlace::default())?;
    s.commit()?;
    blocks(&mut s, FRAMES, 40)?;
    let w = only(&mut s, false)?;
    assert!(w.node == lead && w.parts == ["Alpha", "Beta"], "under its first node, naming both parts it plays for: {} {:?}", w.node, w.parts);
    assert!(count(&w.round_trip) > 0 && count(&w.wake) > 0 && count(&w.cpu) > 0 && w.allowance > 0.0, "with its round trips and their parts");
    assert!(w.guard.limit > 0.0 && w.guard.took > 0.0, "and the instance's load guard: {:?}", w.guard);
    let instances = s.engine_timing(false).instances;
    assert!(matches!(instances.as_slice(), [i] if i.nodes == ["Lead", "Pad"] && i.parts == ["Alpha", "Beta"]), "one instance, both nodes: {instances:?}");
    let reply = ask(&mut JsonRpc::new(), &mut s, "engine.timing", "{}");
    assert!(reply.contains(r#""parts":["Alpha","Beta"]"#), "engine.timing gives the parts: {reply}");
    Ok(())
}

/// Two Basic Synth parts get an instance and a worker each, unless sharing is asked for (RFC 0045).
#[test]
fn sharing_follows_its_setting() -> Res {
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("timing-sharing")?;
    place(&worker, 0);
    for (bias, expected) in [("", 2), ("cpu", 2), ("memory", 1)] {
        std::env::set_var("OSCAIRN_SHARING", bias);
        let mut s = session(FRAMES)?;
        for name in ["A", "B"] {
            let part = s.add_part(name, PartInput::default(), None)?;
            let n = s.add(&format!("Synth {name}"), &synth, "")?;
            s.insert_into_part(part, 0, n, ChainPlace::default())?;
            s.commit()?;
        }
        blocks(&mut s, FRAMES, 10)?;
        assert_eq!(s.engine_timing(false).workers.len(), expected, "OSCAIRN_SHARING={bias}");
    }
    std::env::remove_var("OSCAIRN_SHARING");
    Ok(())
}

/// The events handed to a plugin: in all and the most in a block, from the last reset. An idle part is handed none.
#[test]
fn events_handed_are_counted() -> Res {
    let Some([synth, worker]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("timing-events")?;
    place(&worker, 0);
    let mut s = session(FRAMES)?;
    let keys = s.add_part("Keys", PartInput { zones: vec![NoteZone::default()], ..PartInput::default() }, None)?;
    let n = s.add("Synth", &synth, "")?;
    s.insert_into_part(keys, 0, n, ChainPlace::default())?;
    s.commit()?;
    blocks(&mut s, FRAMES, 40)?;
    s.engine_timing(true);
    blocks(&mut s, FRAMES, 20)?;
    let quiet = only(&mut s, true)?;
    assert_eq!((quiet.events, quiet.most_events), (0, 0), "an idle part is handed no events");
    let chord = [60, 64, 67].map(|key| Event::note(true, key, 0.8, 0, 0, 0));
    let (mut l, mut r) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
    s.audio.process_with(&[], &[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, &chord, &[], &[]);
    blocks(&mut s, FRAMES, 20)?;
    let played = only(&mut s, false)?;
    assert_eq!((played.events, played.most_events), (3, 3), "three notes in one block are three events, in that block alone");
    let reply = ask(&mut JsonRpc::new(), &mut s, "engine.timing", r#"{"reset":true}"#);
    assert!(reply.contains(r#""events":3,"mostEvents":3"#), "engine.timing gives them: {reply}");
    blocks(&mut s, FRAMES, 20)?;
    let later = only(&mut s, false)?;
    assert_eq!((later.events, later.most_events), (0, 0), "counted from the reset");
    Ok(())
}

/// worker_bench.cpp's check: six parts, the last through an insert, each sending to three effect buses, every plugin in its
/// own worker, played with a callback's deadline: each plays in a worker and is timed, and so is the callback.
#[cfg(unix)] // steady_now
#[test]
fn every_worker_of_a_performance_is_timed() -> Res {
    let Some([fixture, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("timing-bench")?;
    place(&worker, 0);
    let mut s = session(FRAMES)?;
    s.set_budget(Budget { cpu: 0.75, ..Budget::default() })?;
    let put = |s: &mut Rig, part: u32, at: u32, name: String| -> Res {
        let n = s.add(&name, &fixture, EFFECT)?;
        s.insert_into_part(part, at, n, ChainPlace::default())
    };
    let mut buses = Vec::new();
    for b in 1..=3 {
        buses.push(s.add_part(&format!("Bus {b}"), PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?);
        put(&mut s, *buses.last().ok_or("no bus")?, 0, format!("Send effect {b}"))?;
    }
    for p in 1..=6 {
        let part = s.add_part(&format!("Part {p}"), PartInput::default(), None)?;
        put(&mut s, part, 0, format!("Instrument {p}"))?;
        if p == 6 {
            put(&mut s, part, 1, "Insert".into())?;
        }
        for &bus in &buses {
            s.set_send(part, bus, Some(0.2))?;
        }
    }
    s.commit()?;
    let period = 1_000_000_000 * FRAMES as i64 / 48000;
    s.engine_timing(true);
    for _ in 0..200 {
        let start = steady_now();
        s.audio.set_callback_deadline(start + period * 85 / 100);
        block(&mut s, FRAMES)?;
        std::thread::sleep(Duration::from_millis(1));
    }
    let t = s.engine_timing(false);
    assert_eq!(t.workers.len(), 10, "every plugin played in a worker of its own");
    assert!(t.workers.iter().all(|w| count(&w.round_trip) > 0 && count(&w.run) > 0), "and was timed");
    assert_eq!(count(&t.callback), 200, "with every callback");
    Ok(())
}

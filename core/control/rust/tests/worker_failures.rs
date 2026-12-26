// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_failures.cpp on the Rust engine's Graph (RFC 0010 steps 3-4 and 6): a plugin in a worker that crashes, hangs or exceeds its
//! memory limit (128 MB here) stops only its own node, is restarted, and is given up after repeated failures; one whose every block
//! is late but finished is no failure (RFC 0045 step 5): silenced, never restarted. A normal
//! instrument plays next to it in the same graph, paced in real time; its sound must be identical to the same instrument playing
//! alone, every block must finish within the block's time, and the failure must be detected and named. The healthy instrument's
//! worker reports the CPU time it used. Timed: run alone by control-rust-timing; where CI says so, only the states are claimed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::Event;
use std::time::{Duration, Instant};

const RATE: f64 = 48000.0;
const FRAMES: usize = 128;

/// Involuntary context switches of this process so far: the machine taking the processor from a thread of it.
#[cfg(unix)]
#[allow(unsafe_code)] // libc's getrusage, our own struct
fn switched() -> i64 {
    // SAFETY: a zeroed rusage the call fills.
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    u.ru_nivcsw as i64
}
/// Windows counts no switches for a process: there every late block is counted an overrun.
#[cfg(not(unix))]
fn switched() -> i64 {
    0
}

/// `slow`: `failing` finishes every block late, so it never fails: played for 4 s.
fn run(normal: &str, failing: &str, expected: Option<&str>, slow: bool, timing: bool) -> Res {
    let period = FRAMES as f64 / RATE;
    let mut graph = GraphRig::new(RATE, FRAMES as u32)?;
    let mut alone = GraphRig::new(RATE, FRAMES as u32)?;
    let (a, b, r) = (graph.graph.add(normal, "")?, graph.graph.add(failing, "")?, alone.graph.add(normal, "")?);
    // The failing plugin gets no notes, so it is silent even in a block it does finish.
    for (which, n) in [(0, a), (0, b), (1, r)] {
        let g = if which == 0 { &mut graph } else { &mut alone };
        if n != b {
            g.feed(n, None)?;
        }
        g.wire(n, 0xFFFF_FFFF)?;
    }
    graph.commit()?;
    alone.commit()?;
    let (mut overruns, mut preempted, mut block, mut worst, mut energy, mut same) = (0u32, 0u32, 0u32, 0f64, 0f64, true);
    let start = Instant::now();
    let mut next = start;
    // Real time until the failing plugin has failed through its restarts (each failure takes up to the 250 ms hang limit), at
    // most 3 s; the baseline plays for a second.
    let length = Duration::from_secs(if slow {
        4
    } else if expected.is_some() {
        3
    } else {
        1
    });
    let mut given_up = false;
    while !given_up && start.elapsed() < length {
        if expected.is_some() && block % 40 == 0 {
            given_up = graph.graph.node(b).expect("the node is there").host.failure().contains("not restarted");
        }
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        next += Duration::from_secs_f64(period);
        let mut notes = Vec::new();
        if block % 40 == 0 {
            notes.push(Event::note(true, 60 + (block / 40 % 12) as i16, 0.8, 5, 0, 0));
        }
        if block % 40 == 30 {
            notes.push(Event::note(false, 60 + (block / 40 % 12) as i16, 0.0, 7, 0, 0));
        }
        let switches = switched();
        let t0 = Instant::now();
        let (_, l, rr) = graph.block(FRAMES, &notes);
        let took = t0.elapsed().as_secs_f64();
        graph.graph.service();
        let (_, el, er) = alone.block(FRAMES, &notes);
        alone.graph.service();
        worst = f64::max(worst, took);
        // A block past the period while the machine took the processor from this process is the machine's, not the engine's wait
        // (a slow plugin's block is waited for up to 2.4 ms of the 2.67): counted apart.
        if took > period {
            if switched() != switches {
                preempted += 1;
            } else {
                overruns += 1;
            }
        }
        same = same && l == el && rr == er;
        energy += el.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>();
        block += 1;
    }
    let host = |g: &GraphRig, n: u32| g.graph.node(n).expect("the node is there").host.clone();
    let reason = if expected.is_some() { host(&graph, b).failure() } else { String::new() };
    let name = failing.rsplit('/').next().unwrap_or(failing).to_owned();
    // Without real time the healthy instrument may itself miss blocks; its sound must then match only if it, and the copy playing
    // alone (also in a worker), met every deadline.
    let misses = host(&graph, a).worker_statistics().deadlineMisses + host(&alone, r).worker_statistics().deadlineMisses;
    if timing || misses == 0 {
        assert!(same, "{name}: the other instrument sounds exactly as when playing alone");
    }
    // Blocks past the allowance are told apart: played late or silenced, both among the deadline misses.
    let (healthy, failed) = (host(&graph, a).worker_statistics(), host(&graph, b).worker_statistics());
    assert!((healthy.allowanceMicroseconds - 1e6 * period / 2.0).abs() < 1.0, "{name}: a worker reports its allowance, half the block's period: {}", healthy.allowanceMicroseconds);
    assert!(
        healthy.lateBlocks + healthy.silentBlocks <= healthy.deadlineMisses && failed.lateBlocks + failed.silentBlocks <= failed.deadlineMisses,
        "{name}: late and silent blocks are deadline misses"
    );
    if slow {
        // Past the quarter second of late blocks, and past any grace at its start, that once ended a worker.
        assert!(failed.silentBlocks > 94, "{name}: a plugin taking 2 ms of a 2.67 ms block with a 1.33 ms allowance is silenced: {}", failed.silentBlocks);
        let failure = host(&graph, b).failure();
        assert!(failed.restarts == 0 && failure.is_empty(), "{name}: a worker making progress is never restarted for being slow: {} restarts, \"{failure}\"", failed.restarts);
        assert!(failed.blocks > u64::from(block / 4), "{name}: and goes on finishing blocks: {} of {block}", failed.blocks);
    }
    assert!(energy > 0.0, "{name}: the other instrument made sound");
    if let Some(expected) = expected {
        assert!(reason.contains(expected) && reason.contains("not restarted"), "{name}: failure reported as \"{expected}\" and given up, got \"{reason}\"");
    }
    if timing {
        assert_eq!(overruns, 0, "{name}: {overruns} blocks took longer than the block's time (and {preempted} more while the machine had taken the processor from the process)");
    }
    // The supervisor reads CPU time every 10 ms; a second of playing has been read many times.
    let cpu = host(&graph, a).cpu_seconds();
    assert!(cpu > 0.0 && cpu < 10.0, "{name}: the other instrument's worker reports its CPU time: {cpu} s");
    eprintln!(
        "{name}: {block} blocks, worst {:.0} us of {:.0} us, overruns {overruns} ({preempted} with the machine taking the processor), other instrument's missed blocks {misses}, its CPU time {cpu:.3} s, failure: {reason}",
        worst * 1e6,
        period * 1e6
    );
    Ok(())
}

fn case(failing_env: &str, expected: Option<&str>) -> Res {
    let slow = failing_env == "OSCAIRN_TEST_SLOW";
    let Some([worker, normal]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let failing = if failing_env.is_empty() { normal.clone() } else { std::env::var(failing_env).ok().filter(|p| !p.is_empty()).ok_or_else(|| format!("{failing_env} not set"))? };
    let _home = Home::new("worker-failures")?;
    place(&worker, 0);
    let mut policy = oscairn_engine_core::placement_policy();
    policy.memory_limit = 128 << 20;
    oscairn_engine_core::set_placement_policy(policy);
    realtime(Duration::from_secs_f64(FRAMES as f64 / RATE));
    run(&normal, &failing, expected, slow, !relaxed())
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn two_healthy_instruments_sound_the_same_alone_and_together() -> Res {
    case("", None)
}
#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn a_crashing_plugin_stops_only_its_node() -> Res {
    case("OSCAIRN_TEST_CRASH", Some("crashed"))
}
#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn a_hanging_plugin_stops_only_its_node() -> Res {
    case("OSCAIRN_TEST_HANG", Some("hung"))
}
#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn a_too_slow_plugin_is_silenced_and_never_restarted() -> Res {
    case("OSCAIRN_TEST_SLOW", None)
}
#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn a_plugin_over_its_memory_limit_stops_only_its_node() -> Res {
    case("OSCAIRN_TEST_LEAK", Some("too much memory"))
}

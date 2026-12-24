// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_logs.cpp on the Rust engine's Graph (RFC 0038 steps 1 and 4, #143 and #147): with OSCAIRN_LOG_DIR set, a worker's output is
//! kept in its plugin's own ring. A plugin whose worker prints as fast as it can fills only its own ring, within its size, and the
//! instrument beside it misses no block and sounds the same as alone; a plugin that misses its blocks is named with how many, as the
//! engine's warning; one that crashes is named as the engine's error. Timed: run alone by control-rust-timing; where CI says so,
//! only what is written is claimed. One test: OSCAIRN_LOG_DIR is read once a process, whose stderr is the engine's own output.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]
mod common;
use common::*;
use oscairn_engine_core::Event;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::{Duration, Instant};

/// A ring's lines, the oldest first: it is two files, and a flood soon moves what came first to the older one.
fn lines(file: &Path) -> String {
    [file.with_extension("log.1"), file.to_owned()].iter().map(|f| String::from_utf8_lossy(&std::fs::read(f).unwrap_or_default()).into_owned()).collect()
}

/// The instrument beside `other` for `seconds`, in real time: the blocks it missed, and whether it sounded as alone.
fn play(normal: &str, other: &str, seconds: f64) -> Res<(u64, bool)> {
    let (mut graph, mut alone) = (GraphRig::new(48000.0, FRAMES as u32)?, GraphRig::new(48000.0, FRAMES as u32)?);
    let (a, b, r) = (graph.graph.add(normal, "")?, graph.graph.add(other, "")?, alone.graph.add(normal, "")?);
    graph.feed(a, None)?;
    alone.feed(r, None)?;
    graph.wire(a, u32::MAX)?;
    graph.wire(b, u32::MAX)?;
    alone.wire(r, u32::MAX)?;
    graph.commit()?;
    alone.commit()?;
    let period = Duration::from_secs_f64(FRAMES as f64 / 48000.0);
    let (mut same, mut next) = (true, Instant::now());
    for block in 0..(seconds * 48000.0 / FRAMES as f64) as u32 {
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        next += period;
        let notes = match block % 40 {
            0 => vec![Event::note(true, 60, 0.8, 5, 0, 0)],
            30 => vec![Event::note(false, 60, 0.0, 7, 0, 0)],
            _ => Vec::new(),
        };
        same &= graph.block(FRAMES, &notes) == alone.block(FRAMES, &notes);
    }
    Ok((graph.host(a).statistics().deadline_misses + alone.host(r).statistics().deadline_misses, same))
}

#[test]
#[ignore = "timed: run by control-rust-timing"]
#[allow(unsafe_code)] // libc's dup2, onto this process's stderr
fn a_workers_output_is_its_plugins_ring_and_what_goes_wrong_is_the_engines() -> Res {
    let Some([worker, normal, noisy, slow, crash]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_NOISY", "OSCAIRN_TEST_SLOW", "OSCAIRN_TEST_CRASH"]) else { return Ok(()) };
    let home = Home::new("worker-logs")?;
    place(&worker, 0);
    let (log, said) = (home.0.join("log"), home.0.join("stderr"));
    std::env::set_var("OSCAIRN_LOG_DIR", &log);
    let output = std::fs::File::create(&said).map_err(|e| e.to_string())?;
    // SAFETY: two descriptors of our own; the test's report is on stdout.
    assert_eq!(unsafe { libc::dup2(output.as_raw_fd(), 2) }, 2);
    let said = || std::fs::read_to_string(&said).unwrap_or_default();
    let ring = log.join("worker-org.kick.test.synth.log"); // every fixture's first plugin has this ID

    let (missed, same) = play(&normal, &noisy, 3.0)?;
    let timing = !relaxed();
    assert!(!timing || missed == 0, "noisy: the other instrument missed {missed} blocks");
    assert!(same || !timing && missed > 0, "noisy: the other instrument sounds exactly as alone");
    let noise = lines(&ring);
    assert!(noise.contains("noise noise"), "noisy: its prints are in its plugin's ring");
    assert!(noise.contains(" more lines in a second were dropped"), "noisy: how many lines were dropped is said");
    let size: u64 = [ring.with_extension("log.1"), ring.clone()].iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
    assert!(size <= 64 << 10, "noisy: its ring keeps its size: {size}");
    assert!(!said().contains("noise"), "noisy: none of it is in the engine's own output");

    // Asked for by its ID, even what it says as it loads is in its ring, not in the unnamed worker's.
    std::fs::remove_dir_all(&log).map_err(|e| e.to_string())?;
    GraphRig::new(48000.0, FRAMES as u32)?.graph.add(&noisy, "org.kick.test.synth")?;
    assert!(lines(&ring).contains("noisy loads"), "load: what it says as it loads is in its plugin's ring");

    play(&normal, &slow, 2.0)?;
    let text = said();
    let warned = |l: &str| l.strip_prefix("<4>plugin org.kick.test.synth missed ").and_then(|l| l.strip_suffix(" blocks")).is_some_and(|n| n.parse::<u64>().is_ok_and(|n| n > 0));
    assert!(text.lines().any(warned), "slow: its missed blocks are the engine's warning:\n{text}");

    play(&normal, &crash, 1.0)?;
    let text = said();
    assert!(text.lines().any(|l| l.starts_with("<3>plugin org.kick.test.synth failed: Plugin worker crashed (signal ")), "crash: it is the engine's error:\n{text}");
    assert!(text.contains("not restarted"), "crash: and so is that it was given up");
    Ok(())
}

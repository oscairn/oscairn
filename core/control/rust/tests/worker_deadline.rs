// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_deadline.cpp on the Rust Session (RFC 0045): no wait on a worker extends the audio callback past its deadline. A
//! block that stalls 230 ms within an allowance of 200 is given up at the callback's deadline, and with the extra block the
//! last one is collected only if it is done; without a deadline (a host with no device) the allowance stands. With step 6
//! (OSCAIRN_WORKER_DEADLINE) a chain slower than its allowance plays within the deadline. Then the extra block in real time.
//! Its own test binary: the environment and the placement policy are the process's.
#![cfg(unix)] // steady_now
mod common;
use common::*;
use oscairn_control::session::{ChainPlace, PartInput};
use std::time::{Duration, Instant};

const EFFECT: &str = "org.kick.test.effect";
const PERIOD: Duration = Duration::from_nanos(1_000_000_000 * FRAMES as u64 / 48000);
/// The callback's deadline: the period less realtime.h's mixingReserve.
const DEADLINE: Duration = Duration::from_micros(2267);

fn set(name: &str, value: Option<&str>) {
    match value {
        Some(v) => std::env::set_var(name, v),
        None => std::env::remove_var(name),
    }
}
fn chain(fixture: &str, length: u32) -> Res<Rig> {
    let mut s = session(FRAMES)?;
    let part = s.add_part("Part", PartInput::default(), None)?;
    for at in 0..length {
        let n = s.add(&format!("Effect {at}"), fixture, EFFECT)?;
        s.insert_into_part(part, at, n, ChainPlace::default())?;
    }
    s.commit()?;
    Ok(s)
}
/// One callback, which waits on no worker past `deadline` (none: a host without a device); how long it took.
fn callback(s: &mut Rig, deadline: Option<Duration>) -> Duration {
    let (mut l, mut r) = ([0f32; FRAMES], [0f32; FRAMES]);
    let start = Instant::now();
    s.audio.set_callback_deadline(deadline.map_or(0, |d| steady_now() + d.as_nanos() as i64));
    s.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32);
    start.elapsed()
}

#[derive(Debug)]
struct Run {
    longest: Duration,
    silent: u64,
    late: u64,
}
/// Blocks a millisecond apart.
fn play(fixture: &str, length: u32, count: usize, deadline: Option<Duration>) -> Res<Run> {
    let mut s = chain(fixture, length)?;
    let mut longest = Duration::ZERO;
    for i in 0..count {
        let took = callback(&mut s, deadline);
        if i >= 10 {
            longest = longest.max(took);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let t = s.engine_timing(false);
    Ok(Run { longest, silent: t.workers.iter().map(|w| w.silent).sum(), late: t.workers.iter().map(|w| w.late).sum() })
}

#[test]
fn no_wait_passes_the_callbacks_deadline() -> Res {
    let Some([fixture, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("deadline")?;
    place(&worker, 0);
    set("OSCAIRN_WORKER_BUDGET_US", Some("200000"));
    set("KICK_FIXTURE_STALL", Some("30:230000")); // the 30th block sleeps 230 ms, under the 250 ms hang limit
    let none = play(&fixture, 1, 80, None)?;
    assert!(none.longest >= Duration::from_millis(190), "without a deadline the engine waits the allowance: {none:?}");
    // The deadline and a slack far below the allowance. A machine's stalls only lengthen a block, and waiting the allowance
    // makes every run 200 ms, so the best of three shows the rule even where a busy host stalls one.
    let bound = DEADLINE + Duration::from_millis(90);
    for extra in [None, Some(EFFECT)] {
        set("OSCAIRN_WORKER_EXTRA_BLOCK", extra);
        let mut best = play(&fixture, 1, 80, Some(DEADLINE))?;
        for _ in 0..2 {
            if best.longest >= bound {
                best = play(&fixture, 1, 80, Some(DEADLINE))?;
            }
        }
        eprintln!("extra block {extra:?}: {best:?}");
        assert!(best.longest < bound, "extra block {extra:?}: no block waits past the deadline: {best:?}");
        assert!(best.silent >= 1, "extra block {extra:?}: the stalled block is silenced");
    }
    set("OSCAIRN_WORKER_EXTRA_BLOCK", None);
    set("KICK_FIXTURE_STALL", None);

    // Two workers in a chain, 3 ms of work a block against a 1 ms allowance, a 100 ms deadline.
    set("KICK_FIXTURE_WORK_US", Some("3000"));
    set("OSCAIRN_WORKER_BUDGET_US", Some("1000"));
    let deadline = Some(Duration::from_millis(100));
    let allowance = play(&fixture, 2, 60, deadline)?;
    assert!(allowance.silent + allowance.late >= 20, "the allowance alone misses the slow chain's blocks: {allowance:?}");
    set("OSCAIRN_WORKER_DEADLINE", Some("1"));
    let mut best = play(&fixture, 2, 60, deadline)?;
    for _ in 0..2 {
        if best.silent + best.late > 10 {
            best = play(&fixture, 2, 60, deadline)?;
        }
    }
    set("OSCAIRN_WORKER_DEADLINE", None);
    set("KICK_FIXTURE_WORK_US", None);
    assert!(best.silent + best.late <= 10, "waiting to the deadline, the chain plays: {best:?}");
    Ok(())
}

/// Issue 865: engine.timing's open counts what a change's workers lost since it was published, on the side that lost it.
/// session.status's sums are since each worker loaded, over both sides.
#[test]
fn an_opens_lost_blocks_are_its_own_by_side() -> Res {
    let Some([fixture, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let home = Home::new("open-loss")?;
    place(&worker, 0);
    set("KICK_FIXTURE_WORK_US", Some("3000")); // every block past its allowance
    set("OSCAIRN_WORKER_BUDGET_US", Some("1000"));
    let mut s = chain(&fixture, 1)?;
    let play = |s: &mut Rig| {
        for _ in 0..40 {
            callback(s, None);
            let _ = s.service();
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let read = |s: &mut Rig| {
        let (status, lost) = (s.session_status(), s.engine_timing(false).open.lost);
        (status.late_blocks + status.silent_blocks, lost.map(|l| l.late + l.silent))
    };
    play(&mut s);
    let saved = home.0.join("a").to_string_lossy().into_owned();
    s.save_performance(&saved)?;
    s.load_performance(&saved, false)?; // its plugin loads afresh; the one before rings out, as slow
    set("KICK_FIXTURE_WORK_US", None);
    set("OSCAIRN_WORKER_BUDGET_US", None);
    let (before, lost) = read(&mut s);
    assert!(before >= 10, "the premise: the blocks before the change were lost: {before}");
    assert_eq!(lost, [0, 0], "none of them is the change's");
    assert_eq!(s.leaving().len(), 1, "the premise: the last one's plugin rings out");
    play(&mut s);
    let (all, [incoming, outgoing]) = read(&mut s);
    assert!(incoming >= 10 && outgoing >= 10, "each side's lost blocks since the change: {incoming} and {outgoing}");
    assert!(incoming + outgoing <= all - before, "and only those: {incoming} and {outgoing} of {all}, {before} before");
    Ok(())
}

#[derive(Clone, Debug)]
struct Paced {
    silent: u64,
    busy: u64,
    panics: u64,
    over: u32,
    longest: Duration,
}
/// `count` callbacks a period apart after fifty to start with, the extra block on: the best of three runs, as a busy machine
/// only adds losses and long callbacks. A slow case prefers the runs that lose what it must (`loses`).
fn paced(fixture: &str, count: u32, loses: u64) -> Res<Paced> {
    let mut best: Option<Paced> = None;
    for _ in 0..3 {
        set("OSCAIRN_WORKER_EXTRA_BLOCK", Some(EFFECT));
        let mut s = chain(fixture, 1)?;
        set("OSCAIRN_WORKER_EXTRA_BLOCK", None);
        let (mut over, mut longest) = (0, Duration::ZERO);
        let mut next = Instant::now();
        for i in 0..count + 50 {
            if i == 50 {
                s.engine_timing(true);
                (over, longest) = (0, Duration::ZERO);
            }
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            next += PERIOD;
            let took = callback(&mut s, Some(DEADLINE));
            longest = longest.max(took);
            over += u32::from(took > PERIOD);
        }
        let workers = s.engine_timing(false).workers;
        let sum = |f: fn(&oscairn_control::session::WorkerTimingReport) -> u64| workers.iter().map(f).sum::<u64>();
        let run = Paced { silent: sum(|w| w.silent), busy: sum(|w| w.busy), panics: sum(|w| w.miss_panics), over, longest };
        let key = |p: &Paced| (p.silent < loses, if loses == 0 { p.silent } else { 0 }, p.over, p.panics, p.busy, p.longest);
        if best.as_ref().is_none_or(|b| key(&run) < key(b)) {
            best = Some(run);
        }
    }
    best.ok_or_else(|| "no run".into())
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn the_extra_block_absorbs_a_late_one() -> Res {
    let Some([fixture, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("deadline-paced")?;
    realtime(PERIOD);
    place(&worker, 0);
    let timing = !relaxed();
    set("OSCAIRN_WORKER_BUDGET_US", Some("50000")); // the deadline alone bounds every wait
    set("KICK_FIXTURE_WORK_US", Some("2400"));
    let near = paced(&fixture, 2000, 0)?;
    eprintln!("2.4 ms blocks: {near:?}");
    assert!(!timing || (near.silent == 0 && near.over == 0), "a 2.4 ms block every 2.667 ms is never lost, nor a callback past the period: {near:?}");
    set("KICK_FIXTURE_WORK_US", Some("5500"));
    let slow = paced(&fixture, 400, 360)?;
    eprintln!("5.5 ms blocks: {slow:?}");
    assert!(slow.silent >= 360, "5.5 ms blocks are lost, nearly every one: {slow:?}");
    assert_eq!(slow.panics, 0, "no block not rendered is followed by a panic");
    // A quiet near run is the premise for these: a loaded machine cannot measure them.
    if near.silent == 0 && near.over == 0 && near.panics == 0 {
        assert!(slow.over <= 2 && slow.longest < DEADLINE + Duration::from_micros(1300), "the callback never waits past its deadline: {slow:?}");
    }
    // One long block among 1 ms ones: within the next callback's deadline, past it, and past two periods.
    set("KICK_FIXTURE_WORK_US", Some("1000"));
    for (more, most_lost, busy) in [("3000", 0, 0), ("4000", 1, 0), ("4500", 2, u64::MAX)] {
        set("KICK_FIXTURE_STALL", Some(&format!("300:{more}:0:1")));
        let one = paced(&fixture, 600, 0)?;
        eprintln!("a block {more} us longer: {one:?}");
        assert!(!timing || (one.silent <= most_lost && one.busy <= busy), "a block {more} us longer costs at most {most_lost}: {one:?}");
    }
    set("KICK_FIXTURE_STALL", None);
    set("KICK_FIXTURE_WORK_US", None);
    Ok(())
}

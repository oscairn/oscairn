// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_service.cpp on the Rust worker host: the engine's main thread services each worker at most every service interval (here
//! 20 ms, OSCAIRN_WORKER_SERVICE_MS), a tick makes at most one request, a service only once due and serviced once due; a worker with
//! nothing to say for 25 services is asked every fifth interval until it says something or is asked anything else (a parameter set),
//! then as often as before. Timed, in its own test binary: the interval is read once, and CTest's control-rust-timing runs it alone.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_millis(20);
const QUIET_AFTER: u32 = 25;
const FACTOR: u32 = 5;

#[derive(Default)]
struct Seen {
    services: u32,
    at_interval: u32, // of them due only at the interval
    held_back: u32,   // ticks held back past it
}
struct Ticks {
    last_start: Instant,
    last_end: Instant,
    any: bool,
    answers: u32, // services since the worker was last asked anything else, each answered with nothing
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn a_quiet_worker_is_serviced_less_often() -> Res {
    let Some([effect, worker]) = fixtures(["OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_VERSIONS_WORKER"]) else { return Ok(()) };
    let _home = Home::new("worker-service")?;
    fixture_env("OSCAIRN_WORKER_SERVICE_MS", Some("20"));
    place(&worker, 0);
    let policy = oscairn_engine_core::placement_policy();
    let host = oscairn_engine_core::load_in_worker(&policy, &effect, "org.kick.test.effect", 48000.0, 128, false, 0, None).map_err(|f| f.message)?;
    let relaxed = relaxed();
    // Serviced as the engine's main thread does, a tick every 5 ms. A tick serviced the worker if it made a request. The last
    // service's tick bounds when it was asked: after the tick's start, before its end.
    let mut t = Ticks { last_start: Instant::now(), last_end: Instant::now(), any: false, answers: 0 };
    let mut ticks = |span: Duration, asked: bool| -> Res<Seen> {
        if asked {
            t.answers = 0; // asked something: no longer quiet
        }
        let mut seen = Seen::default();
        let end = Instant::now() + span;
        while Instant::now() < end {
            let before = oscairn_engine_core::worker_requests();
            let start = Instant::now();
            host.service();
            let done = Instant::now();
            let made = oscairn_engine_core::worker_requests() - before;
            if made > 1 {
                return Err(format!("a tick makes at most one request: {made}"));
            }
            let due = if t.answers >= QUIET_AFTER { INTERVAL * FACTOR } else { INTERVAL };
            if made != 0 {
                // Asked no sooner than due after the last service: the most that can have passed between the two asks.
                if t.any && done - t.last_start < due {
                    return Err(format!("a service only once due: {} us after the last, due after {} ms, {} quiet answers", (done - t.last_start).as_micros(), due.as_millis(), t.answers));
                }
                if t.any && done - t.last_start < INTERVAL * FACTOR {
                    seen.at_interval += 1;
                }
                (t.any, t.last_start, t.last_end) = (true, start, done);
                t.answers += 1;
                seen.services += 1;
            } else {
                // Not asked though due: the least that can have passed between the last ask and this tick's.
                if !(t.any && start - t.last_end < due) {
                    return Err(format!("serviced once due: {} us after the last, due after {} ms, {} quiet answers", start.saturating_duration_since(t.last_end).as_micros(), due.as_millis(), t.answers));
                }
                if start - t.last_end >= INTERVAL {
                    seen.held_back += 1;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(seen)
    };
    let first = ticks(Duration::from_millis(400), false)?; // 20 services at the interval
    ticks(Duration::from_millis(400), false)?; // 25 answers in all: quiet from here
    let quiet = ticks(Duration::from_millis(1000), false)?; // one every 100 ms
    eprintln!("services: {} in the first 400 ms ({} sooner than a quiet worker's), {} in a second of quiet ({} ticks held back past the interval)", first.services, first.at_interval, quiet.services, quiet.held_back);
    // Shown, not only allowed: services at the interval at first, then ticks past it held back. A tick comes every 5 ms, so a run
    // without either had ticks late by more than the quiet interval all along: only a stalled machine (relaxed) says so.
    if relaxed && (first.at_interval == 0 || quiet.held_back == 0) {
        eprintln!("not shown: the ticks came too late to show the interval or the quiet one");
    } else {
        assert!(first.at_interval > 0, "serviced at the interval at first");
        assert!(quiet.held_back > 0, "a quiet worker held back past the interval");
    }
    // Asked anything else, it is serviced as often as before.
    let (id, minimum) = host.parameters(|all| all.first().map(|p| (p.id, p.minimum))).ok_or("the effect has no parameter")?;
    assert!(host.set_parameter(id, minimum), "a parameter set");
    let busy = ticks(Duration::from_millis(400), true)?;
    eprintln!("services: {} in the 400 ms after a parameter was set ({} sooner than a quiet worker's)", busy.services, busy.at_interval);
    if !(relaxed && busy.at_interval == 0) {
        assert!(busy.at_interval > 0, "serviced at the interval again once asked something");
    }
    fixture_env("OSCAIRN_WORKER_SERVICE_MS", None);
    Ok(())
}

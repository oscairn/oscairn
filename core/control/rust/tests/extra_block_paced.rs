// SPDX-License-Identifier: AGPL-3.0-or-later
//! extra_block_paced.cpp on the Rust engine's Graph (RFC 0045's extra block in real time), in a graph of ST Final's shape: six
//! instrument parts, the first a note effect (Transpose, the arpeggiator's place) into its instrument into an insert, every part into
//! one bus effect and the output, every plugin in a worker of its own (nine), played a period apart with the callback's deadline set
//! as the device's callback sets it. The instruments' blocks take 1.2 ms, the others' 0.1 ms. With no, one and six instruments on the
//! extra block (and, for one, a single 4.9 ms block): no more callbacks past the period than without the mode, the engine's thread no
//! busier, with six no more ordinary blocks missed, a long block costing at most two, and the output's left and right channels equal
//! throughout, a missed block's fade included. The best of three runs of each, as a busy machine only adds misses. Timed: run alone by
//! control-rust-timing; where CI says so, only the stereo claim is checked.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::Event;
use std::time::{Duration, Instant};

const RATE: f64 = 48000.0;
const FRAMES: usize = 128;
const PARTS: usize = 6;
/// The stalled block is its worker's call 400 (KICK_FIXTURE_STALL, calls numbered from 1: block i of the run is call i + 101);
/// the delayed workers' blocks lost from it to this many calls after are what the stall costs, and the machine's own losses
/// elsewhere in the run are not.
const STALL_CALL: i32 = 400;
const STALL_WINDOW: i32 = 10;

struct Built {
    g: GraphRig,
    delayed: Vec<u32>,
    ordinary: Vec<u32>,
    stall: bool,
}
/// `late` of the instruments on the extra block; `stall`: the first of them takes 4.9 ms in its block 400.
fn build(fixture: &str, transpose: &str, late: usize, stall: bool) -> Res<Built> {
    let mut b = Built { g: GraphRig::new(RATE, FRAMES as u32)?, delayed: Vec::new(), ordinary: Vec::new(), stall };
    let add = |b: &mut Built, path: &str, id: &str, work_us: &str, delayed: bool, stalls: bool| -> Res<u32> {
        fixture_env("KICK_FIXTURE_WORK_US", Some(work_us));
        fixture_env("OSCAIRN_WORKER_EXTRA_BLOCK", delayed.then_some("org.kick.test.midi"));
        fixture_env("KICK_FIXTURE_STALL", stalls.then_some("400:3700:0:1"));
        let n = b.g.graph.add(path, id)?;
        if delayed { &mut b.delayed } else { &mut b.ordinary }.push(n);
        Ok(n)
    };
    let bus = add(&mut b, fixture, "org.kick.test.effect", "100", false, false)?;
    for p in 0..PARTS {
        let instrument = add(&mut b, fixture, "org.kick.test.midi", "1200", p < late, stall && p == 0)?;
        let mut last = instrument;
        if p == 0 {
            // The arpeggiator's part: a note effect before the instrument, an insert after it.
            let notes = add(&mut b, transpose, "", "100", false, false)?;
            b.g.feed(notes, None)?;
            b.g.graph.connect_notes(notes, instrument, &[]).map_err(|r| r.0.to_owned())?;
            last = add(&mut b, fixture, "org.kick.test.effect", "100", false, false)?;
            b.g.wire(instrument, last)?;
        } else {
            b.g.feed(instrument, None)?;
        }
        b.g.wire(last, bus)?;
        b.g.wire(last, 0xFFFF_FFFF)?;
    }
    b.g.wire(bus, 0xFFFF_FFFF)?;
    b.g.commit()?;
    for name in ["OSCAIRN_WORKER_EXTRA_BLOCK", "KICK_FIXTURE_STALL", "KICK_FIXTURE_WORK_US"] {
        fixture_env(name, None);
    }
    b.g.transport.set_playing(false);
    Ok(b)
}
fn notes_at(block: i32) -> Vec<Event> {
    if block % 50 == 0 {
        vec![Event::note(true, 60 + (block / 50 % 12) as i16, 0.8, (block % 7) as u32 * 9, 0, 0)]
    } else if block % 50 == 30 {
        vec![Event::note(false, 60 + ((block - 30) / 50 % 12) as i16, 0.0, 17, 0, 0)]
    } else {
        Vec::new()
    }
}
#[allow(unsafe_code)] // libc's clock_gettime on this thread's own clock
fn thread_cpu() -> f64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: our timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    t.tv_sec as f64 + t.tv_nsec as f64 * 1e-9
}
struct Run {
    over: i32,
    longest: f64,
    cpu: f64,
    ordinary_missed: u64,
    delayed_silent: u64,
    delayed_silent_at_stall: u64,
    stereo: bool,
}
fn silent_blocks(b: &Built, nodes: &[u32]) -> u64 {
    nodes.iter().map(|&n| b.g.graph.node(n).expect("the node is there").host.worker_statistics().silentBlocks).sum()
}
fn play(b: &mut Built, blocks: i32) -> Run {
    let period = Duration::from_secs_f64(FRAMES as f64 / RATE);
    let whole = (period.as_nanos() as f64 * 0.85) as i64; // worker::mixingReserve
    let mut r = Run { over: 0, longest: 0.0, cpu: 0.0, ordinary_missed: 0, delayed_silent: 0, delayed_silent_at_stall: 0, stereo: true };
    let mut next = Instant::now();
    let (mut cpu_from, mut wall_from, mut silent_before, mut silent_after) = (0.0, Instant::now(), 0, 0);
    for i in -100..blocks {
        // 100 to start with, not counted.
        if i == 0 {
            cpu_from = thread_cpu();
            wall_from = Instant::now();
        }
        if let Some(wait) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        next += period;
        let events = notes_at(i + 100);
        let start = Instant::now();
        let now = b.g.transport.current();
        b.g.audio.begin_block();
        b.g.audio.set_callback_deadline(steady_now() + whole);
        let (mut l, mut rr) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
        b.g.audio.process(&[l.as_mut_ptr(), rr.as_mut_ptr()], FRAMES as u32, Some(&now), &events, None);
        b.g.audio.set_callback_deadline(0);
        b.g.transport.advance(FRAMES as u32);
        let took = start.elapsed();
        if i < 0 {
            continue;
        }
        r.longest = r.longest.max(took.as_secs_f64() * 1e3);
        if took > period {
            r.over += 1;
        }
        r.stereo = r.stereo && l == rr;
        if b.stall && i + 101 == STALL_CALL {
            silent_before = silent_blocks(b, &b.delayed);
        }
        if b.stall && i + 101 == STALL_CALL + STALL_WINDOW {
            silent_after = silent_blocks(b, &b.delayed);
        }
    }
    r.delayed_silent_at_stall = silent_after - silent_before;
    r.cpu = (thread_cpu() - cpu_from) / wall_from.elapsed().as_secs_f64();
    r.ordinary_missed = b.ordinary.iter().map(|&n| b.g.graph.node(n).expect("the node is there").host.worker_statistics()).map(|s| s.silentBlocks + s.lateBlocks).sum();
    r.delayed_silent = silent_blocks(b, &b.delayed);
    r
}

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn the_extra_block_costs_no_callback_and_no_ordinary_block_in_a_graph_of_st_finals_shape() -> Res {
    let Some([worker, fixture, transpose]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1", "OSCAIRN_TEST_TRANSPOSE"]) else { return Ok(()) };
    let _home = Home::new("extra-paced")?;
    place(&worker, 0);
    realtime(Duration::from_secs_f64(FRAMES as f64 / RATE));
    let timing = !relaxed();
    const BLOCKS: i32 = 1500;
    // The best of three runs of each: a busy machine only adds misses, long callbacks and CPU time.
    let best = |late: usize, stall: bool| -> Res<Run> {
        let mut best: Option<Run> = None;
        for _ in 0..3 {
            if best.as_ref().is_some_and(|b| b.over == 0 && b.ordinary_missed == 0) {
                break;
            }
            let mut built = build(&fixture, &transpose, late, stall)?;
            let r = play(&mut built, BLOCKS);
            if best.as_ref().is_none_or(|b| (r.over as u64) + r.ordinary_missed < (b.over as u64) + b.ordinary_missed) {
                best = Some(r);
            }
        }
        best.ok_or_else(|| "no run".to_owned())
    };
    let none = best(0, false)?;
    eprintln!("no extra block: callbacks past the period {}, longest {:.2} ms, ordinary missed {}, engine thread {:.1}%", none.over, none.longest, none.ordinary_missed, 100.0 * none.cpu);
    for (late, stall) in [(1, false), (PARTS, false), (1, true)] {
        let r = best(late, stall)?;
        let what = format!("{late} delayed{}", if stall { ", one 4.9 ms block" } else { "" });
        eprintln!(
            "{what}: callbacks past the period {}, longest {:.2} ms, ordinary missed {}, delayed silent {} ({} within {STALL_WINDOW} calls of the stall), engine thread {:.1}%, stereo {}",
            r.over,
            r.longest,
            r.ordinary_missed,
            r.delayed_silent,
            r.delayed_silent_at_stall,
            100.0 * r.cpu,
            if r.stereo { "intact" } else { "BROKEN" }
        );
        assert!(r.stereo, "{what}: left and right equal, every block");
        if timing {
            // Against the same graph without the mode, as loaded as the machine is: no more callbacks past the period (a delayed
            // worker is waited for only to the time the plugins after it leave), and no busier engine thread (a slack of 10 in
            // 1,500 for a virtual machine's stalls, which the best of three does not always escape).
            assert!(r.over <= none.over + 10, "{what}: no more callbacks past the period than without the mode: {} against {}", r.over, none.over);
            assert!(r.cpu <= none.cpu * 1.5 + 0.02, "{what}: the engine's thread no busier than without the mode: {}% against {}%", 100.0 * r.cpu, 100.0 * none.cpu);
            // Every instrument on the extra block leaves the ordinary workers more of each period; one alone, whose block then
            // overlaps the next callback's, is reported (more missed with four CPUs in a container), not checked.
            if late == PARTS {
                assert!(r.ordinary_missed <= none.ordinary_missed, "{what}: no more ordinary blocks missed than without the mode: {}", r.ordinary_missed);
            }
            // A block past a period and its wave keeps the worker through the next hand-over: at most two. Counted where the stall
            // is, not across the run: a block lost elsewhere is the machine's, not the stall's.
            if stall {
                assert!(r.delayed_silent_at_stall <= 2, "{what}: delayed blocks lost to the stall: {} ({} in the run)", r.delayed_silent_at_stall, r.delayed_silent);
            }
        }
    }
    Ok(())
}

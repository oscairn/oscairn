// SPDX-License-Identifier: AGPL-3.0-or-later
//! worker_wake.cpp on the Rust engine's Graph (RFC 0045, sleeping plugins): what waking a rested chain costs. An instrument (the
//! fixture's sleep instrument) and 5 effects after it (the fixture's effect, sleeping on silent input: KICK_FIXTURE_EFFECT_SLEEP),
//! each in its own worker, played in real time: 10 times, 260 blocks with nothing for them, a note for 8 blocks, let go; the
//! instrument's note connection off (draining, as a part a scene switches off) through each rest and back on in the very block of
//! the note, so they rest and that enable wakes them. Fails on a lost block, or when a worker that may rest is called past the hold.
//! A block a worker loses (late or silenced) is never one rested and begins its hold again, so each allows that worker one more
//! hold in that rest. Where CI says so, with more real-time threads than cores, lost blocks are not held against the run, and a
//! run that loses some is measured again, up to three times. Timed: run alone by control-rust-timing.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::graph::GRAPH_INPUT;
use oscairn_engine_core::{load_in_worker, placement_policy, plugin::Plugin, pool::Host, Event};
use std::sync::Arc;
use std::time::{Duration, Instant};

const RATE: f64 = 48000.0;
const FRAMES: usize = 128;
const CYCLES: usize = 10;
const REST: usize = 260;
const SOUND: usize = 8;
const HOLD: usize = 192; // WorkerHost's: blocks a plugin asleep is still called before it rests
const EFFECTS: usize = 5;

#[test]
#[ignore = "timed: CTest's control-rust-timing runs it alone"]
fn waking_a_rested_chain_loses_no_block() -> Res {
    let Some([worker, fixture]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_FIXTURE_V1"]) else { return Ok(()) };
    let _home = Home::new("worker-wake")?;
    fixture_env("KICK_FIXTURE_EFFECT_SLEEP", Some("1"));
    fixture_env("OSCAIRN_WORKER_REST", None);
    place(&worker, 0);
    realtime(Duration::from_secs_f64(FRAMES as f64 / RATE));
    let period = Duration::from_secs_f64(FRAMES as f64 / RATE);
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    for attempt in 0.. {
        let load = |id: &str| -> Res<Arc<Host>> {
            let plugin = load_in_worker(&placement_policy(), &fixture, id, RATE, FRAMES as u32, false, 0, None).map_err(|f| f.message)?;
            Ok(Arc::new(Host::direct(Plugin::Worker(Box::new(plugin)))))
        };
        let mut hosts = vec![load("org.kick.test.sleep")?];
        for _ in 0..EFFECTS {
            hosts.push(load("org.kick.test.effect")?);
        }
        let mut g = GraphRig::new(RATE, FRAMES as u32)?;
        let nodes: Vec<u32> = hosts.iter().map(|h| g.graph.add_host(h.clone())).collect::<Result<_, _>>()?;
        g.feed(nodes[0], None)?;
        for pair in nodes.windows(2) {
            g.wire(pair[0], pair[1])?;
        }
        g.wire(nodes[EFFECTS], 0xFFFF_FFFF)?;
        g.commit()?;
        g.transport.set_playing(false); // a playing transport crossing a bar wakes a rested worker; the C++ test passed none
        let mut next = Instant::now();
        let mut block = |g: &mut GraphRig, e: &[Event]| {
            next += period;
            if let Some(wait) = next.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            g.block(FRAMES, e); // not serviced: a service request is a wake (the C++ graph had none)
        };
        let lost = |hosts: &[Arc<Host>]| hosts.iter().map(|h| h.worker_statistics()).map(|s| s.lateBlocks + s.silentBlocks).sum::<u64>();
        let called = |hosts: &[Arc<Host>]| hosts.iter().map(|h| h.worker_statistics().calledBlocks).sum::<u64>();
        for _ in 0..600 {
            block(&mut g, &[]); // past the workers' start
        }
        let lost_before = lost(&hosts);
        let (mut idle_calls, mut idle_blocks, mut past_hold) = (0u64, 0u64, 0u64);
        let mut rests = String::new();
        for c in 0..CYCLES {
            let calls = called(&hosts);
            let before: Vec<(u64, u64)> = hosts.iter().map(|h| h.worker_statistics()).map(|s| (s.calledBlocks, s.lateBlocks + s.silentBlocks)).collect();
            g.graph.set_draining(GRAPH_INPUT, nodes[0], true);
            g.commit()?;
            for i in 0..REST {
                block(&mut g, &[]);
                if i >= HOLD + 2 {
                    idle_blocks += 1;
                }
            }
            idle_calls += called(&hosts) - calls;
            for (k, h) in hosts.iter().enumerate() {
                let s = h.worker_statistics();
                let (n, gone) = (s.calledBlocks - before[k].0, s.lateBlocks + s.silentBlocks - before[k].1);
                rests += &format!("{} {n}/{gone}", if k == 0 { format!("\n  rest {c}:") } else { String::new() });
                if n > HOLD as u64 * (gone + 1) + 2 {
                    past_hold += 1;
                }
            }
            g.graph.set_draining(GRAPH_INPUT, nodes[0], false);
            g.commit()?; // on again, taken in the note's own block
            block(&mut g, &[Event::note(true, 60, 1.0, 0, 0, 0)]);
            for _ in 1..SOUND {
                block(&mut g, &[]);
            }
            block(&mut g, &[Event::note(false, 60, 0.0, 0, 0, 0)]);
        }
        let lost_blocks = lost(&hosts) - lost_before;
        eprintln!("1 instrument + {EFFECTS} effects, {CYCLES} cycles of {REST} rested blocks: {idle_calls} worker calls in {idle_blocks} idle blocks; lost {lost_blocks}");
        // A wake that cost a block would lose one every cycle, in every attempt; another process on a shared runner holding the
        // engine up loses a stray block now and then, so on a CI runner a configuration is measured up to three times and stands
        // when one run loses none; elsewhere it is measured once. On a CI runner, real-time threads past the machine's cores
        // cannot all keep their period, whatever the code: there lost blocks are expected, and only the calls are checked.
        let crowded = relaxed() && hosts.len() + 1 > cores;
        if lost_blocks != 0 && !crowded && attempt < if relaxed() { 2 } else { 0 } {
            eprintln!("  {lost_blocks} blocks lost: measured again");
            continue;
        }
        if lost_blocks != 0 && crowded {
            eprintln!("  {} real-time threads on {cores} cores: lost blocks not held against it", hosts.len() + 1);
        } else {
            assert_eq!(lost_blocks, 0, "blocks lost");
        }
        // An idle worker that may rest called only for the hold, in every rest (and for one more hold per block it lost in that
        // rest: a rest is never a block a call late, and the block after starts the hold again), and never every block of the run.
        let all = (REST * CYCLES * hosts.len()) as u64;
        assert!(past_hold == 0 && idle_calls < all, "{idle_calls} worker calls in idle blocks of {all}, {past_hold} rests called past the hold of {HOLD} (begun again by each lost block); calls/lost blocks per worker:{rests}");
        break;
    }
    fixture_env("KICK_FIXTURE_EFFECT_SLEEP", None);
    Ok(())
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! cost_budget.cpp on the Rust engine's Graph: the engine side of the worker round trips, counted per block (WorkerTiming's handed,
//! copied, wakes and sleeps, built with the engine crate's cost-counters feature) and held to recorded budgets (docs/developer-guide.md,
//! "Per-block cost budgets"): blocks handed to workers, bytes copied between the engine and the shared blocks, and the system calls made
//! for them, at rest and with keys held. Five instruments (the voice fixture, oscairn.voice-budget draft 2) each through an insert, chain
//! placement, the budget on, and a sixth instrument kept warm (loaded, released from the graph, as Session keeps one, RFC 0021), which
//! must cost the engine thread nothing. Counts, not times: a change that adds per-block work fails on any machine. The core's own work
//! (entries, slots, ranking, calls) is run.rs's cost_budget.
//! Only built with the cost-counters feature (CTest's control-rust-cost-budget): an engine without it counts nothing.
//! Its own test binary: the environment and the placement policy are the process's.
#![cfg(all(unix, feature = "cost-counters"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_engine_core::graph::{Zone, GRAPH_OUTPUT};
use oscairn_engine_core::pool::Host;
use oscairn_engine_core::{placement_groups, placement_policy, set_placement_policy, Event, PlacementScope};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

#[derive(Clone, Copy, Default)]
struct Work {
    handed: f64,
    copied: f64,
    calls: f64,
}
fn count(hosts: &[Arc<Host>]) -> Work {
    let mut w = Work::default();
    for h in hosts {
        for worker in h.workers() {
            let c = &worker.timing().counted;
            w.handed += c[0].load(Relaxed) as f64;
            w.copied += c[1].load(Relaxed) as f64;
            w.calls += (c[2].load(Relaxed) + c[3].load(Relaxed)) as f64;
        }
    }
    w
}

#[test]
fn the_engine_side_of_the_round_trips_stays_within_its_budgets() -> Res {
    let Some([worker, voice]) = fixtures(["OSCAIRN_VERSIONS_WORKER", "OSCAIRN_TEST_VOICES"]) else { return Ok(()) };
    let _home = Home::new("cost-budget")?;
    const PARTS: usize = 5;
    const FRAMES: usize = 128;
    let mut policy = placement_policy();
    policy.worker = worker;
    policy.hosts = 0;
    policy.chain = true;
    set_placement_policy(policy);
    for (k, v) in [("OSCAIRN_AUDIO_HELPERS", "0"), ("OSCAIRN_LOAD_GUARD", "off"), ("OSCAIRN_FIXTURE_VOICE_US", "1"), ("OSCAIRN_FIXTURE_EFFECT_US", "1")] {
        fixture_env(k, Some(v));
    }
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let (mut names, mut wires) = (Vec::new(), Vec::new());
    for p in 0..=PARTS {
        names.push(format!("synth{p}"));
        names.push(format!("insert{p}"));
        wires.push((format!("synth{p}"), format!("insert{p}")));
    }
    let groups = placement_groups(&names, &wires, "cost/");
    let mut kept: Option<Arc<Host>> = None;
    let mut played: Vec<Arc<Host>> = Vec::new();
    for p in 0..=PARTS {
        fixture_env("OSCAIRN_FIXTURE_VOICE_BUDGET", Some("1"));
        let synth = {
            let _scope = PlacementScope::new(groups[&format!("synth{p}")].clone());
            g.graph.add(&voice, "")?
        };
        fixture_env("OSCAIRN_FIXTURE_VOICE_BUDGET", None);
        let insert = {
            let _scope = PlacementScope::new(groups[&format!("insert{p}")].clone());
            g.graph.add(&voice, "org.oscairn.test.costly-effect")?
        };
        let mut zone = Zone::new([0, 127], [0.0, 1.0], 1 << p, 0, 1.0, 0.0);
        zone.part = p as u32 + 1;
        g.feed(synth, Some(zone))?;
        g.wire(synth, insert)?;
        g.wire(insert, GRAPH_OUTPUT)?;
        if p == PARTS {
            g.commit()?;
            kept = g.graph.release(synth);
            g.graph.remove(insert);
        } else {
            played.push(g.graph.node(synth).unwrap().host.clone());
            played.push(g.graph.node(insert).unwrap().host.clone());
        }
    }
    g.commit()?;
    g.graph.set_voice_budget(-1.0);
    let kept = [kept.ok_or("the sixth instrument was released")?];

    // As the C++ test runs them: back to back, with a callback's deadline and no transport (a playing one wakes the rested workers at each bar
    // and is copied into each block handed).
    let period_ns = (FRAMES as f64 / 48000.0 * 1e9) as i64;
    let play = |g: &mut GraphRig, blocks: u32, events: &dyn Fn(u32) -> Vec<Event>| {
        let (mut l, mut r) = (vec![0f32; FRAMES], vec![0f32; FRAMES]);
        for b in 0..blocks {
            g.audio.begin_block();
            g.audio.set_callback_deadline(steady_now() + (period_ns as f64 * 0.85) as i64);
            g.audio.process(&[l.as_mut_ptr(), r.as_mut_ptr()], FRAMES as u32, None, &events(b), None);
            g.audio.set_callback_deadline(0);
        }
    };
    let mut missed = 0u64;
    let missed_now = |hosts: &[Arc<Host>]| hosts.iter().map(|h| h.worker_statistics()).map(|s| s.lateBlocks + s.silentBlocks).sum::<u64>();
    // Per block over `blocks`: handed, bytes copied, system calls; and the kept instance's counts, which must not move.
    let mut measure = |g: &mut GraphRig, blocks: u32| {
        let (before, kept_before, missed_before) = (count(&played), count(&kept), missed_now(&played));
        play(g, blocks, &|_| Vec::new());
        missed += missed_now(&played) - missed_before;
        let (after, kept_after) = (count(&played), count(&kept));
        let n = f64::from(blocks);
        [(after.handed - before.handed) / n, (after.copied - before.copied) / n, (after.calls - before.calls) / n, kept_after.handed + kept_after.copied + kept_after.calls - kept_before.handed - kept_before.copied - kept_before.calls]
    };
    play(&mut g, 800, &|_| Vec::new()); // the workers started, past their start's grace
    let rest = measure(&mut g, 400);
    play(&mut g, 30, &|k| (0..PARTS).map(|p| Event::note(true, 40 + k as i16, 0.8, 0, p as i16, 0)).collect());
    play(&mut g, 100, &|_| Vec::new());
    let held = measure(&mut g, 400);

    // The budgets per block (docs/developer-guide.md): raise one only on purpose, saying why in the commit.
    let (rest_budget, held_budget) = ([10.0, 15360.0, 20.0], [10.0, 19380.0, 20.0]);
    let what = ["blocks handed", "bytes copied", "system calls"];
    eprintln!(
        "engine side per block at rest: {:.2} handed, {:.0} bytes, {:.2} calls; keys held: {:.2} handed, {:.0} bytes, {:.2} calls; kept warm: {:.0} at rest, {:.0} held; blocks missed {missed}",
        rest[0], rest[1], rest[2], held[0], held[1], held[2], rest[3], held[3]
    );
    assert!(rest[0] != 0.0, "nothing counted");
    for i in 0..3 {
        assert!(rest[i] <= rest_budget[i], "at rest, {} per block {:.2} over its budget {}", what[i], rest[i], rest_budget[i]);
        assert!(held[i] <= held_budget[i], "keys held, {} per block {:.2} over its budget {}", what[i], held[i], held_budget[i]);
    }
    assert!(rest[2] <= 2.0 * rest[0] && held[2] <= 2.0 * held[0], "more than a wake and a sleep a block handed");
    assert!(rest[3] == 0.0 && held[3] == 0.0, "the instance kept warm cost the engine thread work");
    Ok(())
}

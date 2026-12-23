// SPDX-License-Identifier: AGPL-3.0-or-later
//! The hostile part of voice_extension.cpp on the Rust engine's Graph: a worker writing out-of-range counts, costs and levels into its
//! voice-budget report after each block (the hostile worker, hostile.rs's REPORT) is read bounded, and the budget goes on with it.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod common;
use common::*;
use oscairn_clap_sys::oscairn_voice_budget_context_t as Context;
use oscairn_engine_core::Event;

const FRAMES: usize = 64;
const MAX_BLOCK_EVENTS: u32 = 512; // Host::maxBlockEvents
const MAX_CONTEXTS: u32 = 16;
const LEAST: u16 = 16;

#[test]
#[allow(unsafe_code)] // the reports' pointers, which the host keeps until the next block
fn a_hostile_workers_voice_report_is_bounded() -> Res {
    let Some([synth, hostile]) = fixtures(["OSCAIRN_TEST_PLUGIN", "OSCAIRN_TEST_VOICE_HOSTILE_WORKER"]) else { return Ok(()) };
    let _home = Home::new("voice-hostile")?;
    place(&hostile, 0);
    fixture_env("OSCAIRN_WORKER_BUDGET_US", Some("50000"));
    let mut g = GraphRig::new(48000.0, FRAMES as u32)?;
    let s = g.graph.add(&synth, "")?;
    g.feed(s, None)?;
    g.wire(s, 0xFFFF_FFFF)?;
    g.commit()?;
    g.graph.set_voice_budget(600.0);
    let host = &g.graph.node(s).expect("the node is there").host;
    assert!(host.in_worker() && host.voice_budget(), "the Basic Synth in the hostile worker, with the extension");
    let many = [Context { context: 0, limit: 0, reserve: 0, priority: 0, flags: 0 }; MAX_CONTEXTS as usize + 4];
    host.set_voice_limits(4, &many); // more contexts than the block holds
    let mut clamped = false;
    for i in 0..40 {
        assert!(g.block(FRAMES, &[Event::note(true, 48 + i, 0.8, 0, 0, 0)]).0, "rendered");
        let host = &g.graph.node(s).expect("the node is there").host;
        let (voices, cost, notes, count) = host.voice_report();
        assert!(voices <= 1 << 16 && count <= MAX_BLOCK_EVENTS, "counts bounded: {voices} voices, {count} notes");
        assert!(cost.is_finite() && (0.0..=1e6).contains(&cost), "a cost in range: {cost}");
        // SAFETY: count entries the host's report holds, read before the next block.
        let list = if notes.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(notes, count as usize) } };
        for n in list {
            assert!(n.loudness.is_finite() && n.loudness >= 0.0, "a level in range: {}", n.loudness);
        }
        let (lists, listed) = host.importance_report();
        assert!(listed <= MAX_CONTEXTS, "contexts bounded: {listed}");
        // SAFETY: listed entries the host's report holds, read before the next block.
        let all = if lists.is_null() { &[][..] } else { unsafe { std::slice::from_raw_parts(lists, listed as usize) } };
        for c in all {
            assert!(c.voices <= u16::MAX && c.count <= LEAST && c.weight.is_finite() && c.weight > 0.0, "a list bounded");
            for v in &c.least[..usize::from(c.count)] {
                assert!(
                    v.tier <= 2 && v.level_db.is_finite() && (-120.0..=24.0).contains(&v.level_db) && v.weight.is_finite() && v.weight > 0.0 && v.weight <= 1e6,
                    "an entry in range"
                );
            }
        }
        clamped |= voices == 1 << 16 && count == MAX_BLOCK_EVENTS;
    }
    assert!(clamped, "the worker's out-of-range report arrived, bounded");
    let failure = g.graph.node(s).expect("the node is there").host.failure();
    assert!(failure.is_empty(), "the worker kept running: {failure}");
    Ok(())
}

---
title: "A save of an LV2 plugin without state reads the sets still queued, and a block gives them up only once they are applied"
author: Jacob
date: 2026-12-24
branch: opus-832-839-842-843-fixes
cost: { minutes: 123, tokens: 247269 }
id: l-1674227a
scope: repo
status: active
src: agent
touches:
  - core/lv2-host/rust/src/host.rs
  - core/control/rust/tests/lv2.rs
---

## Decided
A save looks for a parameter's newest set in the queue to the audio thread first, then in the plugin's values. It only reads, so it silences no block. For that to hold at every moment, a block frees the queue's places after it has applied the sets, not when it copies them out.

## Tried and ruled out
- Excluding the audio thread during the save, as plugins with LV2 state do: it silences a block, for values the control thread already has.
- Showing the order matters by saving while the plugin plays: with the order broken, that test still passed, because a snapshot's file work gives the block time to finish. Reading the value itself right after each set, 200,000 times against a thread that only processes, fails within a few hundred sets.

## Watch out
- A snapshot refuses a folder that exists: a test that saves in a loop removes it each time.

In the code: `Host::saved_value` (core/lv2-host/rust/src/host.rs), the tail's store in `Host::process` (run.rs), `a_set_is_never_lost_between_the_queue_and_the_plugin` (tests/host_differential.rs), `a_save_takes_in_the_sets_no_block_has_played` (core/control/rust/tests/lv2.rs) (#839).

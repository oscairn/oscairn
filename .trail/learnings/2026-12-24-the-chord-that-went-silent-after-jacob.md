---
title: "The chord that went silent after one lost block on the FANTOM was the shared-instrument pool's reset, already fixed after the installed bundle; status loss cou…"
author: Jacob
date: 2026-12-24
branch: opus-stage-switch-audio
cost: { minutes: 15, tokens: 228873 }
id: l-385674a6
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/pool.rs
  - core/engine/rust/src/worker_host/audio.rs
  - core/engine/rust/src/notes.rs
  - core/engine/rust/src/budget.rs
  - core/control/rust/src/session/workers.rs
  - core/control/rust/tests/graph_miss.rs
---

## Decided
- The FANTOM stress pass of 2026-12-24 (bundle dbbaa035) lost whole chords because a shared instrument's pool reset its plugin after every block not rendered. The fix was merged a day later and was not in that bundle. No further change to the miss policy was needed.
- The load guard was left alone: one lost block gives up nothing, and repeated losses give up one voice per hold.
- Two probe tests (a chord through one lost block, with the guard on, on the graph and on the Session with a callback deadline and each placement) passed on the fixed tree and were dropped as duplicates of the existing shared-instrument miss test.

## Tried and ruled out
- The worker host's own miss path, the routes' lost-release reset, the CLAP host's event-overflow reset, the Session's all-notes-off and the device callback's panic: none sends a reset after a plain silent block.
- The extra block (a block a call late): only on by an environment variable, not on the device.

## Watch out
- The unit's logs show exactly one "panic after a miss" per silent block; that count is a delta since the timing reset, so it is real evidence. A panic is counted as after a miss until the node's next finished block, so one sent in the following block's preparation counts too.
- session.status's deadline misses, late and silent blocks are sums over live and leaving nodes' workers, each since its worker loaded. They go down when workers end, so a difference taken across a Performance load can be negative and says nothing of which worker lost blocks.
- A plugin without the voice budget reports no active voices: 0 there does not mean silence.

In the code: core/engine/rust/src/pool.rs (process: `lost = !rendered && !s.host.events_kept()`, commit 23b11a724), core/engine/rust/src/worker_host/audio.rs (panic, rendered, finish), core/engine/rust/src/notes.rs (end), core/engine/rust/src/budget.rs (lost), core/control/rust/src/session/workers.rs (with_plugins), core/control/rust/tests/graph_miss.rs.

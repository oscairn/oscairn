---
title: "DAW plugin instances share samples by sharing a worker process, and a missed block is not silence"
author: Jacob
date: 2026-12-24
branch: opus-daw-core-features
cost: { minutes: 17, tokens: 28376 }
id: l-052cfdef
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker_host/mod.rs
  - core/control/rust/src/session/performance/load.rs
  - hosts/plugin-core/rust/src/lib.rs
  - hosts/plugin-core/rust/tests/plugin_core.rs
  - hosts/plugin-clap/rust/src/lib.rs
---

## Decided
Instances of one plugin that use the same sample libraries go into one worker process, so the plugin's own cache holds the samples once. The plugins already keep one copy per process, so no format or plugin had to change. The cost is one audio thread for that worker.

A plugin moved out of a crashed shared worker must be handed the old worker's asset store and item list. Without them it starts again, reports no fault, and stays silent, because it cannot find its samples.

In the code: `document_placement` in load.rs gives the `samples/...` group key; `move_out` in worker_host/mod.rs hands over the assets.

## Tried and ruled out
- Shared memory for samples between processes: every sample-playing plugin would need to learn it, for the same saving.
- Asking that every block of a Performance switch succeeds in the test: it failed 3 to 4 % of the time on a busy machine. The sound was exact each time. What missed its block was an idle plugin of an earlier Performance being restored. The test now allows a few missed blocks and compares the sound.
- A fixture that crashes with `_exit`: the worker's crash handler does not blame a plugin for that, so the fixture raises SIGSEGV.

## Watch out
- `Instance::process` returning false means some plugin missed the block, not that the output is silent.
- The VST3 wrapper plays silence unless the host hands over every declared output bus, so a test host must connect all 17.
- A plugin inside the user's data folder is never trusted, so a test whose bundled folder lies there finds the plugin left out of a collected file.
- The CI clippy package list leaves the renderer out. After a change to the engine core's API, check the whole Rust workspace too; a changed `Graph::set_offline` broke the renderer unseen.
- A comment changed in worker_shared.h needs the bindings generated again, since the test compares the header's hash. Run rustfmt on the result, or the whole file shows as changed.

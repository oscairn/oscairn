---
title: "A Performance switch's lost blocks are counted per open and per side; the other causes in issue 865 wait for that measurement on the device"
author: Jacob
date: 2026-12-24
branch: fable-865-switch-drops
cost: { minutes: 26, tokens: 254900 }
id: l-cef7cc4a
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/workers.rs
  - core/control/rust/src/session/performance/load.rs
  - core/control/rust/src/rpc/apps.rs
  - core/control/rust/tests/worker_deadline.rs
  - core/control/rust/src/session/timing.rs
  - docs/control-protocol.md
  - core/engine/rust/src/worker_host/audio.rs
  - core/control/rust/src/session/budget.rs
  - core/engine/rust/src/run.rs
---

## Decided
- The engine's timing report now gives, for the last Performance opened, the blocks its plugin workers lost since the change was published, apart for the incoming Performance and for the last one ringing out: late, silent, busy and control silences. It starts at zero with each open, counts an instance taken over only from then, keeps what a worker lost after it ends, and leaves out plugins added later.
- Nothing else in issue 865 was changed. The owner's order from the stage audit stands: measure a heavy switch per worker before changing admission.

## Tried and ruled out
- Changing the status report's sums: they are the ported figures the recorded answers hold, and a sum since each worker loaded cannot be made to say what one change cost.
- A silent pre-render to warm a fresh plugin: a plugin asleep wakes with its first note, so silence warms no voice path, and a rendered block moves free-running state, which exact replay compares. Starting processing ahead changes the order of plugin calls the recorded transcripts hold.
- Lowering the priority of loading threads: every audio thread is real-time on Linux, the engine's above the workers', so an ordinary loading thread cannot take a core from one. It would matter only where a worker's audio thread failed to become real-time, which the worker does not report (the engine's own thread does).
- Choosing a plugin host's core by cost, and locking more memory: the FANTOM-07 profile sets no core lists, so no audio thread is pinned and the slot picks nothing there; its start script raises the locked-memory limit to unlimited at the instrument level, so future pages are locked.
- Not handing a block once the callback's deadline has passed: it would spare a later wave's worker a block nobody collects, but a block done while the wave's in-process plugins render is still played. Left for the measurement.

## Watch out
- On the FANTOM-07 every worker is a pooled one (placement by chain) and the per-wave deadline is off, so each is waited for until 85 % of the period whatever still has to run after it. The profile's worker deadline setting is the existing lever; it was not switched on.
- The end-to-end test's counts depend on when a new worker comes up: under a load average of 80 the incoming side once counted 29 of 40, so it asserts at least 10.
- Admission's pooled-core model matches unpinned real-time threads; per-core pricing would only apply to a profile that pins.

In the code: core/control/rust/src/session/workers.rs (Lost, OpenLoss, losses, begin_open_loss, tally_open_loss, engine_timing), core/control/rust/src/session/performance/load.rs (the publish, tend_performance), core/control/rust/src/rpc/apps.rs (timing_json), core/control/rust/tests/worker_deadline.rs, core/control/rust/src/session/timing.rs, docs/control-protocol.md (engine.timing's open).

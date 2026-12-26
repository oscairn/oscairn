---
title: "Subnormal numbers are flushed on every processor although only x86 needs it, and in two places rather than at each audio callback"
author: Jacob
date: 2026-12-25
branch: opus-816-803-852-core
cost: { minutes: 155, tokens: 285576 }
id: l-ef181323
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/graph_audio_routing.rs
  - core/control/rust/tests/worker_host.rs
  - core/engine/rust/src/flush.rs
  - core/engine/rust/src/graph.rs
  - core/engine/rust/src/lib.rs
  - core/engine/rust/src/worker/mod.rs
  - docs/plugin-porting.md
---

## Decided
Subnormal numbers are flushed to zero while a block renders. On the FANTOM's Cortex-A53 and on an Apple M5 they cost nothing extra (measured); Intel's x86 processors are documented and published to be about a hundred times slower on them (not measured by us). It is set on ARM too, at about 10 ns a block on the device, so that a tail ends in the same zeros on every platform.

It is set in the graph's block and in the worker's block. Every in-process render goes through the graph (the audio callback, the DAW plugin, offline renders), so one guard there covers them and puts a DAW's own setting back. A worker sets it for each block and not once for its thread, as a plugin may change it and leave it so.

In the code: core/engine/rust/src/flush.rs, used in graph.rs (process_with_listener) and worker/mod.rs (render).

## Tried and ruled out
Setting it on x86 alone: renders would then differ between platforms in their quietest samples. Timing x86 under an emulator: it says nothing about the real processor.

## Watch out
A plugin called directly in a test, outside the graph and a worker, still keeps subnormals, so its output can differ from the worker's below about 1e-38. ARM and x86 may still differ for a result that rounds up to the smallest normal number, as they decide what is subnormal before and after rounding.

The Sampler keeps its sample packs open as files and does not map them, so they do not count against a worker's address-space limit (#816).

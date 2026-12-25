---
title: "A plugin worker's thread that waits for the engine's end cost each worker a second under ThreadSanitizer, and only there"
author: Jacob
date: 2026-12-25
branch: batch-1225a
cost: { minutes: 123, tokens: 135103 }
id: l-145fdc81
scope: repo
status: active
src: agent
touches:
  - core/CMakeLists.txt
  - core/engine/rust/src/worker/sys.rs
  - .github/workflows/ci.yml
---

## Decided
The thread sanitizer job ran out of time because every plugin worker now ends with one thread still waiting. ThreadSanitizer sleeps one second at the end of a process that still has threads, to catch late races. The tests now give it 50 ms, which keeps a little of that check, instead of a higher time limit, which would have hidden the next slowdown.

In the code: `atexit_sleep_ms=50` in `rust_sanitizer_options` in core/CMakeLists.txt; the thread is `end_with_engine` in core/engine/rust/src/worker/sys.rs (#853).

## Tried and ruled out
Taking it for the known slow runner, as the same job had once passed its limit in the batch before: this runner was faster (engine-core-cargo 260 s against 456 s), while the tests that start workers took 5 to 20 times as long (plugin_groups 2 s to 42 s).

A slowdown of the workers themselves: the ordinary Linux test jobs took as long as before.

## Watch out
A passing job prints no time per test program, only a failed one does, so compare two failed runs.

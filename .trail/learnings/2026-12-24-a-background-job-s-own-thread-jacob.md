---
title: "A background job's own thread must not hold what waits for that thread, and tests that hash or lock memory need care under ThreadSanitizer"
author: Jacob
date: 2026-12-24
branch: opus-23-step5-prep
cost: { minutes: 214, tokens: 332641 }
id: l-f81c3e2c
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/versions.rs
  - core/control/rust/tests/versions.rs
  - core/engine/rust/src/lib.rs
  - core/engine/rust/src/worker_host/face.rs
  - tools/rust-tsan.sh
  - core/engine/rust/src/run_diff.rs
  - core/clap-host/rust/tests/vectors_replay.rs
  - core/control/CMakeLists.txt
  - core/control/rust/tests/graph_recovery.rs
  - core/control/rust/tests/graph_sound_contexts.rs
---

## Decided
The Session has its own handle on a version check or move. When it goes, that handle cancels the job, ends the plugin worker the job waits on, and then waits for the thread, as the C++ did. The job's thread also held the shared work, so the wait could run on the thread itself: it panicked and left the move's copies in the data folder.

The control tests give a worker's block 50 ms in the ordinary run, as the C++ tests did. They compare sound sample for sample, and on a busy machine a block given up looked like a wrong sound.

In the code: OwnWork, Watch and Opened in core/control/rust/src/session/versions.rs; kill_worker in the engine core; OSCAIRN_WORKER_BUDGET_US=50000 on ctest's control-rust.

## Tried and ruled out
Only waiting for the thread: closing the Session then hung on a plugin that never answers. The worker has to be ended first.

Hashing whole structs in the recorded run test: the padding bytes differ between builds, so it passed optimized and failed unoptimized and under ThreadSanitizer. It now hashes the fields, with padding as zeros.

## Watch out
ThreadSanitizer makes mlockall do nothing, so locked-memory tests are left out there. Two tests that lock memory in one process must take turns.

A test that needs missed blocks must remove the 50 ms allowance itself, as the reload recovery test does.

Clippy on arm Linux finds casts that x86 and macOS do not, since a C char is unsigned there.

In a Linux container on a Mac, the worker deadline tests fail in the C++ and the Rust alike, and the worker_hostile link and FIFO cases need a writable source folder.

---
title: "Modular's Rust port is held to recordings of the C++, one process per run, with hostile input kept to what both plugins treat alike"
author: Jacob
date: 2026-12-27
branch: opus-451-rust-modular
cost: { minutes: 51, tokens: 757161 }
id: l-88a6c8d6
scope: repo
status: active
src: agent
touches:
  - plugins/modular/rust/src/tree.rs
  - plugins/modular/rust/src/patch.rs
  - plugins/modular/rust/src/modules.rs
  - plugins/modular/rust/src/engine.rs
  - plugins/modular/rust/src/lib.rs
  - plugins/modular/rust/tests/vectors.rs
  - plugins/CMakeLists.txt
  - plugins/modular/upstream/modular/mt_modular_engine.cpp
  - plugins/modular/upstream/modular/mt_modular_modules.cpp
  - plugins/modular/upstream/modular/mt_modular_patch.cpp
---

## Decided
The Rust Modular is checked against vectors recorded from the C++ plugin per system (macOS arm64 natively, Linux x86_64 in Docker on Ubuntu 24.04, as CI runs), so the check outlives the C++ sources. The two recordings differ in every run (libm, and x86's undenormalise), so one file per system is needed. Each C++ run is recorded in a child process of its own: the C++ modules take random seeds from one counter for the whole process, while the Rust plugin keeps one per instance.

## Tried and ruled out
- Feeding non-finite or out-of-range parameter values, NaN velocities, or states with a bad value after the first into the differential: the C++ kept NaN and 2.0 as sent and then refused its own saved state, and it applied a state's values up to the bad one before refusing it. These are Rust-only tests now, and the generator keeps parameters in range and damages only the first state value.
- Clamping the voice delay's read index to size-1 as a safety guard: `write - delay + size` can round up to exactly `size` in float, and the C++ then reads 0 there (its `i0 < validSamples` check keeps it in bounds). The clamp changed one sample about once a run, and feedback carried it on.

## Watch out
- The SDK rounds a stepped value before clamping, so -0.3 becomes -0.0 for Preset; the C++ stored an int. The plugin stores the index with set_exact.
- The recordings come from this Mac's libm; CI's macOS runner may have a different one.

In the code: plugins/modular/rust/tests/vectors.rs, tests/record.sh, tests/vectors/<os>-<arch>.txt; VoiceDelay::process in src/modules.rs; the Preset event in src/lib.rs.

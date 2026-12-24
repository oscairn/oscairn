---
title: "The C++ tests are carried over as Rust tests before the C++ is deleted, and porting them found real faults in the Rust control layer and engine"
author: Jacob
date: 2026-12-24
branch: opus-23-step5-prep
cost: { minutes: 1, tokens: 0 }
id: l-f908ed37
scope: repo
status: active
src: agent
touches:
  - core/control/CMakeLists.txt
  - core/control/rust/tests/common/mod.rs
  - core/clap-host/rust/src/lib.rs
  - hosts/engine/tests/rust_session.py
  - tools/rust-tsan.sh
---

## Decided
The C++ sources stay until the owner has played the FANTOM on the Rust shell. What only a C++ test checked was ported first, as a Rust test that CTest runs, because the recorded transcripts compare answers and miss what is heard, what is timed and what happens when something fails.
The same Rust tests run again with every plugin in a worker, in three shared plugin hosts, and in chains, as the C++ ones did. Only running them inside the engine would have lost the check of the process boundary.
The engine's messages go through a line printer of our own that ignores a failed write. The standard one ends the process when the log reader at the other end of the pipe is gone, and the C++ shell plays on.

## Tried and ruled out
Trusting that every replay transcript equal to the C++ meant equal behavior. The ports still found: a plugin refused for memory left things staged, a full parameter queue accepted a gesture, a tempo ramp cut short by a rate change did not land on its target, a missed block was counted as lost although its events were kept, an archive could replace a build in use, apps let go for a switch lost their mark, and velocity bounds of split zones differed in the last bit.
Giving each allocation test its own counting allocator: a test program can have only one, so it lives in the shared test helpers.
Running every Session test in shared hosts: a fixture reads its settings from the environment as its process starts, and a reused host never sees a later test's settings. Those tests fail there without any fault in the engine.

## Watch out
A test's data folder and environment must live until its plugins are gone: a restarted worker reads them again.
A test skips quietly when a fixture path is not set. Look for "not set: skipped" in the output before believing a pass; the full list of paths is in CTest's command for the control tests.
Cargo builds a program again when an environment variable it was compiled with changes, so the test run and the build must pass the same ones, or the installed checker loses a feature.
The plugin scan helper is still a C++ program, and reading LV2 bundles there has no Rust version; the C++ cannot all go before that.
In the code: `forbid_allocation` and `place` in core/control/rust/tests/common/mod.rs, `eprintln!` in core/clap-host/rust/src/lib.rs, `OSCAIRN_UI_BINARY` in core/control/CMakeLists.txt, core/plugin-host/src/scan.cpp and discovery.cpp.

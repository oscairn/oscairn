---
title: "Check the Windows build of ported tests from a Mac before CI does, and give back any worker allowance a test changes"
author: Jacob
date: 2026-12-24
branch: opus-23-step5-delete-cpp
cost: { minutes: 71, tokens: 396169 }
id: l-c835c49e
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/common/mod.rs
  - core/control/rust/tests/plugin_groups_graph.rs
  - core/control/rust/tests/sound_assets.rs
  - hosts/audio/rust/tests/cpal_live.rs
  - core/CMakeLists.txt
  - core/control/CMakeLists.txt
  - core/control/rust/src/session/assets.rs
  - core/control/rust/tests/switch_stress.rs
---

## Decided
The Rust control tests are type-checked for Windows on the Mac before a push. After the C++ was deleted, Windows CI stopped at configure, on test fixtures it does not build, and that hid test code that did not compile there at all.

Each test gives back the time a worker's block may take when it ends. One test removed the setting, so the next in the same program ran on the default of 1.3 ms and lost a voice on a slow runner. It looked like an engine fault.

AddressSanitizer unwinds by the tables, not by frame pointers. On x86-64 a leak's stack ended in the unloaded test plugin, so the known leak was not recognized; on arm64 it was. When this was saved, CI had not yet confirmed it.

In the code: Home in core/control/rust/tests/common/mod.rs gives back OSCAIRN_WORKER_BUDGET_US; ASAN_OPTIONS fast_unwind_on_malloc=0 in core/CMakeLists.txt. The type check: cargo check --tests --target x86_64-pc-windows-msvc, with CC_, CXX_ and AR_x86_64_pc_windows_msvc set to scripts that only make empty output files. Configure with -DOSCAIRN_POSIX_HOST=OFF on the Mac to see the missing fixtures.

## Tried and ruled out
A lost wakeup between engine and worker as the cause of the lost voice: both sides have full fences, and this branch did not change them.

Reproducing the plugin group routing test's lost sound, seen twice on GitHub's x86-64 runners: 65 runs in an x86-64 container on a Mac, some under load, all passed. The cause was not known when this was saved. The test now says which plugin lost blocks and why.

## Watch out
The type check does not link and runs nothing. Run a ported test by hand only with the environment CTest gives it: without the 50 ms allowance the voice test always failed in the container.

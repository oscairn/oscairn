---
title: "AddressSanitizer keeps its fast unwinding; a test plugin gets frame pointers from its own build file, not from the environment"
author: Jacob
date: 2026-12-24
branch: opus-23-step5-delete-cpp
cost: { minutes: 1, tokens: 9214 }
id: l-ec44be59
scope: repo
status: active
replaces: l-c835c49e
src: agent
touches:
  - plugins/motion-sequencer/CMakeLists.txt
  - core/CMakeLists.txt
  - core/control/rust/tests/common/mod.rs
  - core/control/rust/src/session/assets.rs
---

## Decided
The Rust test plugin whose leak AddressSanitizer reported on x86-64 is built with frame pointers in the sanitizer builds. Without them the leak's stack ended in the unloaded plugin, short of the call the leak list names, so the known leak was not recognized. When this was saved, CI had not yet confirmed it.

The Rust control tests are type-checked for Windows on the Mac before a push. After the C++ was deleted, Windows CI stopped at configure, and that hid test code that did not compile there at all.

Each test gives back the time a worker's block may take when it ends. One test removed the setting, so the next ran on the default of 1.3 ms and lost a voice on a slow runner. It looked like an engine fault.

In the code: -Cforce-frame-pointers=yes when OSCAIRN_RUST_SANITIZER is set, in plugins/motion-sequencer/CMakeLists.txt; Home in core/control/rust/tests/common/mod.rs gives back OSCAIRN_WORKER_BUDGET_US. The type check: cargo check --tests --target x86_64-pc-windows-msvc, with CC_, CXX_ and AR_x86_64_pc_windows_msvc set to scripts that only make empty output files. Configure with -DOSCAIRN_POSIX_HOST=OFF on the Mac to see the missing fixtures.

## Tried and ruled out
Unwinding by the tables on every allocation (fast_unwind_on_malloc=0): the stacks were right, but the tests became so slow that the control tests hit their 40 minute limit and tests with time bounds failed.

RUSTFLAGS in the CI job's environment: the plugin's build sets CARGO_ENCODED_RUSTFLAGS, and Cargo then ignores RUSTFLAGS, also when the encoded one is empty.

A lost wakeup between engine and worker as the cause of the lost voice: both sides have full fences, and this branch did not change them.

Reproducing the plugin group routing test's lost sound, seen twice on GitHub's x86-64 runners: 65 runs in an x86-64 container on a Mac, some under load, all passed. The cause is not known. The test now says which plugin lost blocks and why.

## Watch out
The Windows type check does not link and runs nothing. A Windows path from canonicalize has an extended-length prefix that does not survive being joined with a slash. Reading an environment variable allocates on Windows even when it is not set, so the audio thread must not be the first to read a setting.

Run a ported test by hand only with the environment CTest gives it: without the 50 ms allowance the voice test always failed in the container.

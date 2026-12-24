---
title: "After a big deletion, run the CI jobs that build named targets or sanitizers themselves: a full local build and test run stays green while they break"
author: Jacob
date: 2026-12-24
branch: opus-23-step5-delete-cpp
cost: { minutes: 155, tokens: 164060 }
id: l-c04fb907
scope: repo
status: active
src: agent
touches:
  - ".github/workflows/ci.yml"
  - hosts/plugin-clap/CMakeLists.txt
  - core/control/rust/tests/common/mod.rs
---

## Decided
After the C++ was deleted, the full macOS build and test run passed, and five CI jobs would still have failed. Each was found by running what the job itself runs: the DAW formats (Objective-C++ was enabled only by a deleted file, and the test host's helper program was built by nothing in that job), the recorded worker host transcripts, both sanitizers, and jobs naming a deleted target or test.
In the code: .github/workflows/ci.yml jobs daw-formats, rust-sanitizer, worker-replay, windows, standalone-launch.

A test that kills plugin workers while Performances open uses plugin copies in a folder of its own. When a worker dies as its plugin loads, the Session looks through the bundled folder and opens each plugin there in its own process; the fixtures' folder holds one that crashes on opening.
In the code: `bundle` in core/control/rust/tests/common/mod.rs, used in switch_stress.rs.

Under a sanitizer the scan helper's own tests, the sampler memory estimate and the memory lock check are left out: the helper's memory limit is below what a sanitizer takes, its memory counts as the workers', and the lock call does nothing there. The normal builds run them.

## Tried and ruled out
Taking the switch stress abort for a sanitizer finding: neither sanitizer reported anything; a debugger's backtrace showed the crash fixture being opened by the bundled plugin search, as the C++ would have done.

## Watch out
An abort loses the output the Rust test runner had captured. Run the one test with --nocapture to see its last words.
A Rust plugin library that is unloaded loses its descriptors, 372 bytes for the Motion Sequencer; the leak checker's list names the two host functions that ask for them.

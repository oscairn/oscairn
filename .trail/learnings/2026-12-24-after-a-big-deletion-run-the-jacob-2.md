---
title: "After a big deletion, run the CI jobs that build named targets or sanitizers yourself: a full local build and test run stays green while they break"
author: Jacob
date: 2026-12-24
branch: opus-23-step5-delete-cpp
cost: { minutes: 19, tokens: 0 }
id: l-5e036abb
scope: repo
status: active
replaces: l-c04fb907
src: agent
touches:
  - ".github/workflows/ci.yml"
  - core/control/rust/tests/common/mod.rs
---

## Decided
After the C++ was deleted, the full macOS build and test run passed, yet the DAW formats, worker vectors, Windows and both sanitizer jobs would have failed, and the launch job would have skipped a check without a word. Running each job's own commands, and looking up every target and test the workflows name, found them.
In the code: .github/workflows/ci.yml.

A test that kills plugin workers while Performances open needs plugin copies in a folder of its own: when a worker dies as its plugin loads, the Session opens each bundled plugin in its own process, and the fixtures' folder holds one that crashes.
In the code: `bundle` in core/control/rust/tests/common/mod.rs.

## Tried and ruled out
Taking the stress test's abort for a sanitizer finding: no report was made; a debugger's backtrace showed the crash fixture opened by the bundled plugin search.

## Watch out
An abort loses the output the Rust test runner had captured: run the one test with --nocapture.

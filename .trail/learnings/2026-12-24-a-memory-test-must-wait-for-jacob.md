---
title: A memory test must wait for released plugin workers to end before it counts
author: Jacob
date: 2026-12-24
branch: batch-1222g
cost: { minutes: 68, tokens: 210871 }
id: l-5f4adaf9
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/budget.rs
  - core/control/rust/tests/heap_growth.rs
  - core/control/CMakeLists.txt
  - core/CMakeLists.txt
  - core/engine/tests/worker_host.cpp
  - core/control/tests/vectors/answers.txt
  - core/engine/rust/src/lv2.rs
  - core/control/rust/src/session/performance/load.rs
---

## Decided
The test that opening Performances leaves no heap behind waits until the workers let go have ended, and only then counts the bytes held. A worker takes a while to end, so the Session drops it on a thread of its own, and until that thread is done its memory still counts as held. With the wait, eight runs in a row passed, with the same byte counts each time.

In the code: `Session::releases_ended` in core/control/rust/src/session/budget.rs, `let_go` in core/control/rust/src/session/performance/load.rs, core/control/rust/tests/heap_growth.rs.

## Tried and ruled out
- Reading the growth as a leak: about 760 KB more or less between rounds, in either direction, was a worker still ending, not memory lost per load.
- Waiting until the count stays still for a moment: it depends on timing, and a loaded machine could still fail it.

## Watch out
- One passing run says little here: before the wait, about half of the local runs failed.
- The replay on Windows does not see a test plugin's environment variables set by a transcript. The cause is not known; such transcripts are left out there (ui_tabs, control_not_blocked_app).

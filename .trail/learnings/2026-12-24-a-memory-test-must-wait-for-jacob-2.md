---
title: "A memory test must wait for released plugin workers to end, and on Windows a test plugin must read the process's own environment"
author: Jacob
date: 2026-12-24
branch: batch-1222g
cost: { minutes: 6, tokens: 34127 }
id: l-56c1e4d7
scope: repo
status: active
replaces: l-5f4adaf9
src: agent
touches:
  - core/package/rust/src/backup/tests.rs
  - core/clap-host/tests/Fixture.cpp
  - core/control/CMakeLists.txt
  - core/control/rust/src/session/budget.rs
  - core/control/rust/tests/heap_growth.rs
---

## Decided
The test that opening Performances leaves no heap behind waits until the workers let go have ended, and only then counts the bytes held. A worker takes a while to end, so the Session drops it on a thread of its own, and until that thread is done its memory still counts as held.

The test plugin reads the variables a Rust test sets while it is loaded from the process's environment on Windows. Rust's set_var changes that, not the C runtime's copy that getenv reads, so a plugin in the same process never saw them there. A plugin in a worker does, as the worker starts with them.

In the code: `Session::releases_ended` in core/control/rust/src/session/budget.rs, core/control/rust/tests/heap_growth.rs; `variable` in core/clap-host/tests/Fixture.cpp.

## Tried and ruled out
- Reading the heap growth as a leak: about 760 KB more or less between rounds, in either direction, was a worker still ending.
- Waiting until the count stays still for a moment: it depends on timing, and a loaded machine could still fail it.
- Leaving a transcript out on Windows because the variable "does not take hold": the cause above was behind it, and another test failed for the same reason.

## Watch out
- One passing run of the heap test says little: before the wait, about half of the local runs failed.
- Only three variables are read the new way (declared tabs, slow memory, one slow load). Another that a Rust test sets for a plugin in its own process needs the same.
- When this was saved, the Windows part had not yet run on Windows. The control_not_blocked transcripts are still left out there and could be tried.

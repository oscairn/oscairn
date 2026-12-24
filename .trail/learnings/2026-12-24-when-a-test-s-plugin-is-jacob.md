---
title: "When a test's plugin is replaced by a fixture, the recorded worker transcripts stay and its new path is compared as the old one"
author: Jacob
date: 2026-12-24
branch: batch-1222f
cost: { minutes: 100, tokens: 257777 }
id: l-a592e849
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker_host/mod.rs
  - core/log/rust/src/lib.rs
  - core/log/rust/src/tests.rs
  - devices/roland-fantom0/tests/fantom_start.sh
  - tools/ci-ctest-shard.sh
  - core/engine/tests/worker_transcripts.py
  - core/plugin-host/src/scan.cpp
  - core/control/rust/tests/packages_install.rs
---

## Decided
The worker transcripts recorded from the deleted C++ host name the plugin files the tests loaded. When the step sequencer and the delay became test fixtures, only those paths differed: with the old path put back, every hash was equal again on Windows and both Linux targets. So the comparison maps the fixture's path to the recorded one, and the recordings are untouched.

The log thread asks the engine for a worker's name through a function, so the name is read under the engine's own lock.

## Tried and ruled out
- Recording the vectors again: they hold what the C++ host did, and that host is gone.
- Only telling ThreadSanitizer of the lock: the last owner freeing the shared name was still reported, because the count of a Rust shared pointer is not seen either.

## Watch out
- A test that sends its error output to a file hides ThreadSanitizer's report: it prints "ok" and still fails. Run it with a log path for the sanitizer.
- The ordinary local test run compares no transcripts and has no sanitizer; only CI does.
- Opening a folder to set its time is refused on Windows without the backup flag.

In the code: MOVED in core/engine/tests/worker_transcripts.py; LogName and Held in core/engine/rust/src/worker_host/mod.rs; TSAN_OPTIONS=log_path=...; open_folder in core/control/rust/tests/packages_install.rs. (#441, #143, #541)

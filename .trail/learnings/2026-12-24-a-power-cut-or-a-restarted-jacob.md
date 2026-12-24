---
title: "A power cut or a restarted screen leaves things as they were: flushes come before the rename, and the engine's word wins on connecting"
author: Jacob
date: 2026-12-24
branch: opus-860-861-862-stage
cost: { minutes: 205, tokens: 672385 }
id: l-0dafcc44
scope: repo
status: active
src: agent
touches:
  - ui/src/tests/row.rs
  - core/control/rust/src/session.rs
  - core/control/rust/src/files/versions.rs
  - core/control/rust/src/session/packages_install.rs
  - core/control/rust/src/session/plugins.rs
  - core/control/rust/src/session/versions.rs
  - core/control/rust/src/files/library.rs
  - core/control/rust/src/files/repository.rs
  - core/control/rust/src/session/assets.rs
  - core/control/rust/src/session/packages_read.rs
---

## Decided
- A screen that connects takes what the engine says the knobs follow (part, page, lists) and asks what is being auditioned. It publishes its own view only where the engine's differs or the person changes something, because the engine may have played on while no screen was there.
- What is written beside its final place is flushed before the rename that gives it its name, and the folder after. A rename that survives a power cut is no use if what it names did not.
- An installed plugin or asset library waits aside until the new one is in place, and the engine's start puts it back. Flushing alone did not close that gap: the old one was removed first.
- Flushes stay off the Performance switch: only saves, exports, imports, installs and version moves flush.

## Tried and ruled out
- Flushing the saved folder after its rename: a cut between the two leaves a short file under a finished name.
- Testing the staged copy of a version move through the shared temporary home of that test module: another test removes it while this one runs.

## Watch out
- Tests that need plugin fixtures are skipped by a plain cargo test. Two socket tests had asserted the opposite of the "a client gone lets go of its notes" rule since that rule came in, and only the ctest environment showed it.
- Nothing outside a test can see a flush, so the control crate's own tests record them; integration tests and the plugin host crate cannot.

In the code: files/versions.rs (sync_tree, install_folder, settle_installs, flushed), ui/src/row.rs (follow, restoring), core/control/rust/tests/local_stream.rs. (#860, #861, #862)

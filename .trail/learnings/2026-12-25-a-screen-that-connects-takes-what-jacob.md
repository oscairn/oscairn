---
title: "A screen that connects takes what it shows as already told to the engine, and the engine's first word is checked against the windows over it too"
author: Jacob
date: 2026-12-25
branch: batch-1225a
cost: { minutes: 71, tokens: 333395 }
id: l-46bdcee2
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/rpc/apps.rs
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/performance.rs
  - core/control/rust/src/session/performance/load.rs
  - core/control/rust/src/session/timing.rs
  - core/control/rust/src/session/workers.rs
  - core/control/rust/tests/worker_deadline.rs
  - core/control/tests/transcripts/apps_engine_socket.txt
  - docs/control-protocol.md
  - core/control/rust/src/session/packages_install.rs
---

## Decided
- On connecting, the UI no longer sends the engine its view (the engine may have played on without a screen). It now remembers what it shows as the view already told, so a window opened over Play before the engine's first word is still told, and the first knob moves in the window instead of playing the sound.
- The engine's first word is compared with all that takes the knobs, windows over the screen included, not only with the screen's own lists.
- The library list keeps each item's document as saved, and works out which plugin version plays it at every query, each plugin once. A result kept with the item would be wrong as soon as a version is installed or removed.
- Branches stacked on commits of another open batch are assembled with that batch's own versions of those commits at the bottom, so a rebase drops them when it merges.

## Tried and ruled out
- Taking the three failing UI tests for stale request counts: a request was missing because the product no longer sent it.
- Two commit ranges in one cherry-pick: git joins what they exclude, and the first range was left out without a word.

## Watch out
- Two branches can each add a method of the same name to one type and merge without a conflict; only the compiler says so.
- The fit estimate had no test that it prices the version that plays; it has one now, and it is skipped without the plugin fixtures.

In the code: `ui/src/shell.rs` (`view_lists`, `view_unknown`, `wants_lists`, `show_view`), `ui/src/tests/tempo.rs`, `core/control/rust/src/session/compat.rs` (`Played`, `with_newer`), `core/control/rust/src/session/budget.rs` (`sharing_of`), `core/control/rust/tests/versions.rs`. Issues #861, #893, #895.

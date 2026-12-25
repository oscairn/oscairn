---
title: "Assembling a batch: branches that pass alone can fail together, and cargo test does not run the checks that show it"
author: Jacob
date: 2026-12-25
branch: batch-1224a
cost: { minutes: 54, tokens: 286423 }
id: l-da16f52c
scope: repo
status: active
src: agent
touches:
  - ui/src/tests/home_apps.rs
  - os/buildroot/package/oscairn-ui-crates/crates.inc
  - os/buildroot/package/oscairn-ui-crates/oscairn-ui-crates.hash
  - ".github/workflows/ci.yml"
  - CMakeLists.txt
  - core/control/rust/src/session.rs
  - core/engine/rust/src/graph.rs
  - docs/architecture.md
  - docs/control-protocol.md
  - docs/profile.schema.json
---

## Decided
- A batch of branches written side by side is checked after assembly with more than `cargo test` and clippy: also the script-only ctest entries (the crate list check, the session and image scripts, the FANTOM start and installer scripts), and the UI's app tests and the compositor in a Linux container, since the app host's limits and scores are Linux-only code.
- Where two branches fixed the same thing, one is kept whole and the other's commit dropped, not both merged: the compositor's frame callback cap is 32 per surface (the app host and compositor issue), and the soak audit's separate cap of 64 was dropped as the same fix.
- Where two branches added the same field (a window's process in the compositor's message), the earlier one's code is kept and the later one's use of it is put on top.

## Tried and ruled out
- Taking a clean cherry-pick as proof: two faults came from picks that merged without a conflict. A test that started `/bin/sh` as an app waited for ever once another branch made the host refuse a program outside its app's folder. The device's crate list still named the software renderer after another branch vendored it.

## Watch out
- A test that waits on `accept()` for a host that is never started hangs, it does not fail: stop the run and read which test was "running for over 60 seconds".
- The learning on the soak bounds still says 64 callbacks per window; the code has 32.
- In a container, a test run straight from the container's first process shares its process group with pid 1, which the "tile brings its window forward" test takes for another program. It failed once that way and passed when run under `timeout`; the cause was not confirmed.
- The audio host's clippy fails on Linux on three unused imports that were there before the batch.

In the code: `os/scripts/ui-crates.py --check`, `ui/src/apps/host.rs` (`inside`, `MOST_PROCESSES`, `front`), `ui/compositor/src/server.rs` (`MOST_CALLBACKS`), `ui/src/tests/home_apps.rs`, `hosts/audio/rust/tests/cpal_live.rs`.

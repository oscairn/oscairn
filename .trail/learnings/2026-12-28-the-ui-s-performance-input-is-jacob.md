---
title: "The UI's performance input is a lossy ring the audio thread writes and each reader follows by cursor, and its flood test asserts no block time"
author: Jacob
date: 2026-12-28
branch: opus-398-ui-perf-input
cost: { minutes: 23, tokens: 212989 }
id: l-f41fd29c
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/live_input.rs
  - core/control/rust/tests/ui_performance.rs
---

## Decided
- `ui.performance` (RFC 0048 step 7a, #398) is a polled read like `ui.read`, not a subscription topic: each UI keeps its own `since` cursor, so several UIs read one ring without per-client state in the engine.
- Each note is one atomic word in a 256-slot ring, tagged with its sequence; a slot overwritten while a reader goes is counted in `dropped`, never torn. Wheels and pedals are one word per controller and channel (a stamp and the value), the latest across the channels the part hears.
- `held` comes from the existing per-input key bits, which carry no channel, so a key held on a channel the part does not hear still shows if it is in range. Documented, not widened.

## Tried and ruled out
- A wall-clock bound on the slowest block during the flood: debug blocks of 200 events take about 8 ms with a one-off 85 ms scheduling spike, so any bound is flaky. The test proves zero allocation and that every note is either given or counted lost; the no-wait guarantee is structural (the writer touches atomics only).
- A filter turning a future cursor into "now": the range from it is empty and the reply returns the head anyway, so it changed nothing and was removed.

## Watch out
- Without CMake, the fixture for OSCAIRN_TEST_PLUGIN can be the Rust Basic Synth built with cargo, wrapped in a minimal macOS bundle (X.clap/Contents/MacOS/<binary> plus Info.plist). A bare .dylib breaks the store-build lib test. With that fixture `tests/shared_costs.rs` fails on a clean HEAD too (voice cost ratio about 0.47), so it is not a regression.

In the code: core/control/rust/src/session/live_input.rs (LiveInput::take, notes_since, Session::ui_performance), rpc.rs "ui.performance", tests/ui_performance.rs.

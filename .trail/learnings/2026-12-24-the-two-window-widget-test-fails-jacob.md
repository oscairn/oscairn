---
title: "The two-window widget test fails on a heavily loaded machine because a widget's trial frame is timed by the wall clock, not because of the change under test"
author: Jacob
date: 2026-12-24
branch: opus-stage-soak-leaks
cost: { minutes: 98, tokens: 81084 }
id: l-81579c17
scope: repo
status: active
src: agent
touches:
  - docs/fantom-0.md
  - ui/src/widgets.rs
  - ui/src/tests/widget_windows.rs
---

## Decided
A failure of the UI test that gives two windows their waiting widgets is first checked against the machine's load. Under a load average of 75 to 90 the test binary built without the change failed 8 of 8 runs and the one with it 7 of 8, run alternately. It was left as it is and reported, not fixed in the soak pass.

## Tried and ruled out
- Blaming the change by running "with" and "without" one after the other: five runs lined up with the builds by chance (load comes in waves), and bisecting inside the change showed an inert counter "failing" too. Only alternating both binaries in the same minutes settled it.
- A stale widget verdict file in the data folder: there was none.

## Watch out
- The place it fails moves (either widget, either assertion), which is the sign of the timing cause.
- A plain `cargo test` in ui/ uses the real HOME and so the real data folder; ctest sets an isolated one. Set HOME, OSCAIRN_DATA_HOME and OSCAIRN_CONFIG_HOME (keeping RUSTUP_HOME and CARGO_HOME) when running by hand.

In the code: ui/src/widgets.rs (`checked_frame`, FRAME_CAP in tests, MOST_FRAME), ui/src/tests/widget_windows.rs (`every_window_gets_the_widgets_it_waits_for`).

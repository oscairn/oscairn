---
title: "Tests of a stepped encoder and the popup's parameter text pass only when they really run: set the fixture, assign at the Performance, answer every parameter li…"
author: Jacob
date: 2026-12-26
branch: opus-929-stepped-knobs-popup
cost: { minutes: 109, tokens: 199915 }
id: l-9e5358bc
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/controller_input.rs
  - core/control/rust/tests/controller_input.rs
  - docs/fantom-0.md
  - docs/rust-ui.md
  - ui/src/shell.rs
  - ui/src/tests/popup.rs
---

## Decided
The encoder test assigns its knobs at the Performance level (part 0), and the popup test's fake engine answers every params.list with the parameter list, not only the first one it sees.

## Tried and ruled out
- Reading a quick pass of the control test as proof. Without OSCAIRN_TEST_FIXTURE_V1 the test returns early and passes in 0.00 s. Build the fixture with CMake and point the variable at it.
- Giving the knobs a part's own assignment. `controller_control` played nothing (`touched` stayed empty), so the parameter never moved.
- Answering only the first params.list in the popup test. Another part of the shell asks for the same node's list too, and the popup's own request got `{}`, so the bar never snapped.

## Watch out
`Fixture::reply` already pumps the shell. A second `f.pump()` after it waits for an event that never comes and times out.

In the code: core/control/rust/tests/controller_input.rs `an_encoder_steps_a_stepped_parameter`; ui/src/tests/popup.rs `asked`, `a_control_on_one_parameter_shows_its_text_and_step`; fixture: `cmake --build build --target kick-clap-fixture-normal`, then OSCAIRN_TEST_FIXTURE_V1=build/core/clap-host/tests/kick-clap-fixture-normal.clap.

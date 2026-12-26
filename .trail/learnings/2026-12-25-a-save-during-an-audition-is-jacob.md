---
title: A save during an audition is allowed and stopping then shows unsaved; only a save of the set-aside side of a comparison is refused
author: Jacob
date: 2026-12-25
branch: opus-880-881-883-888-stage-hw
cost: { minutes: 47, tokens: 368098 }
id: l-b1aa4bfa
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/switch_input.rs
  - docs/control-protocol.md
  - core/clap-host/rust/src/state.rs
  - core/control/rust/src/files/signing.rs
  - core/control/rust/src/files/versions.rs
  - core/control/rust/src/rpc.rs
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/audition.rs
  - core/control/rust/src/session/library.rs
  - core/control/rust/src/session/packages_read.rs
---

## Decided
A save while a Sound or Performance is being tried goes through, as edits made meanwhile already belong to the tried item. What stopping puts back is marked unsaved when the save wrote its files, and a tried Performance's save no longer leaves the open one pointing at the tried one's folder. While side a of a version comparison plays, a save is refused, because side a is the open Performance under the tried item's name and the save would write over the tried item's library entry.

In the code: `core/control/rust/src/session/audition.rs` (`saved_in_audition`, `no_set_aside_playing`).

## Tried and ruled out
- Refusing every save during an audition: a DAW saves its project through the same Session call and must not fail because something is being tried.
- Taking out the USB audio path's own easing of the step an input makes at a handover, now that the engine ramps an input over a Performance switch: an edit committed without a ramp still steps there, and the USB test caught it.

## Watch out
- The control tests skip silently when a fixture's variable is missing, and a skipped test passes. Two "passing" runs here had not run: check with --nocapture that a test is not skipped before counting it, or before trusting that it fails without a fix. Variable names have digits in them (OSCAIRN_TEST_FIXTURE_V1).
- A replay of the FANTOM profile's recorded C++ answers is keyed by the profile's text, so a new field must be left out of the question and tested on its own.

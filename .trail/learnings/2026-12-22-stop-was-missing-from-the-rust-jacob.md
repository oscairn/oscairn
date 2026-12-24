---
title: STOP was missing from the Rust control layer though the C++ had it; checked on the unit with the right keys
author: Jacob
date: 2026-12-22
branch: opus-565-stage-behaviors
cost: { minutes: 89, tokens: 303230 }
id: l-867a4453
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session.rs
  - core/control/tests/transcripts/stage.txt
  - docs/fantom-0.md
---

## Decided
- #565's STOP and per-part pedal were already in the C++ Session. The gap was the Rust Session, which dropped every stop for note effects and did not know the panel's PLAY and STOP at all. A transcript recorded from the C++ now holds both to one behavior.
- A stop event sent straight to a pooled or shared-context plugin is refused, as in the C++: note effects are never one of those.
- The MODX was not timed (none at hand); the docs say so instead of guessing.

## Watch out
- The Rust Session still ignores the panel's RECORD, which the C++ turns into a take.
- A render's silent flag, not its hash, is what a transcript checks on every machine: ring out first, then render one block for the claim.
- ST Final's Arp answers only keys 84 to 96, Pad 48 to 60 and Pad 2 61 to 79; other keys show nothing about STOP or the pedal.
- The Performance list is read when the app connects, not when a Setlist opens, so its 0.9 s is not Setlist load time.

In the code: core/control/rust/src/session.rs stop_note_effects, session/controller_input.rs controller_control, core/control/tests/transcripts/stage.txt, docs/fantom-0.md "Switch and Setlist load times".

---
title: "The organ has no sound contexts, so organ-to-organ switches never prepare sounds beside; the keyboard path still did not stick on the Mac, and an undo no longe…"
author: Jacob
date: 2026-12-28
branch: opus-959-organ-beside
cost: { minutes: 16, tokens: 148056 }
id: l-db376a63
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/undo.rs
  - core/control/rust/tests/pads.rs
  - core/control/rust/tests/switch_stuck_notes.rs
---

## Decided
An undo that puts back another pad map keeps the held pads, as set_pad_map and a Performance switch already do: a pad's release ends the note it started. Before, the undo reset the held-pad list and the note stuck.

## Tried and ruled out
Same-plugin fast switches with Basic Synth (sounds prepared beside, so take_notes, ring_out and choke_retiring all run): A -> B, A -> B -> C, A -> B -> A, A -> B -> C -> A, pedal held, no block between, keys let go and others pressed between switches, in the engine, workers and hosts placements. None stuck. The real organ (plugins/organ built locally, through the Rust Session on the Mac): organ -> synth -> organ, organ -> organ with another state, A -> B -> A -> B, pedal on or off. None stuck either.

## Watch out
The organ has no oscairn.sound-contexts extension, so the beside path (and its choke of tails from two Performances ago) never runs for organ-to-organ switches; an organ switch is a fresh or warm instance with the old one ringing out on draining connections. The organ also ignores CC 120/123 and a note-off with key -1: it ends notes only by key. If keys stick on the unit again, get session.status ringOut counts right after.

In the code: core/control/rust/src/session/undo.rs (pad-map undo); tests core/control/rust/tests/pads.rs (a_pad_held_through_an_undo_of_the_pad_map_ends_its_note) and core/control/rust/tests/switch_stuck_notes.rs (keys_held_through_fast_same_plugin_switches_end_when_let_go).

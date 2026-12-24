---
title: "Stage-stability audit: plugin hosts reuse freed core slots, an ignored MIDI input still lets go, the device never gets a sample that is not finite; denormals a…"
author: Jacob
date: 2026-12-24
branch: opus-stage-switch-audio
cost: { minutes: 15, tokens: 82055 }
id: l-0f9d8c9b
scope: repo
status: active
src: agent
touches:
  - hosts/audio/rust/src/audio_host/callback.rs
  - core/control/rust/src/session.rs
  - core/engine/rust/src/worker_host/mod.rs
  - core/engine/rust/src/worker/mod.rs
---

## Decided
- A plugin host's audio thread is pinned to one of the workers' cores by its slot number, fixed when the process starts. New hosts take the lowest free slot, freed when a process ends, so the live set stays spread over the cores.
- Events from an ignored MIDI input are dropped except what lets go: note off, choke, and the sustain pedal lifted.
- The device callback zeroes samples that are not finite. It is the only place that covers device inputs and played recordings, which pass no plugin's output guard, and it leaves the Session's and graph's exact outputs alone.

## Tried and ruled out
- Releasing everything with all notes off when an input comes to be ignored: the host also ignores duplicate inputs by itself when a device appears, so plugging one in mid-song would cut every note.
- A hard clamp at the device: it would change float output above full scale for anyone recording it; only non-finite samples are replaced.
- Setting flush-to-zero in this pass: it changes the last bits of tails, so real-time and offline renders would differ; asked of the owner in issue 867.

## Watch out
- The workspace builds with panics as aborts, so the device callback's catch of a panic does nothing in the shipped engine (issue 868).
- The audio host crate is not in the core workspace and its ctest exists only with the engine build option; run cargo test in its own folder.
- Slots pick a core by count, not by cost: two heavy chains can still share one (issue 865).
- The pool's fix for the reset after a lost block is in pull request 850, not on main.

In the code: core/engine/rust/src/worker_host/mod.rs (SLOTS, take_slot, free_slot, Process::drop), core/engine/rust/src/worker/mod.rs (audio_thread_mask), core/control/rust/src/session.rs (lets_go, process_with), hosts/audio/rust/src/audio_host/callback.rs.

---
title: "A slow plugin is never restarted, and a burst takes notes only when that saves its block"
author: Jacob
date: 2026-12-22
branch: opus-195-204-rt-guard
cost: { minutes: 30, tokens: 339542 }
id: l-eb4be45c
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/budget.rs
  - core/engine/rust/src/notes.rs
  - core/engine/rust/src/route.rs
  - docs/rfcs/0045-audio-scheduling-on-small-devices.md
  - core/CMakeLists.txt
  - core/engine/rust/src/timing.rs
  - core/engine/rust/src/worker_host/audio.rs
  - core/engine/rust/src/worker_host/face.rs
  - core/engine/rust/src/worker_host/ffi.rs
  - core/engine/rust/src/worker_host/mod.rs
---

## Decided
- A worker is stuck only when a block waits past the hang limit and no plugin of that worker was handed a block meanwhile. The engine hands a plugin a new block only once its last is done, so a hand-over is proof of progress and needs no new counter on the audio thread.
- What a note costs to start is kept apart from what it costs sounding, and counted against the time before a miss, not the soft limit: it is gone with the block, so fading notes for it would only thin the sound afterwards.
- For a burst, notes are choked, since a fade frees nothing in time; the host does it for plugins that give up their own voices too, as their new limit acts a block late.

## Tried and ruled out
- Judging each plugin's block alone against the hang limit: three plugins of 110 ms each in one worker look hung while all are being served.
- Choking for each struck note as it is admitted: a chord too large to save took held notes one by one and lost its block all the same. The notes still to start in the block are counted first, and nothing goes unless all that may go is enough.
- Learning the start cost from one block: a sound's first use is slow for other reasons. The median of three.

## Watch out
- A plugin too slow for a shared worker now stays there; the plugins rendered after it may be silenced with it until voices are shed.
- A test plugin model must fade over a real 5 ms (240 frames), not less than a block, or faded notes seem to free time at once.
- A rule checked both when counting and when choosing hides one missing check behind the other: break each alone.

In the code: Process::supervise and Node::trouble (core/engine/rust/src/worker_host), Budget::burst (budget.rs), Step::start_cost (notes.rs), Zones::starts (route.rs).

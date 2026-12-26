---
title: "Late audio callbacks are left out of the clock that follows Link, because averaging them in moved the beat"
author: Jacob
date: 2026-12-25
branch: opus-66-ableton-link
cost: { minutes: 109, tokens: 78386 }
id: l-5c541f30
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/link.rs
  - core/control/rust/src/link/tests.rs
---

## Decided
A callback far from its predicted time is not counted when the block times are smoothed: the system held it up, and it says nothing about the sound card's clock. Many in a row mean blocks were really lost, so the smoothing starts again.

In the code: `Follower::block`, `LATE` (1 ms), `MOST_LATE` (16).

## Tried and ruled out
Smoothing alone. It hides one callback 3 ms late, but a burst on a loaded machine moved the beat 0.6 ms, past the limit where the transport jumps.
Blaming the reference program for that step: its own timeline was straight, and both Oscairns had moved.

## Watch out
The unit tests passed with this fault. It showed only against Ableton's own library while the machine was busy, so repeat that check under load.
A steady offset there is mostly the test's timer waking late: record how late it wakes before looking for a fault in the engine.

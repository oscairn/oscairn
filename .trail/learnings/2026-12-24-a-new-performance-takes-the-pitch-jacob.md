---
title: "A new Performance takes the pitch bend and wheels where they are, and what must put them back to rest"
author: Jacob
date: 2026-12-24
branch: opus-stage-critical-audio
cost: { minutes: 1, tokens: 2454 }
id: l-f6b3b036
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/route.rs
  - core/engine/rust/src/run.rs
---

## Decided

A new Performance takes pitch bend and the wheels at their present positions, as a hardware keyboard does. Issue 866 left it open: that, or starting centered. A plugin it loads is told where they are at the start of its first block; one it keeps holds them. A panic is the exception: it resets every plugin, so everything is at rest until a wheel moves.

Only controls that were really moved are sent, never a blanket reset of all channels: a plugin may have learned one of those controllers for something else, and would lose the setting its state holds.

In the code: the last value a connection sent on is in its ledger (`Controls` in `core/engine/rust/src/route.rs`); where each input left its controls is in the plan's run (`Positions` in `core/engine/rust/src/run.rs`); the checks are in `core/control/rust/tests/switch_wheels.rs`.

## Tried and ruled out

- Settling only the connections that leave the plan. A plugin kept through a switch is handed the old connection's ledger, so its connection never leaves; if its new part ignores the wheel, the old bend stayed. The ledger is also settled when what the connection receives changes.
- Marking every plugin that comes back as possibly bent on every channel. That is the blanket reset above.
- Tests that let the wheel go before a plugin comes back: the released wheel's own position is sent anyway and hides a missing settle. They bring it back to a part that takes no bend.

## Watch out

- A plugin kept warm between Performances is reset when it is taken over, which puts its wheels at rest, but the worker host's memory of what to replay after a crash was not cleared by that reset. It is now.
- The recorded engine run digests each plugin's activity as raw bytes, padding too: a new field in the padding changes the vectors on its own.
- Soft and sostenuto pedals are still not lifted when a connection leaves the plan; only the sustain pedal is.

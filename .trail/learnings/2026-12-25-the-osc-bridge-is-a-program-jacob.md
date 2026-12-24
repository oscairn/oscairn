---
title: "The OSC bridge is a program of its own that may only play, so plugin parameters are reached through controls"
author: Jacob
date: 2026-12-25
branch: opus-43-osc-bridge
cost: { minutes: 9, tokens: 243650 }
id: l-d57eac64
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/bin/oscairn-osc.rs
  - core/control/rust/src/lib.rs
  - core/control/rust/src/osc.rs
  - core/control/rust/src/rpc.rs
  - core/control/rust/tests/osc_bridge.rs
  - docs/README.md
  - docs/osc.md
  - docs/rfcs/0003-control-api.md
  - docs/roadmap.md
---

## Decided
The OSC bridge runs as a separate process and is a client of the engine's local socket, so nothing a network sends is parsed beside the audio, and neither host shell had to change.
It offers the Play permission's methods and no others, as the owner decided for unauthenticated OSC on 2026-11-07 (RFC 0039). That overrides RFC 0003's first sketch, which set plugin parameters by node and number: setting a parameter is Edit's. A part's level or a parameter is reached through a control assigned to it.
One request waits for its answer before the next is sent, so a flood piles up in the UDP socket's buffer and is dropped there, not in the engine.

## Tried and ruled out
Limiting the bridge to a fixed number of messages a second by waiting (by reasoning, not measured): at a steady excess the system's UDP buffer fills first, and every note then plays late by all that is in it.

## Watch out
A UDP client can lose a note's end; panic is the way out, and the bridge does not end held notes when it stops.
A mutation that keeps the bridge running after its engine is gone makes its unit test hang instead of fail.
In the code: core/control/rust/src/osc.rs, core/control/rust/src/bin/oscairn-osc.rs, docs/osc.md; the address table there is checked against the code.

---
title: "Ableton Link is a small Rust peer of our own, a device setting that is off by default and never restored from a backup"
author: Jacob
date: 2026-12-25
branch: opus-66-ableton-link
cost: { minutes: 1, tokens: 3359 }
id: l-7192ddb6
scope: repo
status: active
src: agent
---

## Decided
Link is written in Rust after Ableton's source instead of wrapping their C++ library, because the C++ is being deleted and the device builds are offline with no new dependency. The protocol is a state machine without sockets or a clock, so three peers, lost messages and hostile ones are tested in a simulated network.

It is a device setting, chosen per network interface, not a Performance's and not a clock source: it lies over the internal clock, and a MIDI clock wins. The setting is left out of backups on purpose, though a new settings file normally belongs in three lists, because restoring must never open a port on the network.

A tempo that comes from opening something (a Performance, the end of an audition) is taken only while alone in the session; a tempo the player sets goes to everyone.

In the code: `core/control/rust/src/link/peer.rs`, `link.rs`, `session/link.rs` (`open_tempo`), `Transport::follow_link`.

## Tried and ruled out
Storing an opened Performance's tempo and letting the next service pass it on. If the device joined a session in between, that tempo was pushed on everyone there. The check for others and the change are now one step under Link's lock.

Following each callback's own time. One callback three milliseconds late made the beat jump; the times are smoothed first.

## Watch out
Link sends whole microseconds a beat, so two peers at 140 BPM differ in the fifth decimal: compare tempos with a tolerance.
Tests over the loopback meet each other and any Link app on the computer, so they run one at a time. Ableton's own peer announces itself on every interface: run it in a container without a network.

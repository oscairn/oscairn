---
title: "A pad held through a Performance switch was forgotten, so its note stuck on the outgoing Performance; the keyboard and pedal paths were checked and are sound"
author: Jacob
date: 2026-12-28
branch: opus-959-stuck-notes
cost: { minutes: 32, tokens: 286781 }
id: l-3b59cd1b
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/switch_stuck_notes.rs
  - core/control/rust/src/session/performance/load.rs
  - core/control/rust/src/session/undo.rs
---

## Decided
Opening a Performance no longer forgets the pads held at that moment. Before, open() reset the held-pad list, so letting a pad go after a switch sent no note off. The outgoing plugin kept the note held and rang until ring-out's 2-minute limit for held notes, or until a later switch gave up the old tails first. That matches the "stuck until a third switch" report in issue 959. A held pad's release now plays the key it started, and that key reaches the outgoing node through its carried-over (draining) input, as a key's release does.

## Tried and ruled out (in process, engine, workers and hosts placements, Basic Synth that sustains while held)
None of these left a note stuck once keys and pedal were up: A -> B, A -> B -> C, A -> B -> A and A -> B -> A -> B, with the same plugin (sounds prepared beside) or other plugins; keys held through the switches or let go between them; the pedal held through them; a CPU budget (steps, fades); OSCAIRN_SHARING=memory with 2-3 parts on one instance; neighbors prepared ahead as the Setlist does; two opens with no audio block between (the first plan never adopted); a Transpose ahead of the synth, which the next Performance takes over (the engine's adopt() releases the notes of connections that go).
Also not the cause by reading: MIDI inputs reopen only when hardware ports change; the FANTOM link reader drops keys only while it settles after the link reopens; a lost worker block resets its plugin.

## Watch out
The device report named the organ's keys, not pads. If keys stick on the unit again, the keyboard path was not reproduced on the Mac. An undo that changes the pad map still forgets held pads (same pattern, not a switch).

In the code: core/control/rust/src/session/performance/load.rs open() (the held_pads reset removed); core/control/rust/src/session/undo.rs (pad-map undo still resets them); test core/control/rust/tests/switch_stuck_notes.rs (needs OSCAIRN_TEST_PLUGIN; OSCAIRN_VERSIONS_WORKER for the worker placements).

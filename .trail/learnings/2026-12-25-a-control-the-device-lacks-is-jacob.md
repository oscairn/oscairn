---
title: "A control the device lacks is worked out by the screen, and playing a send, bypass or the transport stays the Performance's own"
author: Jacob
date: 2026-12-25
branch: opus-64-perf-ui-controls
cost: { minutes: 104, tokens: 789107 }
id: l-5e4a4118
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/rpc/assignments.rs
  - core/control/rust/src/rpc/controllers.rs
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/assignments.rs
  - core/control/rust/src/session/controller_input.rs
  - core/control/rust/src/session/performance.rs
  - core/control/rust/src/session/performance/import.rs
  - core/control/rust/src/session/performance/load.rs
  - core/control/rust/tests/assignment_targets.rs
  - docs/control-protocol.md
---

## Decided
The Panel screen finds the assignments this device has no control for by comparing the Performance's assignments with the list of the device's controls. The engine's list of controls gained no field: its answers are compared with recorded ones, and every client would have to know the new kind of row.
A send, a bypass and the transport can be assigned by the Performance only, not by a Sound, since a Sound has no sends and must not stop the song. The transport is a button's or footswitch's, as Panic is, because a knob has no press.
An import brings the other Performance's assignments only with all of it, and only for controls this one leaves free, so a control never changes under the player; each one left alone is named in a note.
Learn on the Panel is a mode for one control, not a cursor that follows whatever moves: the knobs that move the cursor are controls too, and would drag it along.
## Tried and ruled out
Checking a send by the level the control layer reports after its tick. It passes with the immediate path removed, as the tick writes the gain too; the test has to listen before the control thread takes the move.
## Watch out
A bypass goes through a new graph plan, so it is not heard at the next block as a send is.
A message that lists what is accepted is in two records of the replay: the transcript and the answers file.
In the code: core/control/rust/tests/assignment_targets.rs, ui/src/panel.rs (add_missing, controllers), core/control/tests/transcripts/physical_controls.txt, core/control/tests/vectors/answers.txt.

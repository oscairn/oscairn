---
title: "A UI that connects while the engine opens the last Performance: subscribing is never refused, and what was refused is asked again once the load is over"
author: Jacob
date: 2026-12-26
branch: opus-920-startup-busy-meters
cost: { minutes: 14, tokens: 220372 }
id: l-f2602fd1
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/local_socket.rs
  - ui/src/shell.rs
  - ui/src/shell/wait_glue.rs
---

## Decided
Subscribing changes only the connection's own state, so the engine answers it all through a long request, also in the stretches where the Session is not lent out. It takes the change sequence from when the long request began, so whoever subscribes during a load hears the load's own graph change once it ends.
The UI says nothing about a refusal the player did not cause. It keeps what was refused and asks again when the engine says the long request is over. The Library's own reads use the timer its list already had.
An undo or redo the player pressed still says that the engine is busy; only the read of what undo names is silent.

## Tried and ruled out
Letting the UI tell its memory during a load: it changes the memory budget the load is reading, so it stays refused and is asked again.
Taking the change sequence at the time of the subscription: outside the lent stretches there is no Session to read it from.

## Watch out
A test that sends a status right after the end of the load hides a missing retry, as a status also asks the Performance again. Check the retry before any status.
Not seen on the device when saved; proven with a fake engine on the UI's side and the real local server on the engine's.

In the code: `CONTROL_FREE` and `run_sequence` in core/control/rust/src/local_socket.rs, `ask_setup` and `refused` in ui/src/shell.rs, `busy_over` in ui/src/shell/wait_glue.rs. Issue #920.

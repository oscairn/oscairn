---
title: "A note for one part is matched by the node its input wire feeds, not by the zone's part, which default part wires leave at 0"
author: Jacob
date: 2026-12-29
branch: opus-985-app-routing
cost: { minutes: 25, tokens: 232664 }
id: l-d0b21d38
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/local_socket.rs
  - core/control/rust/src/rpc.rs
  - core/control/rust/src/rpc/apps.rs
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/controller_input.rs
  - core/control/rust/src/session/parts.rs
  - core/control/rust/tests/app_sources.rs
  - core/control/rust/tests/common/mod.rs
  - core/control/rust/tests/graph_audio_routing.rs
  - core/control/rust/tests/graph_effect_contexts.rs
---

## Decided
notes.send's `part` (#985) is resolved in the Session to the nodes the part's own Notes wires from the graph input reach, and the event carries that node ID to the run block. The run block passes an input event to a note connection only when the destination's node (the step's id, or the shared-engine context's id on that channel) is the target.

## Tried and ruled out
Matching on `Zone::part`: a part's input zones carry its ID only when the part sets devices, a note limit, reserve, priority, pedals or functions (input_zones). A default part has no zones at all, so a targeted note reached nothing. Pushing a zone with the part ID onto every part wire was dropped: the voice budget groups entries by zone part and plan peers share a note limit by it, so every Performance's budget grouping would change.

## Watch out
Part ID 0 means "no target" in the note queue and is refused by notes.send. A part whose input is another part (arranger tracks) has no wire from the input and is refused.

In the code: Session::note_to_part (session.rs), Run::prepare's target check (engine run.rs), input_zones (session/parts.rs).

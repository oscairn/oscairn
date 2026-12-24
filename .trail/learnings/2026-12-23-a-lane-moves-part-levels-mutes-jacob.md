---
title: "A lane moves part levels, mutes and sends as live gains in the engine, not as events to the Session"
author: Jacob
date: 2026-12-23
branch: opus-818-812-polish
cost: { minutes: 85, tokens: 803418 }
id: l-1f72e0a1
scope: repo
status: active
src: agent
touches:
  - ui/src/shell/apps_glue.rs
  - core/engine/rust/src/run.rs
---

## Decided
- A lane's control reaches a part's level, mute or send as the route's live gain. The audio thread builds a curve for each such gain, sample by sample, ramped over 3 ms from the lane's point. The length is fixed so the sound does not depend on the block size.
- A muted fader is handed to the engine as its level negative, so a lane that lifts the mute knows the level under it. Every writer of a fader's slot must do this.
- Whichever moved last, the lane or the person, holds the gain. The Session's own values never follow the lane, so scenes, files and undo hold no modulation.
- A lane whose plugin hears the part it would move is left out by the planner, not refused by the Session: that fader then follows only the knob.
- The offer to let the next song go stays first in the shell's queue until it is answered. It is put after any engine event once nothing else is over the screen, so a quit question or a change of screen only delays it.

## Tried and ruled out
- Refusing a lane that would close a loop through a gain: the wiring can change after the assignment, and the edit would then fail for a reason unrelated to it.
- Letting such a route be mixed inside a worker group: the worker has only linear gains, not the curve.

## Watch out
- Live gains get their slots only after a Performance is published, so the lanes' gains must be staged again after the load's wires are compiled. Without it a loaded lane moves nothing until the next edit.
- Meters of an empty bus on a wire's way still show the parts' own levels under a lane, and morphs follow only the knob.
- A test that fixes live_from for every block hides the gain's movement, because the graph normally writes the last value back.

In the code: core/engine/rust/src/gain_lanes.rs, plan.rs, Session::laneGains (parts.cpp, controls.rs), ui/src/shell/apps_glue.rs ask_app_offer.

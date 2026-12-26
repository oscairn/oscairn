---
title: "A lane may move the plugin whose sound it follows, a fixed 512 samples late, found by the planner and never a setting"
author: Jacob
date: 2026-12-26
branch: opus-889-890-engine-ui
cost: { minutes: 44, tokens: 390110 }
id: l-32c16fcc
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/plan.rs
  - core/engine/rust/src/run.rs
  - core/control/rust/src/session/assignments.rs
---

## Decided
- An envelope follower's lane on the synth it hears cannot arrive in the same block, so its events arrive exactly 512 samples after they were sent, whatever the block size. 512 is the longest block any host gives the graph; the DAW plugin's slices went from 1,024 to 512 for this. A graph made for longer blocks refuses such a lane.
- The planner decides which lanes are late at every commit: those whose target's sound reaches the lane's plugin, through audio, or notes and then audio. There is no setting, so nothing is saved and rewiring keeps it right.
- A loop back through notes only or through other lanes stays refused, as before.
- Events on their way are carried to a new plan only while the same lane still reaches the same parameter the same way. Otherwise a point sent before a lane was taken away would land after the Session had put the parameter back, and stay.
- What a morph moves, and part levels, keep the older rule: where they would loop they follow only the knob.
In the code: hears and `delayed` in core/engine/rust/src/plan.rs, LANE_DELAY, Delayed and keep_point in run.rs, check_control_loops in the control layer.

## Tried and ruled out
- A delay of one block, or of the longest block the graph allows: the sound would then depend on the host's block size.
- Counting a path of notes alone as following: a sequencer driven back by the synth it plays would no longer be refused, and that is no follower.

## Watch out
- The recorded planner digests hold the old refusal, so the replay reads its inputs with the delay off.
- A panic drops the late events that fall in its block, as it drops same-block ones.

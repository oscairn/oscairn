---
title: "A lane moves a morph by one curve for each thing its two scenes hold differently, and a loop there is left out rather than refused"
author: Jacob
date: 2026-12-24
branch: opus-828-829-838-859-ui
cost: { minutes: 66, tokens: 714692 }
id: l-e04612eb
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/controls.rs
  - core/control/rust/src/session/meters.rs
  - core/control/rust/src/session/parts.rs
  - core/control/rust/src/session/performance/load.rs
  - core/control/rust/src/session/scenes.rs
  - core/control/rust/tests/control_source.rs
  - core/engine/rust/src/graph.rs
  - core/engine/rust/src/plan.rs
  - core/engine/rust/src/plan_diff.rs
---

## Decided
- A morph under a lane's control is flattened, like the rest of the control tree, into one target for each thing its two scenes hold differently, each with a curve from one value to the other. The audio thread then needs nothing new: it already follows curves and live gains at the lane's sample.
- What both scenes hold alike gets no target, so the lane leaves a hand's change to it alone. The knob still sets it.
- A parameter such a target would reach on a plugin the lane's own plugin hears is left out, in the planner (which would call it a cycle and fail the whole commit) and in the Session. A user's own assignment that loops is still refused: scenes just hold whatever the plugins had.
- An edited scene is staged again for the lanes at once, since scene edits commit nothing by themselves.
- In the code: `Flattening` and `Morph` in core/control/rust/src/session/controls.rs, `yields` in core/engine/rust/src/plan.rs.

## Tried and ruled out
- Leaving the loop to the planner alone: a relative target of a control the scenes hold was then marked as the lane's modulation though no lane reached it, and the control's own knob stopped modulating.
- New curve kinds for a step and for the scenes' curves: a line and a dB curve from 0 dB to 0 dB make an exact step, and equal power is the root of a line between the powers.

## Watch out
- Removing a scene drops the morph targets on it first, so asking afterwards whether anything morphs says no. Restage whenever a lane drives a control.
- A lane's level is held to 1, so a scene with a level above that follows only the knob.
- The transport goes on from where it stopped: a test that stops and starts it does not begin at the first step again.

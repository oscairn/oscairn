---
title: "An LFO stands in a part's chain and lets the part by, and what a lane writes is never taken as a parameter's new base"
author: Jacob
date: 2026-12-26
branch: opus-916-effect-mod-targets
cost: { minutes: 36, tokens: 3907 }
id: l-2e9a21bd
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/controls.rs
---

## Decided
- A part or Sound LFO on an effect's parameter needs no new field: the LFO is a plugin in the part's chain and its lane is the source of a control the part owns. Everything after that was already built (the flattening, controller boxes, saving).
- A plugin with lanes alone lets the notes and sound that reach it go on, because a part's own control may take only a plugin of that part as its source, so there was no other place for the LFO in a Sound. Before, it ended the chain and the part was silent.
- A parameter that takes no CLAP modulation (the effects' own) is moved by a lane as its value. That value is marked as the lane's, since the summing rule otherwise reads the swing as a hand's change and takes it as the new base: moving the mod wheel under an LFO then shifted the effect for good.
- In the code: `sends_only_lanes` in core/control/rust/src/session.rs, `Delivery::LaneValue` in core/control/rust/src/session/controls.rs.

## Tried and ruled out
- Skipping the knob's own write under such a lane, as is done for modulation: a sequencer that is stopped sends no points, and the knob would then do nothing.
- Telling writers to put the LFO in a lane of its own in a split: it works without a host change, but every converted part would carry a split only for that.

## Watch out
- What such a plugin lets by counts in the bound on a part's split paths, or a hostile chain passes the check and plays nothing.
- A part's MIDI output looks for the plugins that take notes and send none; an LFO is one, so it must also send sound to count as the instrument, or the keys go out twice past an arpeggiator.
- An LFO switched off still sends its lane.

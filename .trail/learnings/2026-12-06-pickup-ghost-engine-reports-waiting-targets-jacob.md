---
title: "Pickup ghost: engine reports waiting targets, not raw places (#545)"
author: Jacob
date: 2026-12-06
branch: drawbar-ghost
cost: { minutes: 8643, tokens: 45547909 }
id: l-bcb88bea
scope: repo
status: active
src: agent
touches:
  - "core/control/src/controller_mapping.cpp#waiting"
  - "ui/src/params.rs#controllers"
  - "ui/src/params.rs#lay"
---

Decided: ControllerMapping::waiting (read by ControllerInput::state, sent as controllers.get/topic 'waiting') lists each target an absolute control plays now that it has not picked up, with the control's position on that target's scale, instead of RFC 0042's raw per-control 'places'. Why: the UI does not know which control plays which parameter at the current part, page and row, nor the pickup state; with raw places a stepped parameter (organ drawbars, truncated by an assignment) would show the handle gone while the engine still waits for a crossing. waiting() re-applies play()'s rule without a move (within 1/127, or caught and the value is one of the control's recent sends), so a value moved on screen shows the handle at once. A Control (macro) target also lists its non-relative parameter targets mapped through MacroTarget::map, so a reversed range (start 1, end 0) shows on the parameter page reversed. Watch out: state() resolves the controls on every topic poll (60 Hz per subscribed client) once any control has moved; cheap enough next to the per-MIDI-message resolution, but it holds lock_ meanwhile. Layout rows: params.rs lay() sizes each row by what its controls need (drawbar 2 tiles, knob its tile, over the rows spanned) plus an even share of the spare height; a uniform cell with a knob anywhere (120 px) made a four-row organ page scroll on the FANTOM.

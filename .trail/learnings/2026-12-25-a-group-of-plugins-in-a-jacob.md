---
title: "A group of plugins in a part is only a label on neighboring boxes, not a container in the engine"
author: Jacob
date: 2026-12-25
branch: opus-65-perf-ui-groups
cost: { minutes: 54, tokens: 778675 }
id: l-d1e14f99
scope: repo
status: active
src: agent
touches:
  - docs/rfcs/0011-performance-ui-and-editors.md
  - ui/src/edit.rs
---

## Decided
A group (issue #65) is a saved run of neighboring entries of one chain, with a name and the IDs of part controls it shows as knobs. The RFC first called it a sub-graph node. As a label, routing, crash recovery, addressing, scenes and undo needed no new cases, since every plugin stays where it was.
A group's knob is an ordinary part control, so scenes and physical controls work on it already.
Move, copy and share are each one request that commits itself, so a refusal leaves nothing staged and one undo takes it back. The UI sends nothing until Apply, and says in the panel what will change.
A footswitch bypass is a new kind of physical assignment on a plugin (`enabled`), for buttons and footswitches only, stacked beside what else that switch plays.

## Tried and ruled out
Building move, copy and share in the UI from the existing requests: a step refused half way stays staged, and settings, scene values and controls would have to be copied by the UI.
Turning the dial through the footswitches to choose one: each click passed would rewrite that switch's assignments. It is a list with one press instead.

## Watch out
Undoing an added part used to leave its automatic wires staged; the undo now drops the wires of a part it takes away.
A parameter just set may still wait to reach the plugin, so its saved state misses it: a copy applies the waiting values itself.
The panel beside the list cuts long lines off, so what will change is said in short lines.

In the code: core/control/rust/src/session/part_boxes.rs, `fit_groups` in session/parts.rs, ui/src/chain/boxes.rs.

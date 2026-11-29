---
title: "Controls screen: stacked assignments, reset, take-up, scene by value (#287, #15)"
author: Jacob
date: 2026-11-29
branch: controls
cost: { minutes: 4326, tokens: 28051990 }
id: l-acec55bb
scope: repo
status: active
src: agent
touches:
  - core/control/src/physical_controls.cpp
  - core/control/src/controller_mapping.cpp
  - core/control/src/controller_input.cpp
---

Decided unattended 2026-11-29. Stacking: the Performance's own assignments (part 0) may repeat a control with different targets (Session::addAssignment, assignments.set stack), ResolvedControl.also carries the extra targets and ControllerMapping::play plays all of them with one pickup each; a Sound's own assignment stays one per control and part, and assign() still replaces everything. Defaults for the Controls screen = resolveControls with only the Sounds' own assignments (part != 0) removed of overrides, so a plugin's own mapping counts as that part's default, not as custom; status is default, custom (default played nothing) or replaced. Take-up (Session::takeUp) turns what a part's plugins' parameters are by default (roles and Sound's own, at the groups' current page, row or mode) into stacked Performance assignments; screen knobs are never assigned and controls with a function (wheels, pedals) are left, because a Performance override of a function replaces every part's. Scene select: scene id 0 means by value (an absolute control picks the scene at its position, once per change); a switch or relative encoder plays nothing for it. Ruled out here: a system-wide scene-select assignment with a Performance override (needs a settings layer under the Performance's assignments, not built), a Performance-level receive switch to turn all functions off in one step (not built), RemoteControl and JUCE wrappers for the new calls (default virtuals throw; the JUCE UI is being removed).

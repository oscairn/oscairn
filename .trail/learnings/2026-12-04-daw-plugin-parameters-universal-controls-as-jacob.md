---
title: "DAW plugin parameters: universal controls as CLAP params, jump not pickup"
author: Jacob
date: 2026-12-04
branch: worktree-agent-a9f747cb63edbb915
cost: { minutes: 29, tokens: 73013 }
id: l-acf46905
scope: repo
status: active
src: agent
touches:
  - hosts/plugin-core/plugin_core.cpp
  - hosts/plugin-clap/clap_plugin.cpp
  - core/control/src/controller_mapping.cpp
  - core/control/include/oscairn/control_groups.h
---

## Decided
- Oscairn.clap's parameters (#294) are the core's fixed list, Instance::parameters(): Knob 1-8 (ids 0-7, knob:N), Slider 1-8 (8-15, fader:N, part levels by default), Pitch Wheel (16, wheel:1), Mod Wheel (17, wheel:2), Scene (18, stepped 0-16, 0 none, N selects graphState().scenes[N-1]). The core gives its Session a panel of those groups (setControllers) and plays a DAW value through Session::controllerControl, the same path a device panel uses, so assignments, defaults and overrides behave as on the device. Learned slots (#298) go after id 18.
- Values cross from the audio thread as an atomic per slot plus a moved flag; the control thread plays the latest at its 5 ms tick (not sample accurate). The state (version 2) appends each slot's value; setState sets them at once without playing them, because the Performance's own files already hold what they did.
## Tried and ruled out
- The panel controls' pickup for DAW values: automation that jumps (1 then 0 in one block collapses to just 0) never caught, so the slider did nothing. ControlGroup::jump (absolute values apply at once) is set on the plugin's groups; device profiles keep pickup.
## Watch out
- clap-validator could not be installed in the agent session (cargo install from GitHub was refused), and no DAW was run (audio is not allowed on the Macs unattended). kick-clap-bench (Rust host) loads and automates Oscairn.clap offline with no Performance picked.

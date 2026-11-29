---
title: "Issue 14: three per-part states already existed; mute, input off and plugin off decisions"
author: Jacob
date: 2026-11-29
branch: scene-states
cost: { minutes: 26, tokens: 31013 }
id: l-a0f98369
scope: repo
status: active
src: agent
touches:
  - docs/plugin-porting.md
  - docs/rfcs/0043-moving-sounds-to-newer-plugin-versions.md
  - core/CMakeLists.txt
  - core/clap-host/tests/CMakeLists.txt
  - core/clap-host/tests/Fixture.cpp
  - core/control/CMakeLists.txt
  - core/control/tests/plugin_check.cpp
  - core/control/tests/plugin_check_content.cpp
  - core/control/tests/plugin_check_state.py
  - core/engine/tests/sample_fixture.cpp
---

## Decided
- Mute, input off and plugin disabled were already in the engine and in scenes: mute is Part::mute (scene scope mutes), input off is the part's note input wire enabled=false (scene offWires, scope enabled), plugin off is Session::setNodeEnabled (scene off). No new engine state: a second flag would duplicate the wire's and conflict with offWires. Only the open Performance's estimate was missing: a disabled plugin that has rung out (rungOut_) now counts 0 CPU in Session::estimate(), its memory still counts. Opening a Performance from a folder still counts every plugin.
- Tail and held notes of a disabled plugin stay as the issue and RFC 0021 say, not the owner proposal of releasing held notes at once: held notes play on until released, the tail rings out, then it is not run (ringOut). Releasing at once would cut a held tail at every scene change.
- The Part page got an Input row (wires.enable on its input wires) and a Plugin row (graph.enable on its first instrument), placed after Keyboard and Effects so older row positions shift least.
## Watch out
- Re-enabling a rung-out plugin is not checked against the CPU budget; the load guard sheds voices if it does not fit.
- Part pages' tests navigate by row position: a new row moves every End/Move walk.

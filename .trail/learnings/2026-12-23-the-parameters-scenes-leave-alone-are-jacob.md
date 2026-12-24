---
title: "The parameters scenes leave alone are a list in the Scene screen, grouped as the plugin's pages, not a menu"
author: Jacob
date: 2026-12-23
branch: opus-334-317-ui-polish
cost: { minutes: 50, tokens: 395918 }
id: l-fd7c3986
scope: repo
status: active
src: agent
touches:
  - ui/src/aside.rs
  - ui/src/chain.rs
  - ui/src/main.rs
  - ui/src/scene.rs
  - ui/src/shell.rs
  - ui/src/tests.rs
  - ui/src/tests/chain.rs
  - ui/src/tests/pages.rs
  - ui/src/tests/real_engine.rs
  - ui/src/tests/scene.rs
---

## Decided
The list has three levels (every plugin by part, the plugin's groups, a group's parameters) and its first row at each plugin or group switches all of it at once. The groups are the ones the plugin's own parameter pages have, so a player finds a parameter where they know it. Parameters a plugin hides from its pages get a group of their own, because scenes recall them all the same.
A switch over a mixed group leaves the rest alone first; only a group that is wholly left alone is recalled again. Taking a parameter back overwrites its value in every scene with the one of now, so that must not be the first press.

## Tried and ruled out
Showing the plugins as their parameter lists arrive: rows moved under the cursor. The list shows once every plugin has been read.

## Watch out
A control (macro) that a scene recalls still moves the parameter it drives, even one left alone. A test of "a recall keeps the value" on such a parameter fails for that reason and not because the list is wrong.
The list is one for the whole Performance, not one per scene, though it opens from a scene's setup.

In the code: ui/src/aside.rs, scene.rs; the real-engine check is `left_alone` in ui/src/tests/real_engine.rs (parameter 1 of the Lead's synth is the Knob's).

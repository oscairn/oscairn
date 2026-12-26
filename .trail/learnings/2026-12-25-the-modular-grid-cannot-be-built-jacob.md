---
title: "The Modular grid cannot be built in the host yet: the plugin does not publish its patch, and how it should is undecided"
author: Jacob
date: 2026-12-25
branch: opus-63-perf-ui-knobs
cost: { minutes: 22, tokens: 316771 }
id: l-22c1c503
scope: repo
status: active
src: agent
touches:
  - ui/src/params.rs
---

## Decided
- What modulates a knob is worked out in the UI from what the engine already gives (lanes, controls, assignments); the engine and the protocol did not change. Default knob mappings are left out, because every parameter has one and the mark would say nothing.
- The Modular grid was not built. The plugin's parameters are only its macros, level and preset; its modules and cables live in its saved state. The owner chooses between an extension that publishes the patch and takes edits, and a patch made of ordinary parameters that the plugin's own widget draws.

In the code: ui/src/modulation.rs, ui/src/params.rs (graph, modulate), slint/grid.slint (Tile).

## Tried and ruled out
- Reading and writing the patch in the plugin's saved state from the host: it puts one plugin's format in the host and reloads the sound on every edit.
- A grid drawn from a new layout element with no plugin able to use it: it would guess the format of a plugin that is still to be rewritten.

## Watch out
- An assignment made elsewhere is announced by no change notice, so the page reads the assignments with every graph.
- A planted fault that makes the control walk loop also grows without limit: run it with a memory and time limit that really holds (on macOS `ulimit -v` does not; the test took 34 GB).

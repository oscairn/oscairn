---
title: "A sound's second version is held by a control of its part, and the audio thread glides its parameters; editing goes to the version that is heard"
author: Jacob
date: 2026-12-26
branch: opus-497-morph-ab
cost: { minutes: 108, tokens: 1120555 }
id: l-fc8dc6d0
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/graph_glide.rs
  - core/engine/rust/src/graph.rs
  - core/engine/rust/src/run.rs
  - ui/src/params.rs
  - core/control/rust/src/session/controls.rs
---

## Decided
Two versions of a sound (#497) are one control of the part that holds, for every parameter the versions differ in, both values. So everything that already drives, stores, names or removes a control works for the position with no code of its own: a knob, a scene, another control, a plugin's lane.
An edit goes to the version heard: at 0 to A, at 1 to B, between them to both by the same amount. There is no separate "edit mode" that could disagree with what is heard.
A moved parameter goes to its new value over 10 ms on the audio thread, in steps of 32 frames, because the control thread's ticks alone are audible steps in a level.
Which parameters stay shared is the plugin's word: one it does not let a host automate is in neither version, as scenes already have it.
A scene that holds the position sets those parameters through it and not from its own stored values, or the two would fight over each parameter.
The UI says the version in the title, not in the bar's button: on the keyboard's screen every action folds into "More", and a label there is not seen.

In the code: `core/control/rust/src/session/morph.rs`, `Graph::glide_parameter`, `Screen::morph_place` in `ui/src/params.rs`.

## Tried and ruled out
Ordinary control targets that a client sets for each parameter: hundreds of targets sent back and forth for each edit, and the client would have to know when A or B is heard.
A test of the order of glide events against a plugin in the CLAP host: the host sorts the events again, so it passed with the order broken. The check is on the graph's own list.

## Watch out
A preset chosen inside a plugin's own window makes no gestures, so its changes cannot be told from the plugin's own and move both versions.
The values the engine writes while a parameter glides come back as the plugin's changes; reading them as edits would write the glide into a version.

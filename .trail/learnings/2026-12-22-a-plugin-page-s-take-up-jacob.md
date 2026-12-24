---
title: "A plugin page's Take up takes that plugin only, and a wheel's function counts as its default on the Panel screen (#287)"
author: Jacob
date: 2026-12-22
branch: opus-287-controls-config
cost: { minutes: 76, tokens: 263037 }
id: l-814428b4
scope: repo
status: active
src: agent
touches:
  - core/control/src/physical_controls.cpp
  - core/control/rust/src/session/assignments.rs
  - ui/src/params.rs
  - ui/src/panel.rs
---

## Decided
The bar's Take up on a plugin's page gives the Performance the panel mapping of that one plugin. The Panel screen's Take up still takes the whole part it follows. An effect's page would otherwise have assigned the instrument's controls beside it.
On the Panel screen an assignment over a control that has a standard function (modulation, sustain) reads as Replaced with the function's name, or as Custom with "plays too" when the function passes. Before, it read as Custom, as if the control had done nothing by default.

## Tried and ruled out
Sending one stacked assignment per control from the UI, from the list of controls: many requests and a copy of the engine's rules for what is taken.
Changing the engine's status for a control with a function: its default names targets only, and the protocol documents that, so the UI reads the function beside it.

## Watch out
Take-up is what the panel plays at that moment: the groups' current page, row or slider mode. With the sliders on part levels, an organ's drawbars are not taken up; the sliders must be on the part's own levels first.
The pages' own actions come before Routing and Move in the bar, so a new one shifts the rows of the folded More menu that tests count.

In the code: `assignments.takeUp` has an optional `node`; `Session::takeUp` in core/control/src/physical_controls.cpp and `take_up` in core/control/rust/src/session/assignments.rs; `set_part` and `Request::TakeUp` in ui/src/params.rs; `read` in ui/src/panel.rs.

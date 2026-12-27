---
title: Website screenshots come from an ignored UI test; a resized test window must be redrawn whole or parts stay black
author: Jacob
date: 2026-12-27
branch: opus-web-shots
cost: { minutes: 18, tokens: 238834 }
id: l-bba59fc7
scope: repo
status: active
src: agent
touches:
  - ui/src/tests.rs
  - ui/src/tests/web_shots.rs
  - ui/web-shots.sh
  - ui/src/row.rs
---

## Decided
The oscairn.org screenshots are made by an ignored test that drives the shell through a fake engine with one realistic Performance, run by a script; not by screen-grabbing a running app, so they are redone the same way when a screen changes.

## Watch out
- After a test window is resized or rescaled, the software renderer repaints only what changed, so regions nothing redrew stay black in the picture (the top bar's left corner on the desktop size). Force a full repaint (NewBuffer) before saving a picture.
- A Performance control with a single target is shown in the knob row and controls panel as that parameter's value and text, not the control's stored value: a fake engine must answer params.get/params.text for those parameters, or every such control reads 50%.
- probe_edit opens Part Edit on its first call and returns None; call it again to get the node.

In the code: ui/src/tests/web_shots.rs (Stage::shoot, control_value), ui/web-shots.sh, ui/src/row.rs lone().

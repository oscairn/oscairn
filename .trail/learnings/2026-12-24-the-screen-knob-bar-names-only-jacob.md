---
title: "The screen knob bar names only the first and last knob where the panel navigates, and a window over the screen takes those two from the sound"
author: Jacob
date: 2026-12-24
branch: opus-ui-stage-features
cost: { minutes: 125, tokens: 1529796 }
id: l-19763373
scope: repo
status: active
src: agent
touches:
  - docs/rust-ui.md
  - ui/PERFORMANCE-APP.md
  - ui/SETTINGS-APP.md
  - ui/slint/shell.slint
  - ui/slint/tempo.slint
  - ui/slint/topbar.slint
  - ui/src/controls.rs
  - ui/src/keyboard.rs
  - ui/src/main.rs
  - ui/src/nav.rs
---

## Decided
The bar of what the screen's knobs do (#473) says what a knob does now, not that a list is long. The panel maps give only the first and the last screen knob a list to move in (left pane, right pane), so the up and down arrows no longer sit on the first two knobs: the second one never scrolled anything on the FANTOM.
While a menu, a question, the text entry, the tempo popup or the open apps are over the screen, the engine is told that lists show. Otherwise, over Play or a plugin's page, the first and last knob kept changing the sound behind the window and moved nothing in it. The knobs between keep playing, and the bar keeps naming them.

## Tried and ruled out
Showing the arrows only when the list is longer than its view: the knob moves the cursor in a short list too, so a blank label was wrong.

## Watch out
On screens that publish no knobs of their own (the Library, Settings) the bar leaves the middle knobs blank. Whether the engine still lets them play the selected part there was not checked.

In the code: `moving_knobs`, `show_knobs`, `wants_lists` in ui/src/shell.rs; each screen's `knobs`; `navigate` in devices/roland-fantom0/panels/fantom-07.json; `controllers.view` `lists`.

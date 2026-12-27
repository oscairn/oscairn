---
title: "A pixel test of the pressed look must hover the pointer first, or the hover passes it with the press feedback removed"
author: Jacob
date: 2026-12-27
branch: opus-963-tap-and-reorder
cost: { minutes: 27, tokens: 203788 }
id: l-43df3e1a
scope: repo
status: active
src: agent
touches:
  - CREDITS.md
  - docs/design-language.md
  - docs/profile.schema.json
  - docs/rust-ui.md
  - hosts/common/rust/src/profile.rs
  - hosts/common/rust/tests/profile_cases.rs
  - hosts/standalone/icons/chevron-up.svg
  - hosts/standalone/icons/grip-vertical.svg
  - ui/THEME.md
  - ui/slint/grid.slint
---

## Decided
The press feedback test (#963) moves the pointer onto the button and draws a frame before it reads the "before" pixel, and only then presses.
The "none" style turns off the hover brightening as well, because on a touch screen a finger down is also a hover.

## Tried and ruled out
Comparing an untouched button with a pressed one. A press also sets has-hover, and the Button brightens on hover. So the test still passed with the overlay removed.

## Watch out
A Setlist editor-bar button is disabled while nothing is selected (Delete, Move, Color...). A disabled one shows no press. Use Add slot.

In the code: ui/src/tests/setlist_edit.rs a_held_button_shows_the_press_feedback_the_profile_asks_for; ui/slint/theme.slint Button background, PressOverlay.

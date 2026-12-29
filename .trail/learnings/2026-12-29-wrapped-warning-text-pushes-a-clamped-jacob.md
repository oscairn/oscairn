---
title: "Wrapped warning text pushes a clamped modal's buttons off the screen; a height-bounded scroller around it keeps both the buttons and the list"
author: Jacob
date: 2026-12-29
branch: opus-990-preinstall-screen
cost: { minutes: 23, tokens: 109043 }
id: l-afb5bf7b
scope: repo
status: active
src: agent
touches:
  - ui/slint/install.slint
  - ui/slint/shell.slint
  - ui/src/library/install.rs
  - ui/src/library/mod.rs
  - ui/src/shell.rs
  - ui/src/shell/wait_glue.rs
  - ui/src/tests/library_shell.rs
---

## Decided
The install choices' warnings sit in a Flickable with a max height of four lines, and Rust names at most two plugins per warning kind, then "+N more, listed below" (the details list every plugin, and the dial can scroll there).

## Tried and ruled out
Wrapping the warnings in a Flickable with no max height: the foot stays in the panel, but the warnings take all the space and the list shrinks to its minimum (54 px at 800x480 with 26 lines).

## Watch out
Word-wrapped Text in a VerticalLayout won't shrink below its wrapped height, so when the panel height is clamped (min of window and preferred), whatever comes after it is pushed past the panel: with 26 warning lines at 800x480, the foot's y was 702. A test that only checks the foot can pass while the list is squeezed, so also check the body's height.

In the code: ui/slint/install.slint PreinstallModal `warn-box`; ui/src/library/install.rs `WARNED`; test ui/src/tests/library_shell.rs `many_unsigned_plugins_leave_the_buttons_in_view` (shell out property `preinstall-body-view-h`).

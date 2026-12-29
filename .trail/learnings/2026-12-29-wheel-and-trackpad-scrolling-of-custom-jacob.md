---
title: "Wheel and trackpad scrolling of custom lists goes through the shared scroll bar, from the area under the rows"
author: Jacob
date: 2026-12-29
branch: opus-989-trackpad-scroll
cost: { minutes: 19, tokens: 181044 }
id: l-b5d0062c
scope: repo
status: active
src: agent
touches:
  - ui/slint/part.slint
  - ui/src/tests/wheel.rs
---

## Decided
Every custom list (the shared list and the Library's file chooser, menus with the Setlist's file chooser, notice, switcher, dropdowns, Setlist, Parts, sidebar, Part Edit, Controls, Home, Play panel, grid page) takes a scroll event on the touch area under its rows and calls the shared scroll bar's `wheel(dy, pitch)`. The bar already holds total, offset and view in thousandths of a unit, so it moves the view as a finger drag of the same length would and holds it to the list's ends. Slint gives a trackpad's smooth steps and a wheel's ticks both as pixel deltas, so one path serves both.

## Watch out
A row's TouchArea without a scroll-event handler ignores the event, and Slint passes it on to the sibling under it (DragGap or a bare TouchArea), so rows need no handler. A grid list row's own scroll-event changes its value on purpose, so the wheel over such a row does not scroll the page.
An element inside an `if` cannot be named from outside it: the Play panel's scroll bar is now always made and shown by `visible`.
A wheel over the scroll bar itself does nothing (the bar does not know the pitch).

In the code: `ScrollBar.wheel` in ui/slint/part.slint; tests in ui/src/tests/wheel.rs.

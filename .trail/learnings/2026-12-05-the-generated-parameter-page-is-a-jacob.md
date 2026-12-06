---
title: "The generated parameter page is a compact list, not the grid (#509)"
author: Jacob
date: 2026-12-05
branch: param-list
cost: { minutes: 7462, tokens: 44604682 }
id: l-98d0351d
scope: repo
status: active
src: agent
touches:
  - "ui/src/params.rs#lists"
  - "ui/src/grid.rs#list_layout"
  - ui/slint/grid.slint
  - "ui/src/shell.rs#shows_lists"
---

## Decided
- Owner, 2026-12-04: every generated parameter page (no layout file fits, no custom editor; all plugins) is a compact list, a row per parameter, name left and value right, the page's sub-module headings over the rows, the pages and tabs as before. This takes over the 2026-11-15 learning's 'a list of rows is not a substitute' for generated pages; the grid (views, FM master and detail, control tiles) now draws only layout files.
- Knobs: the dial and pane 0 (FANTOM E1) move the cursor, pane 1 (E6) changes the value, following the Part list (dial and left knob move its list). The page must send controllers.view lists=true in list mode (Screen::shows_lists asks params.lists()): with lists=false, as editors had, E1 and E6 play the published screen params and never navigate. on_params sends the view again when a layout is picked or left.
- Acceleration is the panel reader's (an encoder's navigate is 1 a turn, 4 while turns follow within 50 ms); the page steps a hundredth of the range per step as the grid's dial did, nothing of its own.

## Watch out
- The grid's own tests (views, fm_*, grid, tabs placements) open pages with params::Screen::on_grid() (cfg(test)): without it they get the list. New grid behavior for layouts needs a layout fixture or on_grid.

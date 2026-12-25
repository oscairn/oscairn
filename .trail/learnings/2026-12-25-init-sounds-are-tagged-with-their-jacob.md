---
title: "Init Sounds are tagged with their plugin's package ID, so the Library folds package-ID tags away with init and template"
author: Jacob
date: 2026-12-25
branch: opus-894-896-898-ui-polish
cost: { minutes: 30, tokens: 199470 }
id: l-f1d03865
scope: repo
status: active
src: agent
touches:
  - ui/slint/theme.slint
  - ui/src/tests/library_layout.rs
  - ui/src/tests/library_shots.rs
  - ui/src/tests/param_list.rs
  - ui/src/tests/scroll.rs
  - ui/src/tests/theme_pictures.rs
  - ui/slint/partedit.slint
  - ui/src/tests/part_edit.rs
  - ui/src/library/filters.rs
  - ui/src/library/side.rs
---

## Decided
The Library's sidebar puts the tags of starting points in a Templates section of its own, folded at first. A tag is one if it has the word init or template, or if it looks like a package ID (three or more parts between dots).

## Tried and ruled out
Matching only the word "init": the init libraries the engines ship do not carry that tag. Their one Sound is tagged with the package's ID, so the clutter would have stayed.

## Watch out
- The engine already counts tags for the kind asked, so the wrong tags came from the UI: it kept the old tab's tags until the new answer arrived, which takes a while on the device.
- A Slint child with a width and no x is centered in its parent. A bar's fill needs x: 0.

In the code: ui/src/library/filters.rs is_template, ui/src/library/side.rs side_entries, ui/src/library/mod.rs show_page; the tag is written by each plugin's tools/release/init_library.py.

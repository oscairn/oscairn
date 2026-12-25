---
title: "Parameters a plugin hides stay in the page's list, and only a page of hidden controls alone goes from the tabs"
author: Jacob
date: 2026-12-25
branch: opus-908-909-switch-hidden
cost: { minutes: 34, tokens: 302822 }
id: l-b2cb74cf
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/bin/oscairn-plugin-check.rs
  - core/control/rust/tests/files_vectors.rs
  - core/layout/rust/src/lib.rs
  - core/layout/rust/tests/hidden.rs
  - docs/layout-file.md
  - docs/layout-file.schema.json
  - docs/plugin-porting.md
  - ui/src/grid.rs
  - ui/src/params.rs
  - ui/src/plugin_layout.rs
---

## Decided
- The parameter page keeps the hidden parameters after the shown ones instead of dropping them, so a layout file can name them and a rule or widget can read their values. Everything that draws, searches or puts a parameter on a knob skips the hidden ones.
- The shared layout reader leaves out a page or tab whose controls are all hidden parameters. A control hidden only by a visibility rule still keeps its tab, since a value changes while playing and tabs would jump.
- When the plugin lists its parameters again, the page shown and each table's chosen row are found again by page title, since the numbers shift as pages go and come.
- An On/Off button on a one-line row is one size at the right edge. In a full-height tile it still fills the tile: the owner said earlier that a pill floating in the tile looked wrong.

## Watch out
- A heading placed at its own cells stays while its page does, also over controls that are all hidden: the file does not say which controls a placed heading is for.
- A new use of the page's whole parameter list must skip the hidden ones; before this change they were never in it.

In the code: `listed_parameters` and `keep_page` in ui/src/params.rs, `all_hidden` in core/layout/rust/src/lib.rs, `switch-w` in ui/slint/grid.slint.

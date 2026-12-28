---
title: "Play's plugin pages open the plugin's own page in Part Edit instead of being drawn inside Play, and are kept by node and page name"
author: Jacob
date: 2026-12-28
branch: opus-513-play-controls
cost: { minutes: 32, tokens: 256957 }
id: l-4ffe8d4c
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/assignments.rs
  - ui/src/play.rs
  - ui/src/shell.rs
  - ui/src/params.rs
---

## Decided
The owner's 2026-12-05 addition to #513 (a Performance chooses which of its plugins' layout pages Play offers, in order) is built as a list in the Performance's `play` (`pages`: node and page name, at most 16, each once) shown after Mixer/Controls/Both in Play's "Play view" menu. Choosing one opens Part Edit on that plugin at that page (Back returns to Play), so the look is the plugin's layout and the theme with no second renderer inside Play. A plugin's page puts itself on the list or takes itself off with "On Play" in its top bar.

## Watch out
Node IDs change on every Performance load, so the file stores the node key and the session stores the runtime ID; a page of a plugin removed is dropped at save. The UI's "On Play" reads `play.get` again before it writes the whole list, because Play's copy can be stale while another screen shows. On the desktop default size the Params bar folds, so "On Play" is reached through "More".

## Not built
Drawing plugin pages as tabs inside the Play screen itself: it would mean hosting the 3700-line parameter page inside Play. Ask the owner if menu entries are not enough.

In the code: core/control/rust/src/session/assignments.rs (PlayView::pages), rpc.rs play.get/play.set, ui/src/play.rs toggle_page, ui/src/shell.rs play_open_node and on_play_tool, ui/src/params.rs want_page.

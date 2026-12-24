---
title: A finger drag on a scrolling list died when the row it began on left the view; rows are now kept while a finger holds the list
author: Jacob
date: 2026-12-22
branch: opus-269-ui-scrollbars
cost: { minutes: 27, tokens: 271242 }
id: l-8998e1bb
scope: repo
status: active
src: agent
touches:
  - ui/slint/menu.slint
  - ui/slint/part.slint
  - ui/src/browser.rs
  - ui/src/menu.rs
  - ui/src/part.rs
  - ui/src/setlist.rs
  - ui/src/shell.rs
  - ui/src/tests/scroll.rs
  - docs/rust-ui.md
  - ui/slint/partedit.slint
---

## Decided
- "The sound block edit screen" of issue #269 is read as Part Edit: its chain column was the one part with no scroll bar and no touch scrolling.
- While a finger drags a list, no row is dropped from its model. The rows kept lie past the view's foot, so they are never seen; the next update after the finger lifts drops them.
- The chain column has one touch area over all its tiles instead of one per tile, so nothing under the finger can go away.
- The column follows its chosen tile only when the choice, its place or the window changes, so a meter's tick does not pull back a view a finger left.

## Tried and ruled out
- Always making one spare row: the count still shrinks near the end of the list, so the drag would stop just short of it.

## Watch out
- The bug shows only when the view ends well inside a row and the finger starts on the row cut at the foot. At the keyboard's own size the menu's view is almost exactly seven rows and the test passed with the bug in; the tests use a 690 high window.
- The Setlist's slots, the Parts list and the Library's sidebar drop rows the same way and were not tested or changed.
- A drag that starts in the gap between two rows of a menu, notice or shared list does not scroll.

In the code: `update_held` in ui/src/setlist.rs, `held` in ui/slint/part.slint and ui/slint/menu.slint, `follow` in ui/src/edit.rs, tests in ui/src/tests/scroll.rs and ui/src/tests/part_edit.rs.

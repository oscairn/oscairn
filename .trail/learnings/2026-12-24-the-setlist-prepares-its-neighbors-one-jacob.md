---
title: "The Setlist prepares its neighbors one more at a time, and the slot picker is the Library itself in a panel"
author: Jacob
date: 2026-12-24
branch: opus-353-475-setlist
cost: { minutes: 95, tokens: 1117298 }
id: l-fa5ba392
scope: repo
status: active
src: agent
touches:
  - CREDITS.md
  - docs/rust-ui.md
  - ui/slint/icons/flame.svg
  - ui/slint/setlist.slint
  - ui/src/setlist.rs
  - ui/src/setlist/ahead.rs
  - ui/src/shell.rs
  - ui/src/tests.rs
  - ui/src/tests/loading.rs
  - ui/src/tests/setlist_ahead.rs
---

## Decided
- After a switch the next slot, then the previous, then outward up to three each way are prepared, each request naming one more folder than the last. A long list in one request holds the engine for all of them, and a slot pressed meanwhile would wait behind every load; growing the list makes it wait behind one at most.
- What was prepared around the Performance left behind is let go when the new one opens, but its plugin instances stay in the warm pool, because the new neighbors are mostly the same Performances.
- Choosing a Performance for an empty slot opens the Library's own screen as a panel over the Setlist, not a second list. The Setlist must not get its "hidden" call then, or editor mode and the bank shown are lost; it gets it when the picker is left for any other screen.

In the code: `ui/src/setlist/ahead.rs`, `let_neighbors_go` in `core/control/rust/src/session/performance/load.rs`, `pick_for_slot` in `ui/src/library/mod.rs`, `go_inner` in `ui/src/shell.rs`.

## Tried and ruled out
- Using the plugin item picker's `Pick` for the slot picker: it is keyed by item type and pins a built-in choice as the first row.
- Proving that instances are kept with the basic synth: it shares one engine between sounds, so it looks warm either way. The kick fixture with a set memory figure shows the difference.

## Watch out
- Plugins in the engine's own process report no memory, so a neighbor given up shows on its slot only at the next switch.
- `setlist.slint` is held by a test that forbids several words and any literal size; the chooser and the banks screen are drawn in `setlist_panel.slint`.

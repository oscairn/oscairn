---
title: "Choosing a tag in the Library switches to it, and the tag list no longer narrows to what matches"
author: Jacob
date: 2026-12-26
branch: opus-922-923-library-ux
cost: { minutes: 30, tokens: 293271 }
id: l-f51ae99e
scope: repo
status: active
src: agent
touches:
  - ui/THEME.md
  - ui/slint/grid.slint
  - ui/slint/menu.slint
  - ui/slint/notice.slint
  - ui/slint/part.slint
  - ui/slint/play.slint
  - ui/slint/switcher.slint
  - ui/src/tests/scroll.rs
  - ui/src/library/mod.rs
  - ui/src/library/filters.rs
---

## Decided
The Library's sidebar keeps every tag of the tab in its place while one is chosen, and a tap on another takes the first one's place. Issue 923 asks for a switch in one tap. With all the tags on show, adding the second to the first would mostly give an empty list, as two tags often share no item.

## Tried and ruled out
- Keeping the last tag list on screen while a tag is chosen, with no second question to the engine: it goes stale when the library, the search or an item's tags change meanwhile.
- Listing the chosen tag first, as before: with the whole list kept it jumps away from the finger, out of a scrolled view.

## Watch out
- Several tags at once is gone from the Library's sidebar. The sound chooser still takes several.
- The inactive items' tab counts its tags from the items themselves, so its question for tags needs the whole list, not one item.

In the code: ui/src/library/mod.rs ask_tags and tags_of, ui/src/library/filters.rs toggle_tag.

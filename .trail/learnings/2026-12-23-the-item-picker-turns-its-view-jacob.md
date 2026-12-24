---
title: "The item picker turns its view past the edge instead of scrolling by a row, and only the picker does"
author: Jacob
date: 2026-12-23
branch: opus-825-rfc52-ui
cost: { minutes: 34, tokens: 362891 }
id: l-3219404c
scope: repo
status: active
src: agent
touches:
  - ui/slint/library.slint
  - ui/src/library/mod.rs
  - ui/src/browser.rs
  - ui/slint/part.slint
---

## Decided
In the item picker (RFC 0052) a dial step past the view's edge turns the view, keeping the row it left at the other edge. A list that follows the cursor by one row repaints every row on every step, which on the FANTOM-07 was about 450 kpx and 33 ms or more. Turning makes that once a view; the other steps repaint two rows. Every other list keeps the least scroll (#269).
## Tried and ruled out
Turning the view for the page and end keys too: from the last row a page key would then skip a view of rows unseen.
## Watch out
- A Slint property set to another value and back within one frame is still repainted. The line under the Library's list was written twice on each step, and so doubled what a step inside the view repainted.
- The step that turns the view, and the page and end keys, still repaint the whole list.
In the code: nav.rs `Cursor::turned`, Browser `turns`, `show_prepared`'s `view`; test `a_cursor_step_repaints_two_rows`.

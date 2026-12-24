---
title: "Whether a plugin's layout fits is judged by the layout's own tabs, never by what the page shows now"
author: Jacob
date: 2026-12-23
branch: opus-825-rfc52-ui
cost: { minutes: 34, tokens: 362891 }
id: l-c5740f58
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
A layout file's minimum height is held against the pane less the tabs that layout itself would show. The message line and the generated editor's tabs are not counted (#825).
## Tried and ruled out
Adding only the message line's height back to the area: the layout is then used when the page opens, but after the view toggle showed the generated editor, whose two strips of tabs leave less room, it was refused on the way back.
## Watch out
Measuring the area as it is drawn makes the choice depend on itself: once refused, the generated editor's own strips and the "needs a larger display" line keep the layout out for good.
In the code: params.rs `layout_height`, GridState `room-height` and `strip-height`; at 1280x720 and 1.55 Part Edit leaves 347 units for a layout with one strip of pages.

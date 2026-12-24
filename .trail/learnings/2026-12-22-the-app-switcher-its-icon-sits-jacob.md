---
title: "The app switcher: its icon sits close to Back so the Setlist's Play stays a button, and only apps running as programs can be locked"
author: Jacob
date: 2026-12-22
branch: opus-274-app-switching
cost: { minutes: 90, tokens: 742117 }
id: l-f500d471
scope: repo
status: active
src: agent
touches:
  - ui/slint/topbar.slint
  - core/control/src/budget.cpp
  - docs/panel-map.schema.json
  - ui/slint/menu.slint
  - ui/src/menu.rs
  - ui/slint/shell.slint
  - ui/src/topbar.rs
---

## Decided
- The switcher's icon is on every screen's top bar, Home's too, directly after Back with no gap between them. Back stays the bar's first cursor stop and the open apps are the second, so walks along the bar by the dial take one more step than before.
- Lock is offered only on an app the engine runs as a program of its own. The shell's own apps (Performance, Library, Setlist, Settings, Recordings) are screens of one process, so locking one would keep nothing in memory.
- The engine keeps the recent list, not the shell: on a computer each window has a shell of its own, and only the engine sees them all and knows what it let go for room.
- The cursor starts on the first app that is not on the screen, so opening the switcher and pressing goes back to the app before.

## Tried and ruled out
- The icon at a touch target's width, or at the action buttons' width with the bar's usual gap: on the FANTOM's screen the Setlist's actions then folded into More, Play among them. A test holds the Setlist's Play as a button there.
- A second press of the panel's button moving to the next app: it puts the switcher away, as the dial already moves.

## Watch out
- An app that runs as a program is listed only once its host starts it through memory.launch, which it does not do yet, and it has no screen in the shell to open.
- No FANTOM button opens the switcher yet: which one is the owner's choice. Until then the dial reaches the icon through the bar.
- The rows drawn are those in view, and a window never drawn (the window tests) reports a view of one row.

In the code: ui/src/switcher.rs, ui/src/shell/switcher_glue.rs, ui/slint/switcher.slint, `Columns.apps` in ui/slint/topbar.slint, `usedNow` in core/control/src/budget.cpp, `navigate` action `apps` in docs/panel-map.schema.json.

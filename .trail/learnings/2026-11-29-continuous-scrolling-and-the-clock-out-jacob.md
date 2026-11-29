---
title: "continuous scrolling and the Clock out rows (#269, #365)"
author: Jacob
date: 2026-11-29
branch: scroll-partial
cost: { minutes: 4689, tokens: 28576689 }
id: l-55f53ddb
scope: repo
status: active
src: agent
touches:
  - "ui/src/nav.rs#Cursor"
  - "ui/src/setlist.rs#update"
  - ui/src/settings_controllers.rs
---

Lists scrolled by page because every list kept a whole-row 'first' and the Cursor followed it by pages (first = at / per * per) with the bar asking for page-aligned firsts. Now Cursor carries a shift and a view height in thousandths of a row and scrolls to any offset; the least scroll shows the cursor's row; Slint places rows by the pixel in a clipped container. Two things bit: (1) setlist::update called set_vec when the row count changed, which a partial row at an edge makes happen mid-drag; set_vec recreates the row elements and a finger drag loses its grab after one step, so update now pushes and removes at the end. (2) A touch drag must measure the finger in window coordinates (absolute-position + mouse-y), since the row moves under it as the list scrolls. Clock out was missing on Settings > MIDI controllers because the Settings page only got a status when the status changed and only while Settings was the screen, and the page did not read the last status when it opened: the outputs of a status that came earlier were never shown (the walk test pushed the status after opening, which hid it). The page now reads the last status on open and each row is named Clock out: name.

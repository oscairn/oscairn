---
title: "FM page speed: texts asked for few-valued parameters only, models written in place"
author: Jacob
date: 2026-11-29
branch: fm-speed
cost: { minutes: 5593, tokens: 29938432 }
id: l-bf86c411
scope: repo
status: active
src: agent
touches:
  - ui/src/params.rs
---

The FM page asked params.text for every value of every stepped parameter of up to 64 values (1162 requests, eight-operator engine-like fixture) and show() rebuilt every model (tiles, panels, tabs, pages) on every text reply and every value change, which repaints the whole page. Now: all-values texts only for parameters of at most 8 values (switch/buttons decision); a list's are asked when it opens (press); a text for a value nothing shows draws no frame; show() writes models into their rows (params::sync, sync_panels) so only differing rows repaint. Ruled out: culling tiles (the FM page has 17 tiles; the cost was the 180 panel parts and the rebuilds). What is left per change is the real redraw of the operator diagram and envelope panels. Measured in release on the Mac, not the device. Test: tests::fm_cost::fm_page_costs.

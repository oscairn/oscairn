---
title: "Part Edit's chain column scrolls by rows, with the shared scroll bar and one touch area, not a Flickable"
author: Jacob
date: 2026-12-24
branch: batch-1222f
cost: { minutes: 43, tokens: 379791 }
id: l-c01cdf72
scope: repo
status: active
src: agent
touches:
  - hosts/engine/tests/shell_parity.py
  - os/scripts/test_session_display.py
  - core/control/tests/vectors/envelope_fuzz.txt.xz
  - core/engine/tests/worker_logs.cpp
  - core/log/rust/src/tests.rs
  - core/control/rust/tests/packages_install.rs
  - core/control/rust/tests/files_vectors.rs
  - core/control/rust/tests/layout_check.rs
  - core/control/tests/files_vectors.cpp
  - core/control/tests/vectors/part-layout.json
---

## Decided
Two branches gave Part Edit's chain column scrolling at the same time: one by tile with the shared scroll bar, one with a Flickable and with zone headers and side by side lanes. The merged column keeps the shared scroll and counts rows, not tiles, because the two lanes of a split share a row. A tap is told as a row and a place across, and the tile there is looked up, so a tap in either lane reaches its own tile and a header is nobody's.

In the code: ui/src/edit.rs (rows, chosen_row, tile_at), ui/slint/partedit.slint (tapped-at), test a_tap_reaches_each_lane_and_not_a_header.

## Tried and ruled out
The Flickable: it has no scroll bar, centers the chosen tile instead of the least scroll the shared lists use, and a drag ends when its tile goes.

## Watch out
The session script's display test runs only a part of the script; what that part calls must be taken along with it. The shell parity test counts the plugins of the startup Performance, two since the delay left it.

In the code: os/scripts/test_session_display.py, hosts/engine/tests/shell_parity.py. (#531, #269, #263, #441)

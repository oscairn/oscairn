---
title: "A rail tab's cursor ring is the tab's own outline, in the tab's ink on the selected one"
author: Jacob
date: 2026-12-27
branch: opus-969-ui-daw
cost: { minutes: 57, tokens: 409477 }
id: l-4736d081
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/performance.rs
  - ui/slint/theme.slint
  - ui/src/tests/vertical_tabs.rs
---

## Decided
The cursor on a vertical rail tab takes the exact rectangle and corners of what the tab draws: a folder tab's box (flush with the screen edge, rounded only on the outer side, stopping before the rail's rule), or the segmented lifted piece (inset by the tab padding). On the selected tab the ring is drawn in the tab's ink, because every built-in theme fills a selected tab with the same color as the cursor, so a focus-colored ring on it cannot be seen.

## Tried and ruled out
Keeping the old ring (whole box, all corners at the theme corner): it covered the rule hair and rounded the square side. Moving it onto the segmented piece but keeping the focus color: invisible on the selected tab in every theme.

## Watch out
The rule is translucent, so pixel tests cannot tell an "apart" tab's own hairline from the rule by color; the test uses the rail's geometry with one pixel of rounding.

In the code: TabShape's Cursor in ui/slint/theme.slint; test a_rail_tabs_cursor_is_its_outline in ui/src/tests/vertical_tabs.rs (#966).

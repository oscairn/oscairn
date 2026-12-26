---
title: The top line of joined tiles was centered half a pixel up and cut; a view that cuts joined tiles must reach one pixel past them
author: Jacob
date: 2026-12-26
branch: opus-924-925-926-info-picker-grid
cost: { minutes: 38, tokens: 408125 }
id: l-e8206126
scope: repo
status: active
src: agent
touches:
  - ui/slint/theme.slint
  - ui/src/tests/grid.rs
  - ui/src/library/filters.rs
---

## Decided
In a theme whose sections join (the keyboard's), a section's line is a box one pixel larger than the section, placed at its top left corner. Without a position the toolkit centers a larger child, so the line was half a pixel above and left: at the keyboard's scale it rounded out of the view and the first row had no top line, at scale 1 the lists lost their left one instead.
Every view that cuts joined sections is one pixel wider and higher than they are, or the last line at the right and bottom is lost.

## Tried and ruled out
Placing the line alone: the top came back and the right outer line at the keyboard's scale went, because centering had been showing it by chance.

## Watch out
- A picture at scale 1 did not show the missing top line of the grid. Judge at the keyboard profile's own scale.
- A section that cuts its own content cuts its joined line too; it takes a plain border.
- The Library asks the engine which libraries and tags the type has, apart from the counts over the matches: with a search typed, a tag missing from the counts can still belong to the type and must stay chosen.

In the code: `Section` in ui/slint/theme.slint, `joined_sections_have_a_line_on_every_outer_side` in ui/src/tests/grid.rs; `sources` and `typeTags` in `library.query`, `Filters::keep_offered` in ui/src/library/filters.rs.

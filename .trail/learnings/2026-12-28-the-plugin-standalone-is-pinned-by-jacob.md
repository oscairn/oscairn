---
title: "The plugin standalone is pinned by flags on each screen, opens its plugin's page from the first graph, and reaches only Settings' Audio and MIDI pages"
author: Jacob
date: 2026-12-28
branch: opus-402-standalone-pin
cost: { minutes: 32, tokens: 210887 }
id: l-d8183aed
scope: repo
status: active
src: agent
touches:
  - ui/src/profile.rs
  - ui/src/shell.rs
  - ui/src/settings_app.rs
  - ui/src/shell/quick_glue.rs
  - ui/src/edit.rs
  - ui/src/parts.rs
  - ui/src/sounds.rs
  - ui/src/library/actions.rs
  - ui/src/tests/embedded.rs
---

## Decided
- Pinning (RFC 0048 step 11, #402) is a `standalone` profile flag set by `--standalone`, copied as `pinned` onto the screens that can add something: Part Edit's column drops "+ Add", the Parts list drops "+ Part" and "+ Bus", the Sound screen drops "New part from it", and the Library's item menu drops Open, Import into the open Performance, New part and New Performance. Audition and favorites stay.
- The standalone opens on the plugin's page from the first graph that has an instrument tile (once, and only while Play shows), through the same `play_open_node` Play's plugin pages use. Not at start: the graph is not known yet.
- Settings is allowed in embedded mode only for the standalone, and `Id::applies` gives it only MIDI controllers and Audio. Quick settings offer both rows.
- Open a Sound file is UI-only, three requests: `library.contents` (find the first `kind: sound` item), `library.install` with `items: [id]` (choosing items skips the job path, so it answers at once), then `parts.loadSound`. No new engine method.

## Watch out
- The Sound lists are not narrowed to the standalone's plugin: `library.query` has no plugin filter, so loading another plugin's Sound still replaces the pinned plugin. That needs an engine field.
- Adding a row to the Sound screen's list breaks five label assertions (shellpages, sounds_filters, pages), including one that slices off the trailing rows by count.

In the code: ui/src/profile.rs (`standalone`), ui/src/shell.rs (`open_pinned_plugin`, `go_inner`), ui/src/settings_app.rs (`Id::applies`), ui/src/shell/quick_glue.rs, ui/src/edit.rs (`tiles_of`), ui/src/parts.rs (`tools`), ui/src/sounds.rs (`Request::OpenFile`, `InstallSound`), ui/src/library/actions.rs (`item_menu`); tests in ui/src/tests/embedded.rs, pages.rs, library_items.rs.

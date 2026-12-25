---
title: "A page titled from its parameters' module uses the plugin's own path, not the one the editor makes up from names"
author: Jacob
date: 2026-12-25
branch: opus-908-909-switch-hidden
cost: { minutes: 16, tokens: 174037 }
id: l-fa53fb3a
scope: repo
status: active
src: agent
touches:
  - core/control/tests/layout_docs.py
  - core/layout/rust/src/lib.rs
  - core/layout/rust/tests/title_from_module.rs
  - docs/layout-file.md
  - docs/layout-file.schema.json
  - docs/plugin-porting.md
  - ui/src/params.rs
  - ui/src/tests/plugin_layout.rs
---

## Decided
- A layout page may be titled by the last part of the module path of its first parameter that is not hidden. A control hidden only by a visibility rule still counts as first: its value changes while playing, and a tab would rename itself.
- The layout reader is given the module paths the plugin declares. For a plugin of many parameters with no modules, the generated editor makes modules up from the names' leading words; read by the layout, those titled every tab "Osc" instead of the title the file gives.

## Watch out
- Giving the reader the declared paths also makes a layout's references by module resolve in the UI as they do in the plugin check, for such a plugin. Before, the check passed a file the UI could leave out.
- The page shown and a table's chosen row are found again by page title. When the model renames a page, the page in the same place is shown and a table's chosen row on it starts over.
- A layout with these titles names its parameters by id: a reference by module stops resolving when the module is renamed, and the whole file is left out.

In the code: `Drawn::title` in core/layout/rust/src/lib.rs, `take_list` and `keep_page` in ui/src/params.rs.

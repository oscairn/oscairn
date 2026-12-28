---
title: "A plugin's own UI reaches the shell through window.info, read again as hostile at every step, and the view toggle is not yet remembered"
author: Jacob
date: 2026-12-28
branch: opus-393-shell-pick
cost: { minutes: 31, tokens: 232091 }
id: l-b3d0135c
scope: repo
status: active
src: agent
touches:
  - ui/Cargo.lock
  - core/Cargo.lock
  - core/control/rust/src/session/packages_install.rs
  - ui/src/params.rs
  - ui/src/shell.rs
---

## Decided
- The install keeps the manifest's `ui` block as its own file beside `plugin.json`, not inside it: the code that rewrites `plugin.json` (claims, kept flags) would otherwise have to carry it, and the version folder is already on the install's undo list, so a cut install takes it back too.
- It is written only when this install stored a build: a build that was already there and kept keeps the UI it came with. A same-version package without a block removes the file.
- `window.info` reports it, written again from what was parsed (never the file's bytes), with `uiModule` for the engine's platform. No new method: the RFC names none, and the page already asked `window.info` for the plugin window.
- The shell links the package crate to call `Ui::pick` itself, because only the shell knows the room below the top bar and the size changes live on the desktop. Every crate that adds to ui/Cargo.lock was already in core/Cargo.lock at the same version.

## Watch out
- The toggle lasts only while the page is open. Keeping it per plugin and part on the device means a new config file, which also has to go on the factory reset's list, the backup's list and the restore list, with the shared-config locking the UI tests use. That is left, so RFC 0048 step 3 stays unchecked.
- A picked custom mode cannot be shown until a UI module can run (steps 5 and 7). The generated editor stands in, with a calm line.
- The shell now sends `window.info` whenever a plugin's page opens, so fake engines in shell tests that return on unknown methods need an answer for it.

In the code: core/control/rust/src/session/packages_install.rs (PLUGIN_UI, read_plugin_ui), Session::plugin_ui, rpc.rs "window.info", ui/src/params.rs own_pick / own_line / BarTool::OwnUi, ui/src/shell.rs params_plugin.

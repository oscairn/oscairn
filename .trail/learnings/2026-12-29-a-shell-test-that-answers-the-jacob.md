---
title: A shell test that answers the engine until it is quiet hangs on the Play screen; drive Settings switches from the Settings screen
author: Jacob
date: 2026-12-29
branch: opus-992-keyboard
cost: { minutes: 27, tokens: 118587 }
id: l-755bcd1e
scope: repo
status: active
src: agent
touches:
  - core/factory-reset/rust/src/lib.rs
  - core/package/rust/src/backup/mod.rs
  - ui/SETTINGS-APP.md
  - ui/src/settings.rs
  - ui/src/settings_app.rs
  - ui/src/settings_look.rs
  - ui/src/shell.rs
  - ui/src/shell/settings_glue.rs
  - ui/src/tests/piano.rs
  - ui/src/tests/settings.rs
---

## Decided
The on-screen keyboard switch (#992) lives on Settings' Start page beside the control popup, kept as its own on/off file that falls back to the profile's onScreenKeyboard. Its shell test opens the keyboard from the top bar while Settings is shown, since the keys icon is on every screen.

## Tried and ruled out
Going to Play first and then using the settings test fixture's serve loop: Play keeps polling the engine faster than the loop's quiet window (three 60 ms waits), so serve never returns and the test hangs until killed.

## Watch out
A new Start-page switch also needs its file in the factory reset's and the backup's lists, and the Start page's labels test lists every row.

In the code: `Shelf::serve` in ui/src/tests/settings_shell.rs; `Start` in ui/src/settings_look.rs; `offer_screen_keys` in ui/src/shell.rs; `SETTINGS` in core/factory-reset/rust/src/lib.rs, `CONFIG_SETTINGS` in core/package/rust/src/backup/mod.rs.

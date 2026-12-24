---
title: "A factory reset runs before a waiting restore, and a new settings file belongs in three lists"
author: Jacob
date: 2026-12-23
branch: batch-1222g
cost: { minutes: 99, tokens: 355851 }
id: l-5516d018
scope: repo
status: active
src: agent
touches:
  - ui/src/tests/play_controls.rs
  - core/engine/tests/worker_host.cpp
  - ui/src/settings.rs
  - ui/src/tests/settings_backup.rs
  - ui/src/apps/host.rs
  - ui/src/apps/mod.rs
  - ui/src/shell/home_glue.rs
  - ui/src/tests/home_apps.rs
  - core/factory-reset/rust/src/lib.rs
  - core/package/rust/src/backup/mod.rs
---

## Decided
When both wait for the engine's next start, the reset goes first and the restore after it, so a restored setting is not removed again. The UI, which reads its settings before the engine starts, therefore takes nothing from a waiting restore while a reset waits.

A new file that keeps a setting is named in three places, or it survives a reset, is missing from a backup, or is read too early after a restore.

In the code: `SETTINGS` in `core/factory-reset/rust/src/lib.rs`, `CONFIG_SETTINGS` or `DATA_SETTINGS` in `core/package/rust/src/backup/mod.rs`, `RESTORED` in `ui/src/settings.rs`. `home.json` was missing from all three because Home, the reset and the backup were built on separate branches.

## Tried and ruled out
Keeping a restore staged through "erase everything": the staged files are the user's data too, and erasing means all of it. The backup itself is untouched and can be restored again.

## Watch out
The test that compares the reset's list with the code finds only files read through the UI's `read("...")`. One opened another way, as Home's is, is not caught by it.

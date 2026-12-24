---
title: "A restore is prepared by the running engine and put in place by its next start; packages in a backup are listed, never copied"
author: Jacob
date: 2026-12-23
branch: opus-149-backup-restore
cost: { minutes: 68, tokens: 820589 }
id: l-80a924aa
scope: repo
status: active
src: agent
touches:
  - ui/src/settings.rs
  - docs/rfcs/0038-diagnostics-backup-and-reset.md
---

## Decided
- A restore checks and copies everything into a staging folder, and the engine's next start moves it into place before it reads anything. The running session keeps favorites, the sample libraries' list and measurements in memory and writes them back, so files changed under it would be lost or mixed.
- Installed packages are only listed in a backup. Code comes back through an install, which checks its signer; a backup folder is as untrusted as any file and has no signature.
- A repository's highest seen serial is never restored: a made-up one from a file would stop every later update.

## Tried and ruled out
- Doing the work in each control layer: the C++ and the Rust one must answer alike, so the logic is in one Rust crate both call.
- A random ID for an item kept beside the one here: restoring the same backup twice made a second copy. The ID now comes from the item's contents.

## Watch out
- The UI reads its theme and settings before the engine starts, so it takes those from the stage itself. A new settings file has to be added to the list in the backup code, and to the UI's list when the UI reads it at its start; one that is in neither is named as left out when it is in the data folder.
- One bad sample pack in the store makes every sample fail, so restored packs are fully verified before they are moved in.

In the code: core/package/rust/src/backup/ (DATA_SETTINGS, CONFIG_SETTINGS), core/control/src/backup.cpp applyRestore, ui/src/settings.rs take_restored, `system.backup` and the four beside it.

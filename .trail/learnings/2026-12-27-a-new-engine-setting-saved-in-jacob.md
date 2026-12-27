---
title: "A new engine setting saved in the data folder must be added by hand to the factory reset's and the backup's lists"
author: Jacob
date: 2026-12-27
branch: opus-434-usb-audio
cost: { minutes: 12, tokens: 161862 }
id: l-8a5fe81d
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/local_socket.rs
  - core/control/rust/src/rpc.rs
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/performance.rs
  - core/control/rust/tests/usb_level.rs
  - core/factory-reset/rust/src/lib.rs
  - core/package/rust/src/backup/mod.rs
  - docs/control-protocol.md
  - docs/control-protocol.schema.json
  - hosts/README.md
---

## Decided
A Settings-level option the control layer saves as its own file in the engine's data folder (keep-tempo, scene-select, usb-level) is named in two more places: the factory reset's settings list and the backup's data settings list. Otherwise a reset leaves it behind and a backup drops it.

## Watch out
No test catches a missing entry for a control-layer setting. The reset's drift test checks only that each listed name still appears in the code, and that every file the UI reads is listed. A file the engine writes but nobody lists passes. Both lists are fixed-length arrays, so adding a name means changing the length too.

In the code: core/factory-reset/rust/src/lib.rs `SETTINGS` (test `the_settings_are_those_the_code_keeps`), core/package/rust/src/backup/mod.rs `DATA_SETTINGS`; the settings themselves in core/control/rust/src/session/performance.rs (`saved_keep_tempo`, `saved_usb_level`).

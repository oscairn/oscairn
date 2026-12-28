---
title: "A plugin stranded by a plan change keeps the keys it held in its Activity, so its return can release each one"
author: Jacob
date: 2026-12-28
branch: opus-959-host-harden
cost: { minutes: 13, tokens: 118661 }
id: l-f6e8feae
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/budget.rs
  - core/engine/rust/src/lib.rs
  - core/engine/rust/src/route.rs
  - core/engine/rust/src/run.rs
---

## Decided
When a plugin leaves the plan holding notes, the keys (channel x key bitmap) and note ports it held go into its Activity. That is the only per-plugin state that outlives the plan; the route ledger may be cleared or freed before an undo brings the plugin back. On return, the wildcard choke still goes first, then a note-off for each recorded key on each recorded port, because a plugin may ignore key = -1. A retired MIDI connection likewise sends a note-off per note before CC 120, because a plugin may ignore CC 120.

## Watch out
Ports are kept as a mask, not per key, so a multi-port plugin gets note-offs for keys on ports that did not hold them. That is harmless for a key that is not down. A long release list sets release_overflow, which resets the plugin.

In the code: Activity::stranded_keys / stranded_ports (budget.rs), Run::adopt (run.rs), NoteRoute::retire (route.rs). (#959)

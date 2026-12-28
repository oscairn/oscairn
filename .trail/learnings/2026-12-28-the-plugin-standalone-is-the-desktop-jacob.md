---
title: "The plugin standalone is the desktop app in the DAW editor's embedded mode, with the engine opening one part playing the plugin"
author: Jacob
date: 2026-12-28
branch: opus-402-shell-standalone
cost: { minutes: 22, tokens: 211895 }
id: l-4c344d11
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/performance/sounds.rs
  - hosts/engine/tests/standalone.py
  - ui/src/lib.rs
  - ui/src/desktop.rs
  - hosts/engine/rust/src/options.rs
---

## Decided
The Oscairn-shell standalone (RFC 0048 step 11, #402) is not a new program. `oscairn-ui --standalone PLUGIN` switches the
desktop app's profile to the DAW editor's embedded mode (#954: Performance and Library only, Play as the root, one window)
and passes `--standalone` on to the engine it starts. The engine, instead of reopening the last Performance, opens a new
unsaved Performance of one part named after the plugin, playing it from its init Sound (`Session::new_standalone`, built on
`new_performance(None)`, `add_block`, `add_part`, `insert_into_part`, then `clear_history` so nothing is unsaved or undoable).
Save/Open/Export Sound are the part's existing Sound screen.

## Watch out
- The engine's startup Performance is built before `--standalone` replaces it, and it needs Basic Synth in the plugins
  folder: a test that runs the engine binary must pass `--plugins` naming the synth's folder, or the session does not start.
- Not pinned yet: Add Part and other plugins are still offered in the embedded shell, and it has no Settings app, so the
  audio and MIDI devices come only from the command line.
- A note sent over its own connection ends with that connection: the engine test holds one connection for the whole run.

In the code: ui/src/lib.rs (`standalone_profile`), ui/src/desktop.rs (VALUED), hosts/engine/rust/src/options.rs and main.rs,
core/control/rust/src/session/performance/sounds.rs (`new_standalone`), hosts/engine/tests/standalone.py.

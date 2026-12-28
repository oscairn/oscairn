---
title: "The shell runs a plugin's own screen and owns its keys, but no transport yet carries the focus map, so every module is touch-only"
author: Jacob
date: 2026-12-28
branch: opus-396-wire-shell
cost: { minutes: 19, tokens: 294602 }
id: l-fe9fd143
scope: repo
status: active
src: agent
touches:
  - ui/src/shell/own_glue.rs
  - ui/src/tests/plugin_screen.rs
  - ui/src/params.rs
---

## Decided
- The plugin page's own screen is started by the shell after every event (with_app calls own_sync): it runs while the page shows and its pick is the plugin's own UI, and stops when the page goes or the pick changes. It is not a separate state machine in params.rs; the page only says which module (own_module) and flips to the generated editor (own_generated).
- A module that cannot start, crashes, hangs or goes over memory turns the page's toggle off (the generated editor shows, the host's report is in the bar). It is not restarted at once: it starts again when the page next opens or the toggle is pressed, so a crashing module cannot loop through the host's 3-a-minute limit by itself.
- While its surface is in front, the shell's act() sends the panel's navigation to focus.rs before the compositor's app path, which would pass keys to the module. A move into the bar's pane (move:2) gives the top bar the cursor, so the toggle and Back stay reachable by hardware.
- Back held is timed only on the computer keyboard (press to release, or 600 ms). The panel's Back is a short Back: the engine's navigation totals report the release of a confirming control only, and the Rust engine has no production caller of controller_control_with_navigation yet.

## Tried and ruled out
- Tapping the bar's "Plugin's screen" action by index in a FANTOM-profile shell test: the bar folds its tools into More there, so the tap opens the menu. The tests reopen the page instead.

## Watch out
- No transport carries a module's focus map to the shell or the shell's calls back. The RFC says "its UI channel", but the engine relays UI channels only between a plugin and its UIs. own_map and own_send are the two ends to fill in.
- The install still leaves ui/<platform>/ behind, so on a real package manifest() finds no program and the generated editor shows with why in the bar.
- A fake compositor in shell tests has to confirm the front change with a second surfaces message, as the real one does. Otherwise the shell's front reads 0 again and closing does not hand the screen back.

In the code: ui/src/shell/own_glue.rs (own_sync, own_act, own_back_down/up, own_answered, own_stopped), tokens from 1 << 62; ui/src/params.rs own_module / own_generated; tests ui/src/tests/plugin_screen.rs.

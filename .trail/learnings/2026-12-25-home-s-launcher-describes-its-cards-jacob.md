---
title: "Home's launcher describes its cards and the shell draws them, and asks once and waits instead of polling"
author: Jacob
date: 2026-12-25
branch: opus-68-shell-launcher
cost: { minutes: 74, tokens: 1017266 }
id: l-cc81dd9a
scope: repo
status: active
src: agent
touches:
  - hosts/common/rust/src/profile.rs
  - ui/src/bin/oscairn-launcher.rs
  - docs/profile.schema.json
  - docs/rfcs/0022-apps-and-requests.md
  - docs/rfcs/0030-system-shell-launcher-and-navigation.md
  - docs/rust-ui.md
  - hosts/audio/rust/src/profile.rs
  - hosts/standalone/CMakeLists.txt
  - tools/release-macos.sh
  - ui/CMakeLists.txt
---

## Decided
- The launcher is a program of its own that sends text (title, lines, values, actions), because no app can draw on a device's screen yet. Any launcher then works on every screen, and killing it costs only the cards.
- The shell's request is held by the launcher until its cards differ from those the shell has. Nothing is asked at rest, and a change shows at once.
- A launcher that does not answer is not a fault: Home becomes the shell's plain list, with no notice and no question about memory, so it can never let the next song go.
- Quick settings is the bar's last cursor stop, but moving up out of a screen still lands on the last action, one stop before it.
- The time gives way first in a narrow bar, so the Setlist's Play stays a button.

## Tried and ruled out
- Reading the Performance only when the graph changes: the unsaved mark can change with no such notice, so the launcher also reads it again each time Home shows.
- Noticing a newly chosen launcher from the package records alone: the choice is kept in another file, so Home kept the old one until a package changed.

## Watch out
- The engine announces an added scene only once the edit is committed; a test against the real engine must commit.
- No built-in profile says what tells the device the time, so no device shows it yet. Whether the FANTOM keeps time while off is not known.
- The Setlist, shown again, opens the bank of the song that is open, not the bank last looked at.
- The end-to-end test is skipped without an engine; the program to give it is the one CMake builds, not the cargo binary's name.

In the code: ui/src/shell/launcher_glue.rs, ui/src/bin/oscairn-launcher.rs, ui/src/cards.rs, ui/src/shell/quick_glue.rs, `look_at_apps` in ui/src/shell/home_glue.rs, `bar_enter` in ui/src/shell.rs, OSCAIRN_ENGINE=build/hosts/engine/oscairn-engine, `graph.commit`.

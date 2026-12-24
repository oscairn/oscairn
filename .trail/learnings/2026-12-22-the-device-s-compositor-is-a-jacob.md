---
title: "The device's compositor is a program of its own that starts the UI, and on the FANTOM it stays off until measured"
author: Jacob
date: 2026-12-22
branch: opus-263-wayland-shell
cost: { minutes: 80, tokens: 662918 }
id: l-0e8483e3
scope: repo
status: active
src: agent
touches:
  - os/scripts/boot-test.py
  - ui/compositor/src/server.rs
  - ui/compositor/src/tests.rs
  - ".github/workflows/ci.yml"
  - CREDITS.md
  - core/CMakeLists.txt
  - devices/roland-fantom0/bundle/oscairn-fantom-start
  - devices/roland-fantom0/tests/fantom_start.sh
  - docs/fantom-0.md
  - docs/rfcs/0022-apps-and-requests.md
---

## Decided
The Wayland compositor (#263) is a separate small program that owns the display and starts the UI as its client, not code inside the UI: a client's bad memory or a stuck app then cannot take the UI's process down, and the UI still draws straight on the display when the compositor can show nothing (status 69, which the start scripts act on once).
The images boot into it; the FANTOM does so only with OSCAIRN_COMPOSITOR=1, because its cost to the audio is unmeasured there and nobody could power-cycle the unit (#390 measures it).

## Tried and ruled out
Counting on the Wayland library to clear away a client it has ended: it does so only when some client next sends something, so an app that cut its shared memory short stayed on the screen. The compositor reads that client once itself after painting.

## Watch out
Keyboard focus is given when a window comes to the front, and the UI is in front from the start: it needs the focus with its first picture, or a computer keyboard is dead until an app has come and gone. The boot test presses a key before it starts any app for this.
A second image build in the same volume does not rebuild Oscairn's package after a source change: it reports success and the boot test runs the old program.
In the code: ui/compositor/src/server.rs (focus, Shell::turn), os/scripts/boot-test.py (second_app); rebuild with `os/scripts/container-build.sh DEFCONFIG oscairn-rebuild all`.

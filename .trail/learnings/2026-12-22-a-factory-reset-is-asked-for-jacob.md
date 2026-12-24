---
title: "A factory reset is asked for now and done at the engine's next start, inside Oscairn's own two folders only"
author: Jacob
date: 2026-12-22
branch: opus-205-factory-reset
cost: { minutes: 27, tokens: 14843 }
id: l-d27935fa
scope: repo
status: active
src: agent
touches:
  - hosts/engine/main.cpp
---

## Decided
The reset is a request kept on the disk and done by the engine at its next start, before anything is open. Removing the library under a running engine would break the open index and the plugins' samples, and a restart from the screen is not possible on the FANTOM. It also makes the reset cancelable until then, survives a power cut (the request goes last), and never interrupts playing, so RFC 0038's "refused while playing" is not needed.

"Erase everything" empties both folders whole instead of a list of names, because installed packages may name folders of their own; a list would silently leave some of the last owner's data. "Reset settings" is the opposite: a fixed list of files, so anything not listed is kept.

The package repositories and the trust store survive a settings reset, since the installed packages that are kept update by them.

Apps can never ask for a reset, whatever permission they have: the method is left out of the apps' table on purpose.

## Tried and ruled out
Leaving all of it to the engine: on a computer the UI starts first and has read the theme before the engine clears it, so the UI clears the settings files itself, and only those, as an engine may already be running.

## Watch out
An engine restarted after a crash does a waiting reset too. What cannot be removed is logged and not tried again, or it would erase new work at every later start.

In the code: core/factory-reset/rust (the SETTINGS list; its test fails when the UI's settings reader reads a file that is not on it), system.reset in both control layers, rust_reset_apply in hosts/engine/main.cpp. The engine's Python tests need a build with OSCAIRN_STANDALONE=ON; without it they are absent, not failing.

---
title: "A second Shell, such as the desktop keyboard window, is made and shown only outside an app's turn"
author: Jacob
date: 2026-12-29
branch: opus-992-keyboard
cost: { minutes: 31, tokens: 273016 }
id: l-5654b16f
scope: repo
status: active
src: agent
touches:
  - ui/src/shell.rs
  - ui/src/windows.rs
---

## Decided
The on-screen keyboard's desktop window (#992) is another `Shell` showing only the piano (`piano-window`), its PianoState callbacks wired to the owning window's app. It is made on a zero-delay timer, and shown or hidden by a deferred sync that reads the wanted state when it runs, never inside `with_app`.

## Tried and ruled out
Calling `Shell::new()` from inside the owning app's turn (`with_app`): the new shell's first layout ran an init callback that called `with_app` again, and the RefCell panicked ("already borrowed"). Slint globals are per `Shell` instance (generated `SharedGlobals::new` per shell), so the new window's PianoState is its own. The re-entry came from another side effect of creating the shell, not from a shared global.

## Watch out
Only the headless test platform saw this; the real winit backend was not run. Scheduling show and hide as two separate zero-delay timers can run them out of order, so the sync reads `piano.is_some() && piano_popped` when it fires.

In the code: ui/src/shell.rs `open_piano`, `sync_piano_window`, `wire_piano_window`; ui/src/windows.rs `piano_window`.

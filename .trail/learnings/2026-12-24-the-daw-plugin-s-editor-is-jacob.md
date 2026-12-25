---
title: "The DAW plugin's editor is the whole UI on a thread of its own, drawn in software into the DAW's window, and talks to its Session over a private socket"
author: Jacob
date: 2026-12-24
branch: opus-304-daw-ui
cost: { minutes: 148, tokens: 1081523 }
id: l-79b8eae1
scope: repo
status: active
src: agent
touches:
  - ui/src/embed.rs
  - hosts/plugin-clap/rust/src/gui.rs
  - hosts/plugin-core/rust/src/lib.rs
---

## Decided
Each editor runs Oscairn's normal UI on its own thread, rendered in software, and a small view for each system shows the picture inside the DAW's window. The UI keeps its state per thread, so instances are apart and a slow screen never holds up the DAW. It is a client of the instance's own control thread, like every other UI, so the audio thread has no part in it.
The editor's own requests mark the DAW's project as changed; what the DAW automates does not, though both are edits to the Session. Changes are therefore compared around the socket's poll alone.

In the code: ui/src/embed.rs and embed/{mac,win,x11}.rs, hosts/plugin-clap/rust/src/gui.rs, `Control::serve` in hosts/plugin-core/rust/src/lib.rs, ctest plugin-clap-gui.

## Tried and ruled out
Comparing the Session's changes over a whole tick: automation then marked the project as changed.
Linking fontconfig on Linux: builds then need its headers and the plugin a library a computer may lack; it is looked for at run time instead.
A plugin's own window in the DAW's process on macOS: AppKit ends a process that uses it off its first thread, so there it needs the plugin in a worker.

## Watch out
The first screen opens before the engine's socket is connected, and a request sent then is dropped, not queued. The Library stayed empty for good when the editor lost that race, about four opens in five on Linux and none on the Mac. A screen that can be the first one shown must ask again once connected (shell.rs, Event::Connected).
A single passing run of the window test showed nothing of that: repeat it, on Linux too.
"0 tests failed" is part of ctest's summary of a pass; a mutation script that looks for "tests failed" calls every survivor caught.
Never build while a mutation script is still changing the same tree.
Windows' view has only been compiled.

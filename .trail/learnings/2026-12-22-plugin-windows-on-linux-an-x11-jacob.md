---
title: "Plugin windows on Linux: an X11 window through libxcb opened at run time, serviced by the worker itself"
author: Jacob
date: 2026-12-22
branch: opus-126-plugin-windows
cost: { minutes: 170, tokens: 8012 }
id: l-0309501d
scope: repo
status: active
src: agent
touches:
  - core/clap-host/rust/src/window/x11.rs
  - core/clap-host/rust/src/host.rs
  - core/engine/rust/src/worker/mod.rs
  - hosts/audio/AudioEngine.cpp
  - hosts/engine/tests/plugin_window.py
---

## Decided
- The CLAP host makes its Linux windows through libxcb, opened at run time, not through the x11rb crate the UI already uses. The CLAP host crate must build offline with no crates.io dependency (the CLAP tools and the plugin SDK build it with their own locks), and a device without X should need no library. libxcb rather than Xlib because Xlib's default error handler ends the process, which for a plugin placed in the engine is the engine.
- While a window is open the worker runs the plugin's timers and descriptors itself every 10 ms. An X11 editor gets its events that way, and the engine asks a quiet worker only every 100 ms.
- Between the engine's requests the worker refuses a plugin's asks of the engine (assets, libraries). The engine would read such an ask as the answer to its next request, and the two would lose step.
- The engine's own loop runs waiting window events after each 5 ms tick, as an explicit call of the engine and not inside the host's service: the DAW plugin hosts plugins too, and must not take events from the DAW's loop.

## Tried and ruled out
- Running the plugin's whole service in the worker between requests: a restart in it activates the plugin, which asks the engine for memory.
- Checking for silent samples with 128-frame blocks through a worker on a busy machine: idle takes with no window had gaps too. The engine test uses 2048 frames, which were clean at a load of 110.

## Watch out
- A restarted worker's X connection gets the same resource IDs as the killed one, so the same window ID does not mean the same window.
- An edit in the first block after a worker restart is overwritten by the values the engine restores.
- Xvfb resets when its last client leaves, dropping a client connecting at that moment: start it with -noreset.
- A Rust port of the audio engine's main loop must make the window events call too, or a plugin placed in the engine shows a dead window.

In the code: window/x11.rs, service_window, Engine::ask's listening flag, AudioEngine::tick, the engine-plugin-window test.

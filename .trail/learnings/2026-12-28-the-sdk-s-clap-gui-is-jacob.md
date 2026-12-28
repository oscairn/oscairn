---
title: "The SDK's CLAP GUI is a toolkit-neutral editor the plugin supplies, because the UI runner that would draw a plugin's UI module is not built"
author: Jacob
date: 2026-12-28
branch: opus-400-clap-ui-export
cost: { minutes: 11, tokens: 199557 }
id: l-4a26e349
scope: repo
status: active
src: agent
touches:
  - sdk/rust/oscairn-plugin/src/gui.rs
  - sdk/rust/oscairn-plugin/tests/gui.rs
---

## Decided
The Rust SDK answers every clap.gui call itself and checks the host's input, and the plugin hands it an Editor (size, hints, attach to the host's window, show, title). The SDK draws nothing: it stays MIT and free of Slint, and step 5's runner (#395) becomes one Editor later. Embedding is preferred; on Linux it is offered only when DISPLAY is set, else the editor floats on Wayland. The editor sits behind a mutex taken with try_lock, so a host that answers a resize request from inside another GUI call gets false rather than a deadlock or aliased state. A panicking editor is dropped, and the instance is not marked failed: a UI bug must not silence audio.

## Watch out
The Linux display rule reads DISPLAY and WAYLAND_DISPLAY at each call, so the GUI test is one #[test] that changes the environment while no other thread reads it. Splitting it into several tests makes them race on the environment.
Nothing here has opened in a real DAW yet: that needs an Editor built from a UI module.

In the code: sdk/rust/oscairn-plugin/src/gui.rs, the gui_* functions in src/ffi.rs, tests/gui.rs (ctest rust-sdk-cargo).

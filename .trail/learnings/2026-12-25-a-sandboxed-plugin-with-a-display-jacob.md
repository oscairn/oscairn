---
title: "A sandboxed plugin with a display may reach abstract sockets, or no plugin window opens on a new Linux kernel"
author: Jacob
date: 2026-12-25
branch: batch-1225b
cost: { minutes: 121, tokens: 164224 }
id: l-13384f26
scope: repo
status: active
src: agent
touches:
  - ui/slint/topbar.slint
  - ui/src/tests/launcher.rs
  - core/control/rust/tests/blocks.rs
  - core/clap-host/rust/src/sandbox.rs
---

## Decided
- The sandbox closes other processes' abstract sockets only to a plugin without a display. libxcb, as Ubuntu 24.04 ships it, asks for the X server's abstract socket first and gives up when that is refused with anything but "not there". Kernels from 6.12 can refuse it (Landlock's scopes), so every plugin's window failed to open there, and older kernels hid it.

In the code: `Files::new` in core/clap-host/rust/src/sandbox.rs; the `display` row of the `sandboxed` test in isolated.rs.

## Tried and ruled out
- Taking the failures for the container: the tests passed in the same container with the sandbox off.

## Watch out
- With a display, a plugin can so reach any program of the user's that listens on an abstract socket. It could already reach those that listen on a path.
- Three tests outside the engine's own fail on Linux with the sandbox: they are the DAW plugin's and the window's. Run the full ctest on Linux as a normal user, with Xvfb, unzip and xz installed, when the sandbox changes.
- A test's bundled plugins must not lie in its data folder: a worker cannot read them there.

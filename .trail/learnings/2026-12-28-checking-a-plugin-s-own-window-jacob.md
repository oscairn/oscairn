---
title: "Checking a plugin's own window live on macOS: run the engine alone and send window.show over its socket"
author: Jacob
date: 2026-12-28
branch: opus-391-open-plugin-window
cost: { minutes: 20, tokens: 101396 }
id: l-1d852b56
scope: repo
status: active
src: agent
touches:
  - docs/rfcs/0048-plugin-sdk.md
---

## Decided
A plugin window was checked on a real engine without the app: start the engine binary on its own, add the plugin with graph.add, and send the same window.info and window.show requests the Rust UI sends. Count the on-screen windows owned by oscairn-plugin-worker with CGWindowListCopyWindowInfo. session.status's audioUnderruns, deadlineMisses and lateBlocks, plus unchanged worker PIDs, show the audio kept running.

## Tried and ruled out
Clicking the window's close button with osascript and System Events: it hangs, probably waiting for an accessibility permission no one can grant unattended. The person-close path is covered by the clap_gui test instead.

## Watch out
- The engine host refuses to build in release without CARGO_PROFILE_RELEASE_PANIC=unwind.
- The socket path must fit sun_path (about 104 bytes), and a worktree path is too long for it. Put the socket in a short private folder (chmod 700).
- The engine looks for oscairn-plugin-worker (built by CMake) beside its own binary. Without it, plugins run inside the engine and no worker window is shown.
- --startup-performance needs oscairn-basic-synth.clap in the --plugins folder.
- Set OSCAIRN_DATA_HOME to a scratch folder so the owner's library is not touched.
- Kill the engine by PID: a pkill pattern can miss when the engine was started with a relative path.

In the code:
cargo build --release --features shell --bin oscairn-engine-host (hosts/engine/rust)
oscairn-engine --socket /tmp/X/c.sock --plugins DIR --startup-performance
The control socket speaks newline-delimited JSON-RPC 2.0.

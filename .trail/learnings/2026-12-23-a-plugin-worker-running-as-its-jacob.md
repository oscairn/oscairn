---
title: "A plugin worker running as its own user must report a deleted state in the same words as any other, or the notice calls it damaged"
author: Jacob
date: 2026-12-23
branch: batch-1222e
cost: { minutes: 1, tokens: 2698 }
id: l-52da8a04
scope: repo
status: active
src: agent
touches:
  - core/clap-host/rust/src/state.rs
---

## Decided
On a device the engine hands a plugin worker a copy of its saved state, as the worker runs as a user of its own. When that state is gone, the copy must fail in the same words a direct read fails in: the control layer tells "missing" from "damaged" by those words. Two branches met here, one that added the copy and one that added the notice, and each was right alone.

In the code: `copy_bundle` in core/clap-host/rust/src/state.rs answers with `fs_error`; the words are read by `state_file_missing` (session/performance/load.rs) and `stateFileMissing` (performance.cpp).

## Tried and ruled out
Trusting macOS and the hosted CI: neither runs the engine as root, so workers there keep the engine's user and the copy is never made. Only the control tests run as root on Linux show it.

## Watch out
Reading the memory map of another user's process needs its own capability, which Docker leaves out by default: without it the test of unprivileged workers waits in vain for the scan helper to reach the plugin.

In the code: docker run with `--cap-add SYS_PTRACE --cap-add SYS_NICE --ulimit rtprio=95`; tests `worker-unprivileged`, `control-refused-state-workers`. (#648, #331)

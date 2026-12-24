---
title: "A plugin's worker ends with its engine without asking the kernel to, and a stalled download asks its sink with no bytes"
author: Jacob
date: 2026-12-24
branch: opus-853-855-858-core-fixes
cost: { minutes: 29, tokens: 18819 }
id: l-39b80e13
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker_host/mod.rs
  - core/package/rust/src/tests.rs
  - core/control/rust/tests/worker_extra_block.rs
  - core/control/rust/tests/worker_unprivileged.rs
  - core/engine/rust/src/worker_host/node.rs
  - core/engine/rust/src/worker_host/os.rs
  - core/control/rust/tests/worker_hostile.rs
  - core/engine/rust/src/worker/hostile.rs
  - core/engine/rust/src/worker/mod.rs
  - core/engine/rust/src/worker/sys.rs
---

## Decided
- A worker leads a process group of its own; the engine ends the group before it reaps the worker, and only signals a pid it has not reaped yet. Reason: a plugin may start processes of its own, and a number once reaped may be another process's.
- A worker watches for its engine's end itself and gives itself two seconds to leave normally.
- A transport asks its sink with no bytes while nothing arrives, so a canceled download ends while the server is silent. Every sink must take a call with no data, and with status 0 before the server answered.
- A worker's folder has a random name. The engine's root folder around it is what the plugin's user cannot replace.

## Tried and ruled out
- PR_SET_PDEATHSIG on Linux: it fires when the thread that started the worker ends (a load's or a supervisor's), with the engine alive and playing.
- poll for a hang-up on macOS: with no events asked for, it never reports that the other end closed. The worker watches its parent process there instead (kqueue).

## Watch out
- A load refused after its node was made must let go of the control lock first: the node's drop takes it, and the load otherwise waits for itself for ever.
- As root on Linux the worker's records are one folder deeper than elsewhere: a test that looks at the folder's name must allow for it.
- A process that left the group (setsid) is ended only where the worker has a cgroup of its own.

In the code: worker_host/os.rs (CHILDREN, reap, kill_process, worker_user), worker/sys.rs (end_with_engine, end_group), web_transport/curl.rs and mac.rs, files/repository.rs (Web::get).

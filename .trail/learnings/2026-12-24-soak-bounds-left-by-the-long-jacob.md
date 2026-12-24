---
title: "Soak bounds left by the long-gig audit: what was fixed, what was already clean, and why the boot script's signal trap was left alone (issue 876)"
author: Jacob
date: 2026-12-24
branch: fable-876-soak-bounds
cost: { minutes: 51, tokens: 251353 }
id: l-d02eccba
scope: repo
status: active
src: agent
touches:
  - ui/compositor/src/server.rs
  - core/engine/rust/src/worker_host/mod.rs
  - core/control/rust/src/session/recording.rs
---

## Decided
- A hidden app's frame callbacks are capped at 64 per window; past that the oldest are answered. Answering is the only way to free one: letting the server's handle go leaves the object in the client's table until the client ends, so "drop the oldest" would not bound memory.
- Idle plugin hosts made for another sample rate, block size or memory limit go at the next placement, and only those nothing else holds (a load under way holds its own). They are let go outside the pool's lock, since each is asked to shut down and waited for.
- Without the log reader the engine's and UI's output files are cut to their last 1 MiB at each start. This bounds what restarts add up to, not one long run; the reader is what bounds that.

## Tried and ruled out
- The package install item ("the staging folder stays when the package cannot be opened or read") described the deleted C++. In the Rust control layer the folder is not made before the container opens, and the package reader removes it when a read fails (the package crate's own test covers that). No change.
- Ignoring the timer module's signal 42 in the boot script as the start script does: an ignored signal stays ignored across exec, and the boot script is also what starts Roland's application, which may wait for that signal rather than handle it. Not confirmed as a fault, cannot be tried without a power cycle, so left as it is. The once-a-second process scan there is a steady cost, not growth.

## Watch out
- The worker-folder fix is tested through a small helper with a doorbell name that cannot be made; the real case (Linux as root, out of descriptors) and the memory group folder's removal are not exercised by any test.
- The lane branches of 2026-12-24 start from unmerged local work, so `trail check` against origin's main reports that base's conflicts; `trail check --base <the commit the branch started at>` shows the lane's own.
- The compositor's tests and the FANTOM start script's test run only on Linux (Docker here: the CI Rust image plus libxkbcommon-dev, libinput-dev, libudev-dev, xkb-data).

In the code: ui/compositor/src/server.rs (MAX_CALLBACKS), core/engine/rust/src/worker_host/mod.rs (pool::pick, home_or_none, join_cgroup), core/control/rust/src/session/recording.rs (service_recording), devices/roland-fantom0/bundle/oscairn-fantom-start (sink).

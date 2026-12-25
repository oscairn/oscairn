---
title: "Run the Linux worker tests in Docker as a normal user, because as root they fail for reasons that are not the change"
author: Jacob
date: 2026-12-24
branch: opus-daw-core-features
cost: { minutes: 93, tokens: 114979 }
id: l-e176f458
scope: repo
status: active
src: agent
touches:
  - hosts/plugin-core/rust/tests/plugin_core.rs
  - hosts/plugin-clap/rust/tests/clap_transport.rs
  - core/engine/rust/src/worker_host/os.rs
---

## Decided
Judge the DAW plugin's worker tests on Linux by a run as a normal user, as CI does. A container runs as root by default, and as root the engine starts each plugin worker as another, unprivileged user. That user probably cannot reach the files the tests make, so a sampler's load report stays empty and a copied plugin never plays.

In the code: `worker_user` in os.rs; build as root, then `chown -R 1000:1000` the build folder and run ctest under `setpriv --reuid 1000 --regid 1000 --clear-groups env HOME=/tmp`.

## Tried and ruled out
- Blaming the busy machine: the two plugin tests failed the same way with little else running.
- Running a test program by hand without ctest: it lacks the block budget ctest sets, and fails on late blocks instead. In the code: `OSCAIRN_WORKER_BUDGET_US=50000`.

## Watch out
- Build the merge base beside the branch before calling a Linux failure old. In Docker on a Mac, control-worker-deadline fails on both, and control-rust cannot start as a normal user there.

---
title: "The worker host in Rust, second part: plugin hosts, chains and groups, the whole suite under the flag (#23 stage 2)"
author: Jacob
date: 2026-12-06
branch: rust-worker-host-pr2
cost: { minutes: 7785, tokens: 44426281 }
id: l-8fa77a7d
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker_host/mod.rs
  - core/plugin-host/src/rust_worker_host.cpp
  - core/engine/tests/worker_transcripts.py
---

Decided: the pool is Rust (worker_host/mod.rs, mod pool: pick, chain, grouped, spare; load_plugin as loadPluginInWorker). The face reads the placement from the C++ policy and passes it with each load: the policy's hosts and chain, whether its own-host list names the plugin (with the ".*" publisher entries), and the thread's PlacementGroup key and alone flag; the crashed set stays in Rust (separation and load failures record it). Watch out: (1) WorkerHost.cpp's pool was a function-local static whose destruction at exit asked every pooled host to shut down; Rust statics are never dropped, so pooled transcripts lacked the final Shutdown until HOSTS registered an atexit that drops the hosts and spares (spares first, the C++ order), skipped if the pool is locked then. (2) Test folders carry the PID, whose digit count can differ between runs; worker_transcripts.py now finds each absolute path string in a message (a length, then "/", a drive or the extended prefix), shortens the builds' folders to <build> and each digit run after a temporary name to "#", and writes the length again. (3) A stale base (5bbba56c, a setlist commit in batch-6) reverted all of #515's non-UI files on main; #535 restored them. Check git diff --stat origin/main...HEAD before a push. Measured on macOS: whole suite with the flag 325 of 325; all 16 recorded tests compared, 0 different; #350's steps-hosts, plugin-groups-rest-disabled and voice-importance-scenario 30 of 30 on each host.

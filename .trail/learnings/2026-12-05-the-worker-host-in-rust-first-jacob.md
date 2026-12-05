---
title: "The worker host in Rust, first part: one plugin per worker, the C++ face, transcripts compared (#23 stage 2)"
author: Jacob
date: 2026-12-05
branch: rust-worker-host
cost: { minutes: 7720, tokens: 44727486 }
id: l-f71e4ddd
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker_host/mod.rs
  - core/plugin-host/src/rust_worker_host.cpp
  - core/engine/tests/worker_transcripts.py
  - tools/worker-host-compare.sh
  - core/CMakeLists.txt
---

Decided: WorkerHost.cpp's engine side is Rust in core/engine/rust/src/worker_host (mod.rs: Process, supervisor, restart, memory fitting, cgroups; node.rs: a node's requests and recovery record; audio.rs: start, finish, rest, the extra block, carry and replay; os.rs and os_windows.rs: spawn, shared mappings, reap, usage; ffi.rs: oscairn_worker_host_*). OSCAIRN_RUST_WORKER_HOST=ON compiles plugin-host/src/rust_worker_host.cpp (a PluginHost face over ffi.rs) in place of WorkerHost.cpp. The face parses the node's description bytes itself (Worker.h's readParameters/readPorts, moved there from WorkerHost.cpp), keeps the node's WorkerTiming, and answers the worker's asset requests with the AssetResolver into the exact bytes WorkerHost.cpp sent (the oscairn_clap_assets table was not used: it folds an empty library root and a failed one together). The calls table's count is non-null only in the OSCAIRN_COST_COUNTERS copy of the face, so engine-cost-budget passes and the engine counts nothing. The Rust recorder is the cargo feature transcript, set only when OSCAIRN_WORKER_TRANSCRIPT and OSCAIRN_RUST_WORKER_HOST are both on: a configuration's choice, so one build of the staticlib (the hostile workers' reason against features does not apply). Proof: tools/worker-host-compare.sh runs each recorded test twice with C++ and once with Rust; worker_transcripts.py judges each transcript alone: byte-identical C++ runs must be byte-identical in Rust (a real-time worker's may instead be loose-equal: on CI arm two C++ runs of worker-service and worker-recovery agreed by chance and the Rust run differed only in when services and blocks fell), loose-equal ones (services dropped, F's request/done blanked, per node the untimed events and block lengths) must be loose-equal, and those whose two C++ runs differ even loosely (worker-recovery's restores, timing decides what is restored) are counted unstable. worker-vectors maps the plugin paths' Windows extended form (\\?\D:\...), so it passes in a build folder other than the recording's. macOS arm64: 77 deterministic, 9 paced, 5 unstable, 0 differ; a planted mutation (beat events not filtered) made 8 differ. Watch out: (1) CLAP_PARAM_IS_READONLY is 1 << 3; a hand-written 1 << 5 (IS_AUTOMATABLE) made restore skip every value, caught by worker-recovery and by the comparison. (2) After flags a parameter has 8 u32 fields, not 9. (3) The socket sentinel is !0 (-1 on POSIX, INVALID_SOCKET on Windows). (4) Transports are copied with copy_nonoverlapping: a typed copy may drop padding, and transcripts hold the bytes. (5) Build folders differ in length between the two builds; the script replaces them with <build> and fixes the string's length prefix. Shortcut in this part: the policy's plugin hosts and chains are ignored (a worker per plugin), so plugin-groups-*, plugin-hosts, voice-budget-workers, voice-importance-scenario, control-chain-placement and control-worker-prestart fail under the flag until the next part.

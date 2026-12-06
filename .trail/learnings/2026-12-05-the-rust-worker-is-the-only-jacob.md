---
title: "The Rust worker is the only worker; the C++ worker kept as recorded vectors (#23 stage 2, third part)"
author: Jacob
date: 2026-12-05
branch: rust-worker-default
cost: { minutes: 7603, tokens: 44656158 }
id: l-c639ddeb
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker/replay.rs
  - core/plugin-host/src/worker_common.cpp
  - core/CMakeLists.txt
---

Decided: the C++ worker's behavior is kept as core/engine/tests/worker-vectors/<CMAKE_SYSTEM_NAME>-<CMAKE_SYSTEM_PROCESSOR>/ (NNN.wt transcripts, NNN.expect FNV-1a hashes of every answer, saved folder and block's results, NNN.wt.d folders a request loads, and dirs: the recording's build and source folders). They were recorded on the four CI runners (worker-vectors-record, with the C++ worker, artifact worker-vectors-<os>) before Worker.cpp's worker half and worker_main.cpp were deleted. worker-vectors replays them to oscairn-plugin-worker and maps the recording's folders to this build's inside length-prefixed strings (moved_dirs), so the gate on a Mac checks vectors recorded under /Users/runner. Re-recording (OSCAIRN_WORKER_TRANSCRIPT=ON, then copy the CI artifact) is how a reviewed change of the worker's behavior updates them. The engine-side helpers moved from Worker.cpp to plugin-host/src/worker_common.cpp. Ruled out: committing the raw transcripts (257 MB for 416 on macOS; gzip 71 MB). Thinning gets one target to about 1.1 MB: only the first 16 blocks after each request other than Service are kept (Service comes every few blocks, and resetting on it kept nearly all of them), and input audio is generated from the block's sequence (planes' high bit) rather than stored (3.9 of 5.5 MB). Hashes rather than raw answers keep the .expect files small; a failure names the check, record and op, not the old bytes. Watch out: (1) only transcripts that load steady test fixtures are kept (replay.rs steady(): kick-clap-fixture-*, audio, follower, sysex, audio-midi fixtures; 350 of 416). Oscairn's plugins carry their version in their description and change with plugin work, and the voice, sample, sound-snapshot and recording fixtures call libm, whose last bits vary by OS release (stage 1's finding). So voice reports and importance are covered by the live tests, not the vectors. (2) Windows has 14 transcripts (worker-host, worker-service only). (3) A planted mutation (ok false at 64-frame blocks) made 11 of 350 transcripts differ.

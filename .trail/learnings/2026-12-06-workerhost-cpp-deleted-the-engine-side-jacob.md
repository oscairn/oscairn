---
title: "WorkerHost.cpp deleted, the engine side's behavior kept as hashed transcripts per CI runner (#23 stage 2, worker host third part)"
author: Jacob
date: 2026-12-06
branch: rust-worker-host-default
cost: { minutes: 8667, tokens: 45434509 }
id: l-fffcd15d
scope: repo
status: active
src: agent
touches:
  - tools/worker-host-vectors.sh
  - core/engine/tests/worker_transcripts.py
  - core/plugin-host/src/worker_common.cpp
  - core/plugin-host/src/Worker.h
  - core/CMakeLists.txt
---

Decided: WorkerHost.cpp is deleted and OSCAIRN_RUST_WORKER_HOST is gone; plugin-host/src/rust_worker_host.cpp (the face) is always built and goes with the C++ Session (RFC 0049). The C++ host's behavior is kept as core/engine/tests/worker-host-vectors/<CMAKE_SYSTEM_NAME>-<CMAKE_SYSTEM_PROCESSOR>/TEST.txt, one line per transcript of each of the 16 recorded tests: its kind over three C++ runs (deterministic, paced, unstable), whether its worker is real time, a hash of its exact records, a hash of its paced requests, and per node the block lengths and a running hash of its events after each block that had any. Recorded one time on the four CI runners (tools/worker-host-vectors.sh record build OUT 3, artifact worker-host-vectors-<os>, run 47638870386): Darwin-arm64 416 (363 deterministic, 45 paced, 8 unstable), Linux-aarch64 416 (389/23/4), Linux-x86_64 416 (404/8/4), Windows-AMD64 18 (13/0/5); about 108 KB a target. tools/worker-host-vectors.sh check build OUT runs each test with vectors alone and judges it (worker_transcripts.py check), recording a test once more when it differs; it is a step of CI's worker-vectors job (the OSCAIRN_WORKER_TRANSCRIPT build, where the Rust recorder is the cargo feature transcript), not a ctest: each test must run alone with its own transcript folder, and a nested ctest in a -j3 run clobbers the shared one; the gate does not build that configuration. worker_common.cpp keeps only realtime.h's helpers; Worker.h keeps the layout asserts, Reply, Writer/Reader and readPorts/readParameters for the face (which now includes realtime.h itself). Watch out: (1) plugin-groups-rest-0/-all's kill case loops until 90 blocks after the 100-block round in which the restarted host is back, so its survivors' transcripts hold as many rounds as the restart's latency allows: on macOS CI the Rust host was back a round sooner in about half the runs (C++ 6 of 6 the longer; #539's compare needed a retry there too). So a paced transcript's events may stop short of the recorded ones (a prefix), never differ. (2) The vectors hold on the runners they were recorded on, not on any machine: on a many-core Mac (macOS 27) plugin-groups' teardown destroys node 1 before node 0 differently from the macos-15 runner, and one worker-recovery paced transcript's requests differ; against vectors recorded on the same Mac all 16 pass. For a local check, record locally first. (3) Build, source and temporary folders (TMPDIR and its /private form) differ between machines: the script passes them as build=, source=, tmp= roots and the judge blanks them. Measured: the flagged Rust build held to the CI vectors on all four runners with no retry; a planted mutation (beat events always handed) made 11 of 16 tests differ locally (against vectors recorded on the same Mac); a change to the basic synth's output level changed none (no plugin output reaches a worker's input planes in these tests). #350's six tests (voice-importance-scenario, plugin-groups-rest-disabled, steps-workers, steps-hosts, stress-workers, stress-hosts) 30 of 30 on each host, interleaved, on macOS.

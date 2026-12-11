---
title: "voice-importance-scenario SegFault on arm CI: helpers' getenv raced the test's setenv"
author: Jacob
date: 2026-12-11
branch: graph-notes-rust
cost: { minutes: 7374, tokens: 44265295 }
id: l-6e59e6da
scope: repo
status: active
src: agent
touches:
  - core/engine/src/AudioHelpers.cpp
  - core/engine/tests/voice_scenario.cpp
---

Cause: AudioHelpers' threads (started by the first Graph) call makeRealtime, which on Linux reads OSCAIRN_AUDIO_THREAD_CORES and OSCAIRN_ENGINE_AUDIO_CORES with getenv on the helper thread. voice-importance-scenario calls setenv right after its first Graph (its add lambda), so glibc could move environ while a helper read it: SIGSEGV in getenv about 0.1 s in, no output. Seen once on batch PR #579's arm job; it predates #578 (graph note side), which does not touch this code. Reproduced in oscairn-ci-rust:24.04 on the arm Mac only with 12 parallel copies: 1 crash in 480 runs; alone, with gdb, after worker-failures or under the CI ctest command, 0 in about 140. Core file (docker --ulimit core=-1, core_pattern is plain 'core') gave the stack. Decided: AudioHelpers' constructor waits until every helper has passed makeRealtime (an atomic count with worker::waitWhileEqual/wake; the object is never freed), so nothing reads the environment after shared() returns. Not std::latch on the constructor's stack (reasoned, not observed): the waiter may destroy it while count_down still notifies. engine-helpers-environment forks 50 children that each make a first Graph with 16 helpers and add 20,000 variables (environ past the mmap threshold, so a moved one is unmapped): without the fix it crashed 5 of 5 runs in the arm container. Watch out: any other thread that reads the environment while a test calls setenv is the same bug (Rust std::env's lock does not cover C setenv).

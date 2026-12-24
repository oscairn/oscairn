---
title: "A new case that starts a plugin worker gets a test of its own, not a place in a test whose workers are held to recorded transcripts"
author: Jacob
date: 2026-12-23
branch: batch-1222e
cost: { minutes: 45, tokens: 159893 }
id: l-04523bc4
scope: repo
status: active
src: agent
touches:
  - docs/rfcs/0019-adaptive-ui.md
  - core/CMakeLists.txt
  - core/engine/tests/worker_host.cpp
  - tools/worker-host-vectors.sh
---

## Decided
The test that edits a plugin from its window while audio plays runs as a test of its own. It was first added to the main worker test, whose workers are compared one by one with the transcripts recorded from the deleted C++ worker host. Two more workers there failed the count (17 recorded, 19 now) on both Linux runners.

It kills its worker by the worker's own ID, not by listing processes, so the same code builds on Windows.

## Tried and ruled out
- Recording the vectors again for the new case: they hold what the C++ host did, and that host is gone, so a new recording would only compare the Rust host with itself.

## Watch out
- The ordinary test run, local or in a device build, does not make this comparison. All 438 local tests passed and only CI's worker vectors jobs showed it.
- Run the comparison as a normal user. As root on Linux each worker is a user of its own and gets its state from a copy, so about 15 transcripts differ in their requests with nothing wrong.
- The macOS vectors do not hold on newer Macs, so check in a Linux container.

In the code: worker-window-editing in core/CMakeLists.txt, editing() in core/engine/tests/worker_host.cpp, tools/worker-host-vectors.sh check BUILD OUT worker-host, a build with -DOSCAIRN_WORKER_TRANSCRIPT=ON, core/engine/tests/worker-host-vectors.

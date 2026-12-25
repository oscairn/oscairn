---
title: "A note effect is checked with a transport that starts at beat 0 and stops in every render, and a worker killed for memory first reads as a lost connection"
author: Jacob
date: 2026-12-24
branch: opus-822-824-827-ci-tools
cost: { minutes: 32, tokens: 167493 }
id: l-2dbc91b5
scope: repo
status: active
src: agent
touches:
  - core/control/CMakeLists.txt
  - core/control/rust/src/bin/oscairn-plugin-check.rs
  - docs/developer-guide.md
  - docs/plugin-porting.md
  - core/control/rust/tests/worker_sound_memory.rs
  - ".github/workflows/release.yml"
  - tools/test_release_plan.py
---

## Decided
The plugin check gives every note effect a playing transport at 120 BPM, always from beat 0, and stops it half a second before the render ends. A sequencer then makes its own notes, and two renders of one state send the same ones. This replaces the earlier warning that a sequencer's package cannot pass the import check.
A test that waits for a worker to be stopped for memory takes "connection lost" as well, but only with a delegated memory cgroup: the kernel ends the worker under a request, and its supervisor names the signal a tick later.

## Tried and ruled out
Showing that a drifting transport is caught by letting it run on from one render to the next: a render is two seconds, four beats at 120 BPM, which is one whole pattern, so it lands on the same step and the test passes. Start each render at an odd beat instead.

## Watch out
A check that an edit changes nothing also passes when no notes are sent at all; it must fail on zero notes too.
The memory test's failure shows only under load: 0 of 30 idle runs, 3 of 30 with 48 busy loops on 24 cores.

In the code: render in core/control/rust/src/bin/oscairn-plugin-check.rs, control-plugin-check-sequencer-same in core/control/CMakeLists.txt, core/control/rust/tests/worker_sound_memory.rs, OSCAIRN_CGROUP (#824, #827).

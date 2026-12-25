---
title: "Offline graphs now start their workers in real time and tell them the mode, and the recorded worker transcripts compare that as a worker started offline"
author: Jacob
date: 2026-12-25
branch: batch-1223b
cost: { minutes: 52, tokens: 312163 }
id: l-0730220e
scope: repo
status: active
src: agent
touches:
  - ui/src/embed/tests.rs
  - plugins/step-sequencer/rust/src/params.rs
  - core/control/rust/tests/graph_recovery.rs
  - ui/src/embed/x11.rs
  - core/engine/tests/worker_transcripts.py
  - core/engine/rust/src/plugin.rs
---

## Decided
The engine loads an offline graph's plugins into ordinary real-time workers and then tells each to render offline, because a DAW changes the mode back and forth. The deleted C++ host started those workers offline. The comparison with its recorded transcripts treats the two as the same: the one mode request before the first block is taken out and the worker counts as started offline. Everything else is still compared byte for byte.

In the code: started_offline in core/engine/tests/worker_transcripts.py; Plugin::load in core/engine/rust/src/plugin.rs; free-beat, harmony, sample-rate and sysex are the tests it concerns.

## Tried and ruled out
Recording the vectors again: they hold what the C++ host did, and that host is gone.

Taking out the mode request alone: a plugin that has clap.render activates again and reserves its memory again, so the engine's answer to that goes too.

## Watch out
CI's worker-host-check artifact can be checked on a Mac in seconds, without a build: worker_transcripts.py check with the runner's build, source and tmp folders as roots. A wrong tmp root shows up as differences in the tests that save files.

A busy runner's late block can be made on purpose: stop a random plugin worker for 80 ms again and again (kill -STOP, then -CONT) beside the test. CPU load alone hardly showed it. When running a control test by hand, check that it did not skip itself: without its fixtures it passes in 0.00 s.

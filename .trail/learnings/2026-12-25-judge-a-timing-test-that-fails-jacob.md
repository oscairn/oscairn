---
title: "Judge a timing test that fails on a busy Mac by running it alternately against a build of the base, and run the suite one test at a time"
author: Jacob
date: 2026-12-25
branch: batch-1223b
cost: { minutes: 255, tokens: 313723 }
id: l-b60401d2
scope: repo
status: active
src: agent
touches:
  - core/control/tests/transcripts/controls.txt
  - core/control/tests/transcripts/performance_load_sections.txt
  - core/control/tests/transcripts/performance_save_sections.txt
  - plugins/README.md
  - plugins/step-sequencer/rust/Cargo.lock
  - plugins/step-sequencer/rust/Cargo.toml
  - plugins/step-sequencer/rust/tests/vectors.txt
  - core/Cargo.lock
  - core/Cargo.toml
  - core/clap-host/rust/Cargo.toml
---

## Decided
A timing test that fails while the Mac is busy is neither waved through nor blamed on the change. The base is built in a worktree of its own, and the one test is run on both builds in turn, about 25 times, under the same load. In the first public release feature batch this cleared two tests: they failed about as often without the batch.

The step sequencer's version moved to 0.2.1 when it became Rust, since a plugin's version moves with its binary.

In the code: control-rust-timing (the kill test in plugin_groups_graph.rs, worker_logs.rs) and audio-rust-workers (the null device test in audio_host_sound.rs). Kill test 1 of 25 failed with the batch, 3 of 25 without; null device 12 and 13 of 25; worker logs 5 of 6 and 4 of 6, at a load of about 40 to 60 on 36 cores.

## Tried and ruled out
Six runs on each build: the kill test failed once with the batch and never without, which looked like a fault of the batch. 25 runs showed it was not.

Running the suite two tests at a time: the control tests share one cargo folder, so one waited for the other's lock, through its whole 20 minutes, and was reported as a timeout.

## Watch out
Compile the cargo tests before the suite (the same commands with --no-run), or the compile counts against each test's time limit.

When this was saved, the DAW plugin's core could learn parameters, warn before a switch, collect a project, list what is missing and route parts to outputs, but nothing in its editor called any of it: the core's branch and the editor's branch each left it to the other. Passing tests do not show this.

In the code: learn, unassigned_by, collect, absent and set_part_output in hosts/plugin-core/rust/src/lib.rs.

---
title: "The C++ control layer and engine are deleted; what main changed in it meanwhile was carried into the Rust by a line list, not by the merge"
author: Jacob
date: 2026-12-24
branch: opus-23-step5-delete-cpp
cost: { minutes: 89, tokens: 142478 }
id: l-a0de5ad6
scope: repo
status: active
replaces: l-6e192cae
src: agent
touches:
  - ".github/workflows/ci.yml"
  - CREDITS.md
  - README.md
  - core/README.md
  - core/clap-host/README.md
  - core/control/README.md
  - core/control/tests/layout_docs.py
  - core/lv2-host/README.md
  - core/lv2-host/rust/src/worker.rs
  - core/lv2-host/tests/production/ports-linux-check.sh
---

## Decided
The C++ control layer, engine, plugin hosts and engine shell are deleted, the DAW plugin's C++ core among them, so nothing grows beside them any more. What they answered stays as records that the Rust is held to. The records are not written again, with one exception: the engine core's vectors can be recorded from the Rust core, because a reviewed change to the core's behavior needs new ones and the C++ program that wrote them is gone.

Main kept changing the C++ while the branch deleted it, so each of main's C++ changes was looked up in the Rust before the merge was taken. The Rust shell lacked three things the C++ one did at its start: finishing a factory reset, finishing a restore, and joining the engine's memory group. They were added in the merge.

In the code: core/control/rust/src/start.rs (finish_reset_and_restore, join_engine_cgroup), core/engine/rust/src/vectors.rs (OSCAIRN_VECTORS_RECORD).

## Tried and ruled out
Resolving the merge by keeping the deletion and trusting the tests: a deleted file shows no conflict text, so main's fixes to it would have been lost without a word. A list of main's added lines missing from the result found them.

Giving the new panel numbers' records by hand: the two records were asked of main's own C++ again, in a throwaway worktree that merged main into the last commit that still had both the C++ and the recorder.

Helper scripts kept directly in /tmp: another program's file there with a standard module's name was imported instead of Python's own and broke every script.

## Watch out
A test that reads source files by name (the factory reset's list of settings does) fails only when it runs, not when it is compiled, so a deletion needs the whole test run.

A CMake target must not have the same name as the file it makes: ninja refuses the build with "multiple rules generate".

The owner had not yet played the FANTOM on the Rust shell when this was saved, and the checks listed as not carried over were not yet decided on.

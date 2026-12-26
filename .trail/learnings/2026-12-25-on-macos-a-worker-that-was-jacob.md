---
title: "On macOS a worker that was only stopped was taken for one that had ended, and killed with everything it had started"
author: Jacob
date: 2026-12-25
branch: batch-1225a
cost: { minutes: 30, tokens: 212454 }
id: l-a7f00ae7
scope: repo
status: active
src: agent
touches:
  - hosts/plugin-core/rust/tests/plugin_core.rs
  - core/engine/rust/src/worker_host/os.rs
  - core/control/tests/repository.py
  - ".github/workflows/ci.yml"
  - core/CMakeLists.txt
  - core/control/rust/tests/packages_install.rs
---

## Decided
The engine looks at a worker with waitid before it reaps it, so that it can end the worker's process group first. On macOS waitid tells of a child that is only stopped, even when asked for ended ones alone. The engine now reads how the child changed, and takes only exited, killed or dumped for an end. Otherwise a debugger, or anything that pauses a worker, would cost every sound that worker plays until the next note.

In the code: `reap` in core/engine/rust/src/worker_host/os.rs, `si_code` 1 to 3; the test is `a_stopped_worker_is_not_taken_for_an_ended_one` (#853).

## Tried and ruled out
- Taking the failed CI test for one more timing failure (#33). `killing_one_chains_process_silences_only_that_part_and_it_comes_back` had failed on busy machines before, at another check. This time it failed 8 of 30 runs on a Mac under load, and 0 of 24 with the engine side of the merge base and the same worker program; after the fix 0 of 60.
- An interrupted read in the worker taken for a closed connection: every read there already goes on after a signal.

## Watch out
- The worker's failure says "Plugin worker crashed (signal 9)" when the engine itself killed it, so the text does not tell who did.
- Compare the engine side and the worker program apart: run the merge base's test program with the branch's worker.

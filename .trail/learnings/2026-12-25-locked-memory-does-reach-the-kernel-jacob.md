---
title: "Locked memory does reach the kernel's reserved memory pool; the FANTOM's engine was large because of thread stacks and the C library's heap"
author: Jacob
date: 2026-12-25
branch: opus-912-fantom-ram-mlock
cost: { minutes: 45, tokens: 343102 }
id: l-4e8d10fb
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker/sys.rs
  - core/control/rust/tests/memory_lock.rs
---

## Decided
The engine's 169 MiB was not cold code kept in memory by the lock. About 67 MiB was thread stacks: Rust gives each thread 2 MiB, locked whole, and the C library keeps the stacks of ended threads (up to 40 MiB) but cannot give their pages back while they are locked. 21 of the heap's 60 MiB were holes, for the same reason. So threads off the audio path let go of their stack, real-time ones lock their own, ended stacks are not kept, and large blocks are mapped apart.

In the code: unlock_stack, lock_stack and apply_memory_policy in core/engine/rust/src/worker/sys.rs; GLIBC_TUNABLES in oscairn-session and oscairn-engine-run.

## Tried and ruled out
Unlocking cold memory so that the kernel may put it into its CMA reserve, as issue 912 proposed. Locked pages were already in the reserve on the unit. Linux 4.19 takes a movable page from there only when no other movable page is free, locked or not, so unlocking changes nothing; using less memory does. Setting Rust's thread stack size for the whole process: jobs such as an install would run on a quarter of the stack they have now, and an overflow ends the engine.

## Watch out
The C library's huge page heap on AArch64 (2.43 and later) is not in the CI container's version, so its setting can only be seen to work on the device's own library.
A stack let go may be handed to the next thread, so a new real-time thread must go through set_fifo, which locks it.
The page-fault test passes by skipping when its fixtures are not named; look for "skipped" in its output.

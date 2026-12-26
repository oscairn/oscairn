---
title: "A thread gives back its unused stack only when the end it measured lies in that stack, because AddressSanitizer keeps local variables elsewhere"
author: Jacob
date: 2026-12-26
branch: batch-1225b
cost: { minutes: 215, tokens: 234371 }
id: l-861e8b3b
scope: repo
status: active
src: agent
touches:
  - ui/src/tests/quick.rs
  - core/engine/rust/src/worker/sys.rs
  - core/control/CMakeLists.txt
  - core/control/rust/src/sys.rs
  - core/control/rust/src/session/performance/import.rs
  - core/control/rust/src/session.rs
  - ui/src/tests/settings_shell.rs
---

## Decided
A service thread finds how much of its stack is unused from the address of one of its own local variables. That address is now used only if it lies inside the thread's stack; otherwise nothing is given back.

In the code: `unlock_stack` in `core/engine/rust/src/worker/sys.rs` (#912).

## Tried and ruled out
Taking the CI failure for a flaky test. Several threads died at the same moment in ordinary safe code, with pointers and even the sanitizer allocator's own block headers read as zero: live memory had been wiped. AddressSanitizer keeps locals on a separate "fake stack", so the range given to madvise(MADV_DONTNEED) ran from the real stack up to it. The old code fails this way in a Linux arm64 container as well, the new code does not.

## Watch out
- Many "DEADLYSIGNAL" lines at once and null reads in safe code point to memory taken away by a system call (madvise, munmap), not to a bug where the crash is reported.
- The test programs then hang rather than end, so ctest reports a timeout after 40 minutes and hides the cause in another test's output.
- The memory lock test does not run under AddressSanitizer, so it cannot see this.

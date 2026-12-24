---
title: "The Rust tests have sanitizer builds of their own, with std rebuilt, and the C++ stays a normal build"
author: Jacob
date: 2026-12-24
branch: opus-23-sanitizers
cost: { minutes: 97, tokens: 73554 }
id: l-d2526d73
scope: repo
status: active
src: agent
touches:
  - core/CMakeLists.txt
---

## Decided
The Rust control layer and engine core run under ThreadSanitizer and AddressSanitizer in builds of their own (#23). Std is rebuilt too: without that its locks and atomics are invisible and correct code is reported. The plugin worker is instrumented as well, and any report fails the test, because the engine carries on when a worker dies.
In the code: OSCAIRN_RUST_SANITIZER in core/CMakeLists.txt; the reason for each hidden report is in core/tsan.supp and core/lsan.supp.

## Tried and ruled out
- Doc tests (no RUSTFLAGS) and panic=abort (core is built twice).
- The socket tests in one process with the rest: a child forked by another test, or by ThreadSanitizer itself to name a report's functions, holds a copy of a closed client's socket, and the next poll still sees the client. About 60 of 300 runs failed under load; alone, none did.

## Watch out
- Restoring a planted fault with an older file time leaves the planted binary in place: cargo sees nothing to rebuild. Touch the file or clean the build.
- A planted race nobody reads is optimized away, and a plant that does not compile looks like a caught fault. Read the log for the SUMMARY line.
- The bundled SQLite 3.51.1 has a real lock-order bug, fixed in 3.51.2: drop its line from core/tsan.supp with the update.

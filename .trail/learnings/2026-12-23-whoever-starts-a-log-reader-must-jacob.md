---
title: "Whoever starts a log reader must also hold and drain the pipe, or a dead reader takes the engine down"
author: Jacob
date: 2026-12-23
branch: opus-147-143-diagnostics
cost: { minutes: 99, tokens: 996248 }
id: l-90f52808
scope: repo
status: active
src: agent
touches:
  - docs/rfcs/0038-diagnostics-backup-and-reset.md
---

## Decided
The bounded logs' reader is a process of its own (so a crashed shell's last words are kept), and whoever starts it holds a read end of the same pipe and reads on after it dies. Missed blocks travel as log lines, at most two a minute per plugin, instead of a new request: the history then works when the engine has ended. The support file takes the open Performance from the library's saved document, since asking the engine for it marks it saved.

## Tried and ruled out
- Leaving the pipe to the reader alone: Rust's eprintln! panics on a closed stderr and blocks on a full pipe, so killing the reader ended or stalled the engine and the UI.
- Naming a worker's ring only by the ID asked for: it is often empty (the file's first plugin), so the ring is named again after the plugin is attached.
- Flushing the missed blocks on every tick of a minute's last two seconds: it wrote four lines or more a minute, not two.

## Watch out
- The real-time check (the instrument beside the noisy plugin misses nothing) fails on a loaded Mac with a quiet neighbor too: 11 of 40 quiet runs and 5 of 40 noisy ones, at a load of 20 to 39. Compare with a quiet run before blaming the logs.
- That check is skipped on CI, like the other exact timing tests.
- c_char is unsigned on ARM Linux, so an `as u8` cast fails clippy there and not on a Mac; run the UI's clippy in the Linux CI image.
- On a device the reader runs under the name oscairn-log, since scripts count and stop oscairn-ui by name.

In the code: core/log/rust, ui/src/logs.rs, ui/src/support.rs, core/engine/tests/worker_logs.cpp.

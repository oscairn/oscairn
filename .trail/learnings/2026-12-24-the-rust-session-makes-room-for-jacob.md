---
title: The Rust Session makes room for a Performance as the C++ does; the loading progress of the same branch stays as it was
author: Jacob
date: 2026-12-24
branch: batch-1222g
cost: { minutes: 1, tokens: 3334 }
id: l-ccf1b5fe
scope: repo
status: active
replaces: l-bcd1363a
src: agent
touches:
  - core/control/rust/tests/apps_kept.rs
  - core/control/rust/src/session/performance/load.rs
  - ui/src/shell/wait_glue.rs
---

## Decided
- Two branches made the Rust Session let go of silent plugins and apps for a switch. The one that gives a switch up in steps, as the C++ does (#819), was in main first and does more, so the other's code was dropped when the two met. Its test was kept, because it asks what the first did not: that silent plugins go before apps, and that a switch refused costs the player nothing. It passes against the code in main.
- Loading progress is still sent straight from the control thread while the load runs. Main now prepares siblings in two passes, so the count carries on across both and never goes back.

## Tried and ruled out
- Keeping both ways of making room: two rules for the same decision, and costs of ringing plugins would be counted twice.
- Reading progress from the status answer alone: it is refused as busy between two plugins, so a client polling it misses steps.

## Watch out
- The C++ Session sends no progress. The Rust one is what ships now, so the transcripts leave the field out of the comparison where only one side has it.
- A test Session refuses plugin builds it was never given and loads silent stand-ins, so a load test can pass for the wrong reason: check that nothing failed to load.
In the code: core/control/rust/tests/apps_kept.rs, load.rs, `# mask ?FIELD` in replay.py. (#360, #20)

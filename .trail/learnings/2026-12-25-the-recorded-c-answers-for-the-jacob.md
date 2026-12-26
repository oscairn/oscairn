---
title: "The recorded C++ answers for the engine core, worker, CLAP host and control layer are gone; the Rust tests are the reference now"
author: Jacob
date: 2026-12-25
branch: opus-913-remove-cpp-vectors
cost: { minutes: 18, tokens: 481708 }
id: l-5560573b
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/layout_check.rs
  - core/control/tests/layout_docs.py
  - core/test-support/recorded.rs
  - core/Cargo.toml
---

## Decided
The recorded vectors, transcripts, digests and their replay tests were removed once the C++ they were recorded from was deleted: they pinned old behavior, so each intended change meant editing recordings nobody could make again. A new behavior is checked by a Rust test in the crate it belongs to. Older learnings that say to run or re-record a transcript or vector no longer apply.

## Watch out
- Some control tests said in their header that the transcripts covered the rest. The hostile-file cases (over 2,000) and the control message fuzz have no full Rust replacement.
- The layout cases the JSON schema is held to were kept, with the check's exact messages. Those marked part10 need the PART page's parameters, the others the FM-like set.
- The records under tests/recorded (hosts, hardware, LV2) are still replayed; this did not cover them.
- On a Mac the core workspace's tests link lilv only when told where it is.

In the code: core/control/tests/fixtures/layout-cases.jsonl, core/control/rust/tests/layout_check.rs, core/control/tests/layout_docs.py, core/test-support/recorded.rs. Run on a Mac: OSCAIRN_LV2_LIBS='-L/opt/homebrew/lib|-llilv-0' cargo test --manifest-path core/Cargo.toml. Issue 913.

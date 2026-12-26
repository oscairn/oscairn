---
title: "A sandboxed worker ends its process group by number, and deleting replay tests must not take the only test of newer work"
author: Jacob
date: 2026-12-26
branch: batch-1225b
cost: { minutes: 66, tokens: 653097 }
id: l-33bc3786
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/versions.rs
  - core/hardware/rust/tests/capabilities.rs
  - core/package/rust/tests/extract.rs
  - ".github/workflows/ci.yml"
  - core/control/rust/tests/item_modes.rs
  - ".gitattributes"
  - README.md
  - core/CMakeLists.txt
  - core/README.md
  - core/clap-host/README.md
---

## Decided
A sandboxed plugin worker ends its own process group by its number, not by "my group" (0). The sandbox lets a worker signal itself and its own group, and refuses everything else, so a kill of group 0 was quietly refused and a worker's children outlived it.

When a branch that deletes tests is merged over newer work, each newer commit that touched the deleted files is checked for a test that lived only there. The mode rule of the item pickers had its only test in a deleted transcript, so it got a small Rust test of its own.

In the code: `core/engine/rust/src/worker/sys.rs` `end_group`, `core/clap-host/rust/src/sandbox.rs`, `core/control/rust/tests/item_modes.rs`.

## Tried and ruled out
Trusting the macOS runs: the sandbox is Linux only. Two tests failed there after a clean merge, one because its fixture counts a file down in a folder the sandbox closes, one because a changed device profile no longer matched the recorded answers.

Blaming the batch for the late block test in a Linux container on the Mac: main, built beside it and run in turn, failed the same check four times out of four.

## Watch out
A test that skips itself when a fixture's path is missing also passes when the code is broken. Look at the time it took: 0.00 s is a skip.

In the code: `OSCAIRN_PLUGIN_WRITES` for a fixture that writes, `OSCAIRN_TEST_MEMORY` as an absolute path, `worker_deadline.rs` `the_extra_block_absorbs_a_late_one`.

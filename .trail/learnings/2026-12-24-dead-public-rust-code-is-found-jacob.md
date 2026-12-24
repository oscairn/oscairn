---
title: Dead public Rust code is found by narrowing its visibility in a scratch copy; the compiler says nothing about it otherwise
author: Jacob
date: 2026-12-24
branch: opus-799-dead-code-sweep
cost: { minutes: 35, tokens: 484635 }
id: l-2486b38e
scope: repo
status: active
src: agent
touches:
  - core/Cargo.toml
  - core/clap-host/rust/src/bindings.rs
  - core/control/rust/src/session/packages_install.rs
  - core/control/rust/src/session/packages_read.rs
  - core/control/rust/src/session/packages_uninstall.rs
  - core/control/rust/tests/memory_lock.rs
  - core/engine/rust/src/bindings.rs
  - core/engine/rust/src/lib.rs
  - core/engine/rust/src/lv2.rs
  - core/engine/rust/src/recorder.rs
---

## Decided
The compiler never reports an unused public item, so a clean clippy run does not mean there is no dead code. The sweep made a scratch copy of the tree, narrowed every public name no other crate mentions to its own crate, and let the compiler list what was then dead. Each hit was checked by hand before it was removed.
Old C entry points that only the recorded-vector tests call are built for tests only, not deleted: the vectors still guard the engine.
Comments saying "ported from" a deleted C++ file stay, as history. Only text that names such a file as current was corrected.

In the code: `pub` to `pub(crate)`, then `cargo check`; `#[cfg(test)]` on the shims in core/engine/rust/src/lib.rs; the rule on history comments is in core/control/README.md.

## Tried and ruled out
- Running the scan over reused build output: restored sources looked fresh to cargo and the results were false. Touch the sources or clear the target folder first.
- Plain clippy over the whole core workspace: it fails in the vendored clap-sys on an untouched tree. Use CI's per-package command.

## Watch out
- Names reached through `pub use` or `mod` need handling, or the scan reports live code.
- Plain `cargo test` cannot link the LV2 host crate, because lilv comes from CMake; its tests run in ctest.
- On a branch stacked on unmerged work, `trail check` reports the lower commits' conflicts too. `trail check --base <parent commit>` shows only your own.

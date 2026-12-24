---
title: Cargo recompiled in every CI shard because the checkout is newer than the build it unpacks
author: Jacob
date: 2026-12-24
branch: opus-879-ci-speedup
cost: { minutes: 1, tokens: 12186 }
id: l-ff5220fd
scope: repo
status: active
src: agent
touches:
  - ".github/actions/tree-handoff/action.yml"
  - ".github/workflows/ci.yml"
  - core/control/CMakeLists.txt
  - ".github/actions/cache-cargo/action.yml"
---

## Decided
Files that cargo compares by date are dated back in CI. A test job unpacks a build made before its own checkout, so cargo took every source for changed and compiled the control layer again in each shard (222 s in a Linux container, 0 with the sources dated back). A restored sanitizer std is rebuilt for the same reason, since rustup dates rust-src at the install. The control layer's Rust tests are two CTest tests, because as one they take longer than a balanced shard, which no cost file can fix.

In the code: the unpack step of .github/actions/tree-handoff/action.yml, the rust-src step of rust-sanitizer in .github/workflows/ci.yml, control_rust_long in core/control/CMakeLists.txt.

## Tried and ruled out
Turning LTO off in more jobs: the workflow already did so for all of them. It was still on in one place, the root test, as sudo dropped the variables.

Cargo's --bins for the split's rest: it also builds the bench that Cargo.toml marks test = false, which the build has not compiled.

Caching the whole cargo folders: our own crates are most of the size and always compile again, so cargo clean --workspace takes them out first.

## Watch out
Never date back sources for a cache from another commit: cargo would then miss real changes. It is right only for a build of the same commit, and for rust-src, which the pinned release fixes. The caches and the new shard times had not run on GitHub when this was saved. The thread sanitizer's control-rust alone takes about 40 minutes there, which no cache shortens.

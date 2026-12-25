---
title: "Long paths on Windows: a manifest plus a shorter staging name, not the extended-length prefix"
author: Jacob
date: 2026-12-24
branch: opus-849-846-fixes
cost: { minutes: 54, tokens: 289600 }
id: l-825ba931
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/sys.rs
  - core/package/rust/Cargo.toml
  - core/package/rust/src/backup/tests.rs
  - core/package/rust/src/space.rs
  - core/package/rust/src/tests.rs
  - core/private-file/rust/Cargo.toml
  - core/private-file/rust/src/lib.rs
  - docs/rust-ui.md
  - ui/src/compositor.rs
  - ui/src/shell.rs
---

## Decided
A tool that installs packages through the C++ control layer on Windows gets both a manifest that allows long paths and a shorter staging folder name. The manifest works only where the system setting for long paths is on: GitHub's runners have it, a default Windows computer does not. The shorter name helps there but only by up to ten characters.
The engine's own installs are Rust, whose standard library reads long paths without either.

## Tried and ruled out
Giving the staging folder the extended-length prefix, so that no setting is needed: such a path takes no forward slashes, and the C++ installer joins part and build paths with them. Not built.

## Watch out
Not run on Windows when saved. The manifest was seen in a program linked by CMake with LLVM's MSVC-style linker on a Mac; the Windows CI job checks it in the real programs.
In the code: oscairn_long_paths in core/CMakeLists.txt, core/plugin-host/src/long_paths.manifest, stagingFolder in core/control/src/library.cpp. (#837)

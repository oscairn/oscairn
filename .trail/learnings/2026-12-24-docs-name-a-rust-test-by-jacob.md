---
title: "Docs name a Rust test by its file and the ctest entry that runs it; the old C++ test names are gone, and a path that exists is not proof it is the right one"
author: Jacob
date: 2026-12-24
branch: fable-full-docs-audit
cost: { minutes: 21, tokens: 330531 }
id: l-797d404c
scope: repo
status: active
src: agent
touches:
  - README.md
  - core/lv2-host/README.md
  - docs/README.md
  - docs/architecture.md
  - docs/control-protocol.md
  - docs/design-language.md
  - docs/developer-guide.md
  - docs/fantom-0.md
  - docs/getting-started.md
  - docs/layout-file.md
---

## Decided
After the C++ was deleted, a document names a control test as its Rust file with the ctest entry that runs it, for example `parts.rs` (`control-rust`), not by the C++ test's old ctest name. Where a document or RFC records what the C++ was, it says so and keeps the record; it is not rewritten to Rust names by guess.

## Tried and ruled out
Checking a docs sweep only by "every path and name in the new text exists". An earlier pass of this sweep had moved the interface icons' folder in the design language to another folder that also exists, and that check passed. What catches it: list the paths the change removed that still exist, and read each.

## Watch out
- `control-rust-socket` is a ctest entry only in sanitizer builds; in a normal build the socket tests run inside `control-rust`.
- Nothing reads OSCAIRN_REQUIRE_SOCKET_BIND any more, though CI sets it (#864).
- The job state "cancelled" is a wire value in the code, so the protocol document keeps that spelling until the code changes (#864).
- trail check against origin/main judges every commit under the branch; `trail check --base HEAD` judges the uncommitted change alone.

In the code: core/control/rust/tests/*.rs, core/control/CMakeLists.txt (control-rust, control-rust-socket), hosts/standalone/icons (the Lucide icons CREDITS.md records), ui/slint/icons (seven others).

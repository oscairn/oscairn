---
title: "Socket fixes can only be proven to fail on Linux, and restoring a file with mv can make cargo skip the rebuild"
author: Jacob
date: 2026-12-27
branch: opus-971b-ui-device-p2
cost: { minutes: 42, tokens: 327222 }
id: l-f1d7ea32
scope: repo
status: active
src: agent
touches:
  - docs/fantom-0.md
  - docs/rust-ui.md
  - devices/roland-fantom0/bundle/oscairn-fantom-start
  - devices/roland-fantom0/tests/fantom_start.sh
  - ui/compositor/src/server.rs
  - ui/compositor/src/tests.rs
  - ui/src/compositor.rs
  - plugins/basic-synth/rust/Cargo.lock
  - plugins/basic-synth/rust/Cargo.toml
  - plugins/basic-synth/rust/src/lib.rs
---

## Decided
The proof that a test fails without its fix ran in Docker (oscairn-ci-rust:24.04 plus the UI's apt packages from ci.yml) for the socket changes in #971, because on macOS the old code passes.

## Tried and ruled out
Proving them on the Mac. A Unix datagram send to a full queue returns an error at once on macOS instead of blocking, so a "never waits" test passes there with the blocking code. A control message's length field is 32 bits on macOS, so padding it to CMSG_SPACE changes nothing there and the padding test passes without the fix.

## Watch out
Restoring a source file with `mv file.bak file` keeps the backup's older modification time, and cargo then reuses the build of the broken version: the "with the fix" run silently tests the code without it. Restore with `cp` (new mtime) or `touch` the file afterward.

In the code: ui/src/compositor.rs `say` (MSG_DONTWAIT, since the reader thread's cloned socket shares the blocking flag), devices/roland-fantom0/rust/src/panel_reader.rs `control_space`.

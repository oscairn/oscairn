---
title: Aliasing and out-of-bounds bugs in the FFI glue are proven with Miri in Docker; plain tests pass on the broken code
author: Jacob
date: 2026-12-27
branch: opus-968-engine
cost: { minutes: 1, tokens: 1346 }
id: l-154b9861
scope: repo
status: active
src: agent
touches:
  - hosts/audio-device/src/core.rs
  - core/clap-host/rust/src/event.rs
  - core/lv2-host/rust/src/state_bridge.rs
  - core/clap-host/rust/src/discovery.rs
---

## Decided
- A regression test for an aliasing or out-of-bounds bug is proven to fail with Miri, because plain cargo test passes on the broken code too. This covers the duplex `Ring` in hosts/audio-device/src/core.rs, `valid` in core/clap-host/rust/src/event.rs, and `save`/`restore` in core/lv2-host/rust/src/state_bridge.rs. Miri runs in Docker (rustlang/rust:nightly-slim plus the miri component), not in a host toolchain.

## Tried and ruled out
- Running `cargo +nightly` on the Mac: rustup silently installs a nightly toolchain on the host, which goes against the Docker-first rule.

## Watch out
- The tests in core/lv2-host/rust don't link on a Mac without lilv, but Miri never links, so its unit tests do run there.
- Null-pointer callback tests (core/clap-host/rust/src/discovery.rs, more.rs) need no Miri: debug builds abort on the null dereference.

In the code: copy the crate (plus its path dependencies) into the container, add an empty `[workspace]` to its Cargo.toml, then run `cargo miri test --lib <name>`. To prove a test fails, run the same test against the file from `git show HEAD:<path>`.

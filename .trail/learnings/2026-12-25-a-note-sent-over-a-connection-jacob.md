---
title: "A note sent over a connection of its own ends with that connection, so a test must hold the connection as long as the note"
author: Jacob
date: 2026-12-25
branch: batch-1224a
cost: { minutes: 189, tokens: 371922 }
id: l-57d66207
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/local_stream.rs
  - core/control/CMakeLists.txt
  - ui/src/tests/setlist_edit.rs
  - core/Cargo.lock
  - core/Cargo.toml
  - ui/src/tests/home_apps.rs
  - os/buildroot/package/oscairn-ui-crates/crates.inc
  - os/buildroot/package/oscairn-ui-crates/oscairn-ui-crates.hash
  - ".github/workflows/ci.yml"
  - CMakeLists.txt
---

## Decided
- Since a control client that goes away lets go of the notes it holds (#328), a script that opens a connection for each request plays only an instant of a held note. Tests that need a note to sound keep one connection open for it and close it as the release.
- The two controller tests that expected a dead controller's note to play on were changed to the new rule, not the rule to the tests: the protocol document says it.
- After a batch is rebased, a CMake configure and the full ctest come before the push, and the Linux engine tests in a container. The cargo tests alone skip everything that needs a built plugin, and they do not read CMake at all.

## Tried and ruled out
- Trusting the cargo tests, clippy and the script tests after the rebase: all passed while no build could configure (two checks named a test plugin main had deleted), two control tests failed and the Linux window test failed.
- Building the device bundle in the shared build volume after X.org left the images: Buildroot leaves the files of a package that was switched off, so the image check rightly refuses the old X server still there. A fresh volume with the old one's downloads and compiler cache built it in 12 minutes.

## Watch out
- The two engine tests that also sent notes this way still passed: the attack was enough for their peak. They held almost no note.
- The crates of the UI are in two locks since the DAW plugin has its editor: a patched or raised crate must move in both.

In the code: play() in hosts/engine/tests/plugin_window.py, rust_session.py and rust_sounds.py; core/control/rust/tests/local_stream.rs; JsonRpc::release_notes in core/control/rust/src/rpc.rs; [patch.crates-io] in core/Cargo.toml and ui/Cargo.toml; OSCAIRN_OS_VOLUME for os/build.sh.

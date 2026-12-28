---
title: "Plugin UI elements: a module binds its own Slint globals through a macro, and the tests run Slint on one thread with an event loop of their own"
author: Jacob
date: 2026-12-28
branch: opus-395-elements
cost: { minutes: 28, tokens: 297115 }
id: l-166b89ac
scope: repo
status: active
src: agent
touches:
  - sdk/elements/slint/elements.slint
  - sdk/elements/src/tokens.rs
  - sdk/elements/src/link.rs
  - sdk/elements/src/lib.rs
  - sdk/elements/src/reference.rs
  - sdk/elements/tests/common/mod.rs
  - sdk/elements/tests/elements.rs
  - sdk/elements/tests/runner.rs
  - ui/CMakeLists.txt
  - docs/elements.md
---

## Decided
- The Slint elements live in sdk/elements as a workspace of their own. It is pinned to the shell's Slint 1.18.1 and patched from ui/vendor, and its Cargo.lock started as a copy of ui/Cargo.lock, so it names only crates the UI's lock has and OSCAIRN_UI_VENDOR serves it offline. ctest's sdk-elements-rust (ui/CMakeLists.txt) shares the UI's target folder.
- Slint generates a global (Tokens, Params) separately in every crate that compiles the .slint file, so the elements crate cannot set a module's globals itself. A module's root file does `export { Tokens, Params }`, and `oscairn_elements::bind!(MyUi)` implements the runner's `Ui` trait in the module's own crate. The Rust slot type is `ParamSlot` so that it does not clash with the generated `Slot`.
- The elements' source is MIT (RFC 0048: the Slint implementation adds no terms beyond Slint's own, so an author with a commercial Slint license can use it in a closed module).

## Tried and ruled out
- Running the element tests on cargo's parallel test threads: Slint refuses ("platform was initialized in another thread"). tests/common `on_ui` runs every test body on one thread.
- `mod(i + by + n, n)` in the Selector's wrap: Slint's `mod` already wraps below zero (the break test passed without it), so the plain form is used.

## Watch out
- The runner test needs a platform whose `run_event_loop` and `new_event_loop_proxy` really work (tests/common's Headless): MinimalSoftwareWindow alone has no event loop, so `invoke_from_event_loop` and `quit_event_loop` would do nothing. A watchdog quits the loop late, so a runner that ignores the engine closing fails the test instead of hanging it.
- The spec drift test only catches a token added to the Slint `Tokens` global that docs/elements.md does not name. Removing a row from the spec's table can still pass, because most token names appear elsewhere in the text too.

In the code: sdk/elements/src/lib.rs (bind!, run_with), sdk/elements/tests/common/mod.rs (Headless, on_ui), sdk/elements/src/tokens.rs (the_spec_names_every_token).

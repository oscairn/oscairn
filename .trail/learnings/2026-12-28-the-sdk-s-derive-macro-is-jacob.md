---
title: "The SDK's derive macro is a crate a plugin adds itself, not a dependency of oscairn-plugin, and parses proc_macro tokens without syn"
author: Jacob
date: 2026-12-28
branch: opus-403-derive-macro
cost: { minutes: 6, tokens: 115522 }
id: l-87ac4bc4
scope: repo
status: active
src: agent
touches:
  - sdk/rust/oscairn-plugin-derive/src/lib.rs
  - sdk/rust/oscairn-plugin/src/lib.rs
  - sdk/rust/oscairn-plugin/tests/derive.rs
---

## Decided
oscairn-plugin-derive is a separate crate a plugin lists beside oscairn-plugin; oscairn-plugin takes it only as a dev-dependency for its tests. Cargo writes even an optional, unenabled dependency into every downstream Cargo.lock, so making it a feature of oscairn-plugin would have changed the lockfile of every plugin workspace that uses the SDK by path (plugins/*, hosts/ios), and their --locked builds would fail until each was refreshed. A dev-dependency of a path dependency is not resolved downstream.
The macro parses proc_macro's own tokens: syn and quote are not vendored, and the SDK builds offline. Unknown keys are passed through as Param builder calls, so the compiler reports them at the key; the value checks live in a const fn (check_params) the derive calls in a `const _`, which a hand-written table can call too.

## Watch out
A separate "min above max" check in check_params can never be proven by a test: any default is then outside the range, and the default check fires first. It was dropped.
compile_fail doctests pass on any error; each case was checked to fail with its intended message, and the rustc ones carry their error code (E0080, E0599).

In the code: sdk/rust/oscairn-plugin-derive/src/lib.rs, check_params in sdk/rust/oscairn-plugin/src/lib.rs, sdk/rust/oscairn-plugin/tests/derive.rs.

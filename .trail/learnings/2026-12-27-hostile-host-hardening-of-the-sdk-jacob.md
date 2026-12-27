---
title: "Hostile-host hardening of the SDK and built-in plugins: param info skips the audio lock only by opt-out, and what a test can and cannot prove here"
author: Jacob
date: 2026-12-27
branch: opus-970-sdk-plugins
cost: { minutes: 1, tokens: 2756 }
id: l-abfaee23
scope: repo
status: active
src: agent
touches:
  - sdk/rust/oscairn-plugin/src/ffi.rs
  - sdk/rust/oscairn-plugin/src/lib.rs
  - plugins/splitters/rust/tests/splitters.rs
---

## Decided
- The SDK's `DYNAMIC_PARAM_INFO` defaults to true, so param info and hints still wait for a block in progress to ask `param_default`/`param_hidden`. Plugins in other repositories (the classical organ, Effects' rotary) override those, and a false default would silently drop their model defaults and hidden flags. A plugin overriding neither opts out with false.
- `whole<T>` in the SDK copies the event out with `read_unaligned` instead of handing back a reference; `Block::transport()` keeps its signature by returning a reference into the copy.
- The FANTOM boot script points `oscairn-current` with `mv -fT`, and where `mv` refuses `-T` (not POSIX; maybe BusyBox) removes the old link and moves the new one in: a short window without a link, only once `ln` has shown the folder is writable.

## Tried and ruled out
- A test that Basic Synth's cutoff clamp (20 Hz to 0.49 of the rate) changes the sound: the two-pole filter's coefficient already saturates near 1 past Nyquist, so f32 output is bit-identical with and without the clamp at 1 kHz and 100 Hz. The clamp is kept without a test that would pass either way.
- Proving the unaligned-read fix with `ptr::read(r)` or `.as_ref()` in the reverted code: debug builds check alignment only on a direct `&*ptr` deref, so those pass. Revert to `&*p` to watch the test fail.

## Watch out
- `catch_unwind` guards in the raw-FFI plugins cannot be tested from outside: nothing a host can send makes them panic. The null checks and unaligned events can.
- Modular (`plugins/modular`) is in no build since `oscairn_add_plugin` was deleted, so changes there are not compiled by any test.
- Splitters' subnormal flush shows only outside the host's flush-to-zero: the tail reaches exact zero at block 24 instead of 29 (256-frame blocks, 48 kHz, crossovers 150/4000/8000).

In the code: sdk/rust/oscairn-plugin/src/ffi.rs (whole, decode, read_all, MAX_STATE_BYTES, params_info, ui_param_hint), sdk/rust/oscairn-plugin/src/lib.rs (DYNAMIC_PARAM_INFO, accepts_rate), devices/roland-fantom0/bundle/oscairn-fantom-boot (relink), plugins/splitters/rust/tests/splitters.rs (a_decayed_tail_ends_in_zeros).

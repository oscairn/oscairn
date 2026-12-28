---
title: "SDK plugins through clap-wrapper: values must be rescanned after a state load, and Steinberg's validator activates past the SDK's rate limit"
author: Jacob
date: 2026-12-28
branch: opus-401-vst3-au-export
cost: { minutes: 49, tokens: 280397 }
id: l-3daad4ed
scope: repo
status: active
src: agent
touches:
  - sdk/cmake/daw-formats.cmake
  - sdk/cmake/daw-format-licenses.cmake
  - core/Cargo.lock
  - sdk/rust/oscairn-plugin/src/ffi.rs
  - sdk/rust/CMakeLists.txt
  - hosts/plugin-clap/tests/daw_formats.cpp
---

## Decided
- The SDK asks the host for a value rescan (CLAP_PARAM_RESCAN_VALUES) after every successful state or preset load. clap-wrapper's AU keeps its own copy of the parameter values and refreshes it only on params.rescan, so without this an AU showed, and would save into the next project, the values from before the load. Oscairn's own DAW shell already did this (clap-validator needed it); the SDK did not. Oscairn's CLAP host only sets a flag on rescan and rereads values on its service tick, so calling it inside state.load is safe there.
- The SDK's default accepts_rate (1 Hz to 768 kHz, from the hostile-host hardening of #970) stays. Steinberg's validator activates at 1,234,567.8 Hz and fails "Process Format" when refused, so the two examples widen accepts_rate to 2 MHz (they size nothing by the rate). A plugin that sizes buffers by the rate picks its own bound.
- The SDK examples reach VST3/AU by building the crate again as a static library (cargo rustc --crate-type staticlib, its own target dir) and linking that into a MODULE with -u clap_entry; the crates' Cargo.toml crate types are unchanged.

## Watch out
- enable_language(OBJCXX) is per folder: the shared sdk/cmake/daw-formats.cmake calls it before its include_guard, or the second folder that includes it fails to generate with "CMAKE_OBJCXX_COMPILE_OBJECT" missing.
- The formats' test host activated the event input bus unconditionally; an effect has none, so start() failed. It now activates it only when the plugin has one.
- Bumping a plugin's version needs every Cargo.lock that names it updated before a --locked build (core/Cargo.lock holds basic-synth and modular).

In the code: sdk/rust/oscairn-plugin/src/ffi.rs (replace), sdk/cmake/daw-formats.cmake, sdk/cmake/daw-format-licenses.cmake, sdk/rust/CMakeLists.txt, hosts/plugin-clap/tests/daw_formats.cpp (--plugin).

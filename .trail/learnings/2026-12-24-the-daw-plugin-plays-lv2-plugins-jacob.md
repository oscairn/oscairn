---
title: "The DAW plugin plays LV2 plugins when the build has LV2, linking the installed lilv; releases stay without it"
author: Jacob
date: 2026-12-24
branch: opus-23-daw-lv2
cost: { minutes: 8, tokens: 12801 }
id: l-0bf6fd82
scope: repo
status: active
src: agent
touches:
  - hosts/plugin-core/CMakeLists.txt
  - core/CMakeLists.txt
  - hosts/plugin-clap/rust/tests/clap_transport.rs
  - core/control/rust/src/session/performance/load.rs
---

## Decided
- The Rust DAW plugin takes LV2 from the same build option as the engine and links the lilv installed on the computer, as every other program here does. Nothing is copied into the plugin's bundle, because release builds leave LV2 off; a release with LV2 would have to ship lilv first, or the plugin would not load where lilv is missing.
- Its test reuses the transport test's host with other arguments, so it can be run on any built plugin, also one built without LV2: that run is the proof that it can fail.
## Tried and ruled out
- Linking lilv's CMake target as core defined it: an imported target is seen only below the folder that made it, so the DAW plugin's folder did not find it. It is global now.
- A test Performance made of LV2 plugins without LV2 state, with gains set before the save: it came back with the default gains. Such a plugin's saved values are those of its last rendered block, so a change still waiting for a block is not in the save, in the C++ host as in the Rust one. The test uses the fixture that has LV2 state.
## Watch out
- Two default gains of 0.5 multiply to the 0.25 the test had set, which looked like an effect that was skipped. Choose test values that the defaults cannot make.
- A test's plugin folder must not be inside its data folder: builds there are never loaded, only the store's. For CLAP the search of the bundled folder hides this mistake, for LV2 there is no such search.
In the code: hosts/plugin-core/CMakeLists.txt, pkg_check_modules(LILV ... GLOBAL) in core/CMakeLists.txt, fn lv2 in hosts/plugin-clap/rust/tests/clap_transport.rs, build_place in core/control/rust/src/session/performance/load.rs.

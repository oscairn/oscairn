---
title: "On iOS only downloaded plugin binaries are refused; binaries inside the app's bundle and linked-in engines load, and the AUv3 resolver lives in the control lay…"
author: Jacob
date: 2026-12-27
branch: opus-965-ios
cost: { minutes: 27, tokens: 290527 }
id: l-83a9c66b
scope: repo
status: active
src: agent
touches:
  - docs/README.md
  - docs/ios.md
  - docs/plugin-porting.md
  - hosts/ios/Sources/AUv3Host.swift
  - hosts/ios/Sources/AudioSession.swift
  - hosts/ios/Sources/MIDI.swift
  - hosts/ios/Sources/main.swift
  - hosts/ios/include/oscairn_ios.h
  - core/control/rust/src/auv3.rs
  - core/control/rust/src/lib.rs
---

## Decided
iOS refuses a plugin binary only when it lies outside the folder of the app's program (its signed bundle). Linked-in first-party engines are registered as static entries with a bundle folder that stands in for the binary, and go through the same scan, load, state and audio code. Binaries inside the bundle still load, because RFC 0040's developer builds sign plugins into the app's Frameworks folder; refusing every binary on iOS would have broken that design.

The CLAP-to-AUv3 resolver and its alias file reader sit in the control layer, not the CLAP host: the CLAP host must stay free of crates.io crates (tools/clap-host builds offline with none) and has no JSON reader, while the control layer already has the layout crate's strict, depth-limited one.

## Watch out
forbid_dynamic_loading is for the rest of the process, so a test of the iOS rule runs as one test in its own integration test file. The iOS profiles are not in the hardware crate's C++ records, so its shipped-profile test leaves them out by name.

In the code: core/clap-host/rust/src/library.rs (register_static_entry, binary_may_load), core/clap-host/rust/tests/static_entries.rs, core/control/rust/src/auv3.rs, docs/ios.md.

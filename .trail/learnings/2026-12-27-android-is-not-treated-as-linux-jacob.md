---
title: "Android is not treated as Linux in the engine core; cpal's AAudio low-latency mode waits on its realtime feature"
author: Jacob
date: 2026-12-27
branch: opus-964-android
cost: { minutes: 21, tokens: 162373 }
id: l-b85862ed
scope: repo
status: active
src: agent
touches:
  - core/clap-host/rust/src/discovery.rs
  - core/hardware/rust/tests/capabilities.rs
  - docs/devices/android.md
  - docs/supported-devices.md
  - hosts/README.md
  - hosts/android/.gitignore
  - hosts/android/app/build.gradle.kts
  - hosts/android/app/src/main/AndroidManifest.xml
  - hosts/android/app/src/main/java/org/oscairn/MainActivity.java
  - hosts/android/build.gradle.kts
---

## Decided
Android support starts at the crates that already build for it (audio-device on cpal's AAudio host, midir's Android MIDI backend, the CLAP host). The engine core and control layer stay unported until each Linux-only place has its own decision.
The CLAP scan on Android takes plugins packaged as lib<name>.clap.so, because Android installs only lib*.so native libraries; the rule applies on Android only.

## Tried and ruled out
Widening every `target_os = "linux"` to include Android: about 200 places (worker sandbox, real-time priority, sockets). It would compile, but Android apps run under their own seccomp filter and may not take real-time scheduling, so behavior would be wrong.
Turning on cpal's `realtime` feature for low-latency AAudio: it adds a crate to the lock that the device's offline vendored build may not carry.

## Watch out
cpal 0.18 asks AAudio for LowLatency only under `#[cfg(feature = "realtime")]`; without it AAudio opens in its default mode.
A new shipped profile has no recorded C++ answer, so the hardware capabilities differential must skip it by name.

In the code: core/clap-host/rust/src/discovery.rs (search_paths, is_binary, OSCAIRN_NATIVE_LIB_DIR), core/hardware/rust/tests/capabilities.rs (android.json skip), hosts/audio-device/src/host.rs (reports_xruns), docs/devices/android.md.

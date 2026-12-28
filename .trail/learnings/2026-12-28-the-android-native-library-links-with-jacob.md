---
title: "The Android native library links with the NDK's clang directly, and its lock is resolved for the pinned Rust"
author: Jacob
date: 2026-12-28
branch: opus-964-android-ndk
cost: { minutes: 10, tokens: 141288 }
id: l-f3e690e3
scope: repo
status: active
src: agent
touches:
  - hosts/android/build-android.sh
  - hosts/android/app/build.gradle.kts
---

## Decided
The Android app's native library is a crate of its own outside every workspace, with Slint, the audio device crate and the CLAP host as Android-only dependencies, so desktop, Windows and FANTOM builds never compile it and its host tests build only the pure lifecycle and profile code.
build-android.sh links with the NDK's own clang for API 29 instead of cargo-ndk: one tool fewer to install, same result.
The audio stream opens at the activity's Start and closes at Stop, not Pause: Pause comes with every loss of focus.

## Tried and ruled out
A plain `cargo generate-lockfile`: it picked parlance 0.1.2, which needs Rust 1.96 while the toolchain is pinned to 1.95. The lock is made with CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback and the crate declares rust-version.

## Watch out
Slint's Android backend compiles a Java helper in its build script, so the Rust build needs a JDK, not only the NDK. On a Mac /usr/bin/javac is a stub that exists but fails; the check runs `javac -version` rather than testing that it is executable.
The library needs no libc++_shared.so (Skia comes prebuilt and static); readelf shows only system libraries.

In the code: hosts/android/build-android.sh (--check), hosts/android/rust/Cargo.toml (rust-version), hosts/android/rust/src/lifecycle.rs, hosts/android/app/build.gradle.kts (buildRust before preBuild).

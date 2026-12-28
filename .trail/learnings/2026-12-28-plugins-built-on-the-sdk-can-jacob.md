---
title: "Plugins built on the SDK can be linked into one program only with its linked feature, or every entry binds to one plugin"
author: Jacob
date: 2026-12-28
branch: opus-965-ios-ffi
cost: { minutes: 21, tokens: 221562 }
id: l-7c0edac9
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/ios_packages.rs
  - sdk/rust/oscairn-plugin/src/lib.rs
  - core/package/rust/src/read.rs
  - core/control/rust/src/session/packages_install.rs
---

## Decided
The iOS app links Basic Synth and Modular into one program. The SDK's `entry!` exports each plugin's entry under the one unmangled name `clap_entry`; with two such crates linked together the macOS linker raised no error and bound both crates' `clap_entry` paths to the same (Modular's) entry, so both registered bundle folders scanned as Modular. The SDK now has a `linked` feature under which `entry!` does not export the symbol; the app's crate turns it on, and reaches each entry through its crate's path. Without the feature the expansion is unchanged, so the plugins' own binaries (and versions) do not change.

Build parts are skipped where no binary may load through the package reader's `Selection::no_builds` (not by adding SkipParts), so they are neither fetched nor read; the install's check that an absent build part is one held here is skipped there too, or the install is refused.

## Watch out
The SDK keeps the path given to `clap_entry.init` once per program (a OnceLock), so with several plugins linked in, `plugin_path()` is the first one's folder. Neither engine reads it yet.
`oscairn_package::rules::platform()` says `linux-arm64` on iOS.

In the code: sdk/rust/oscairn-plugin/src/lib.rs (`__exported!`), hosts/ios/rust (register_built_in_engines, tests/built_in_engines.rs), core/package/rust/src/read.rs (no_builds), core/control/rust/src/session/packages_install.rs, core/control/rust/tests/ios_packages.rs.

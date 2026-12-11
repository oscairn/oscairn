---
title: "Package format 4 in Rust: the reader beside the C++ one, its crates from the oscairn-ui-crates package"
author: Jacob
date: 2026-12-06
branch: package-v4-reader-2
cost: { minutes: 8876, tokens: 45741052 }
id: l-ddfcff45
scope: repo
status: active
src: agent
touches:
  - core/package/rust/src/listing.rs
  - core/CMakeLists.txt
  - os/scripts/ui-crates.py
  - os/buildroot/package/oscairn/oscairn.mk
  - core/Cargo.toml
---

Decided: package format 4 (RFC 0050) is read and written by a new Rust crate, core/package/rust (oscairn-package), a core workspace member. It replaces readPackage rather than porting it, and stands beside the C++ reader until the cutover (#541), so the C++ installer and its tests keep reading version 3.

Its crates.io crates are not committed. A first attempt vendored them in core/vendor (25 MB, about 1,700 files); the coordinator ruled that out. On a desktop and in CI they come from the registry. On a device they come from the oscairn-ui-crates package, now that os/scripts/ui-crates.py reads core/Cargo.lock too. Watch out: cargo resolves the whole workspace lock even to build only the engine core, so the engine core's `cargo build --offline` failed on a cold cache ("no matching package named miniz_oxide"). Now, in core/CMakeLists.txt, the engine core build and the package tests' build go online unless OSCAIRN_UI_VENDOR names the directory source; on a device they run offline from it. That is why oscairn.mk depends on oscairn-ui-crates and passes OSCAIRN_UI_VENDOR whatever the UI option. Tests stay `--offline` (CARGO_NET_OFFLINE is set for every test), using what the build fetched. In CI the build-and-test and thread-sanitizer shards unpack the build job's tree on a fresh runner, so they run `cargo fetch --locked` first: without the registry there, engine-core-bench failed offline on core/Cargo.lock.

The crate's tests are compiled in the build (oscairn_package_tests) and run as package-rust, and engine-core-cargo excludes the crate. Compiling the crates with LTO inside engine-core-cargo, at test time, ran beside the timing-sensitive worker tests and took 163 s on the Windows runner.

Every manifest and listing object refuses fields the format does not name. Packs are written stored, not deflated, so a listing's hash (the one-listing-per-(kind, ID, version) rule) never depends on a compressor's version.

Watch out: a build's bundleDigest is computed from the listing, and its files must be sorted component by component (`a/b` before `a-b`), as std::filesystem::path compares. A plain string sort differs, because '-' sorts below '/'.

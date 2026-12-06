---
title: "Package format 4 in Rust: the reader beside the C++ one, vendored crates, digest order"
author: Jacob
date: 2026-12-06
branch: package-v4-reader
cost: { minutes: 8578, tokens: 45445354 }
id: l-ddfcff45
scope: repo
status: active
src: agent
touches:
  - core/package/rust/src/listing.rs
  - core/package/rust/src/read.rs
  - core/package/rust/src/write.rs
  - core/.cargo/config.toml
  - core/Cargo.toml
---

Decided: package format 4 (RFC 0050) is read and written by a new Rust crate, core/package/rust (oscairn-package), a core workspace member. It replaces readPackage rather than porting it, and stands beside the C++ reader until the cutover (#541), so the C++ installer and its tests keep reading version 3. Its crates.io crates (ed25519-dalek, sha2, serde_json, miniz_oxide, 42 in all, about 25 MB) are vendored in core/vendor through core/.cargo/config.toml source replacement, so the core workspace still builds offline. engine-core-cargo runs `cargo test --workspace`, so the crate's tests run there with no CMake change.

Every manifest and listing object refuses fields the format does not name. Packs are written stored, not deflated: a listing's hash (the one-listing-per-(kind, ID, version) rule) then never depends on a compressor's version. The reader still takes deflated packs.

Watch out: a build's bundleDigest is computed from the listing, and its files must be sorted component by component (`a/b` before `a-b`), as std::filesystem::path compares. A plain string sort differs, because '-' sorts below '/'.

Tests change one field of a valid package and re-sign it, so that the rule under test refuses and not the signature. A cut-short container can still parse, because a stored pack inside it is itself a zip whose end record the reader may find.

Not yet: item types' own checks (item signatures over the content hash, setlists, declared Types/, the rule that a required library needs no optional item) wait for the item types' port.

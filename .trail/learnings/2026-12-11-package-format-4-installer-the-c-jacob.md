---
title: "Package format 4 installer: the C++ Session installs through the Rust reader"
author: Jacob
date: 2026-12-11
branch: package-v4-installer
cost: { minutes: 9384, tokens: 52411251 }
id: l-1c947a12
scope: repo
status: active
src: agent
touches:
  - "core/control/src/performance.cpp#Session::installParts"
  - "core/control/src/packages.cpp#restore4"
---

Decided: the C++ installer reads format 4 through one C call, rust_package_call (core/engine/rust/src/package.rs), JSON in and out, compiled into the engine core staticlib behind its `package` feature. CMake's engine core build always passes --features package; the engine's own cargo tests (engine-core-cargo, worker vectors) build without it, so they do not compile the package crate's crates.io dependencies at test time (the 163 s Windows problem of the reader's PR). The FFI is not in core/package/rust because that crate forbids unsafe, and a second Rust staticlib would duplicate std in one binary.

Each staged part becomes the version 3 Package the existing installUnpacked takes (stageParts in package4.cpp): build parts as one plugin package, each assets part as an asset package, each library part as a library package. Ruled out: writing a version 3 manifest for each part and running readPackage in place, which would reuse its item checks but hash every file again and keep version 3's 2 GiB per file and 8 GiB limits, too small for sample libraries. Instead libraryPart ports readPackage's item checks (types, handler folders, items in their folders, item signatures, setlists), which the Rust reader does not have yet.

Watch out: installUnpacked removes the folder it is given, on success and on failure, so each unit needs a folder of its own, never the reader's shared staging folder. A version 3 package folder opens as a Rust Container too (only the manifest decides), so the FFI says notContainer unless the manifest's format is oscairn.package. packages.installed emits parts only for kind package: control-repository compares whole records. The shared asset library's signer is AssetLibraries/<id>/.signer, not a third field in .terms, because libraryTerms reads the last field as the dependency flag.

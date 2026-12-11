---
title: "Package format 4 tooling: two oscairn-sign tools until the cutover, build-index per format"
author: Jacob
date: 2026-12-06
branch: package-v4-tooling-2
cost: { minutes: 8875, tokens: 45707709 }
id: l-e35a618b
scope: repo
status: active
src: agent
touches:
  - core/package/rust/src/bin/oscairn-sign.rs
  - tools/package-repository/template/scripts/build-index.py
  - core/control/CMakeLists.txt
---

Decided: until the cutover (#541) there are two oscairn-sign tools. The C++ one (CMake target oscairn-sign) keeps writing version 3, which the C++ installer and many tests depend on. The Rust one (core/package/rust/src/bin/oscairn-sign.rs, built by cargo into build/package-cargo by the oscairn_package_sign target) writes and verifies version 4 and has build, file and verify-file too, so build-index.py needs only it for a version 4 repository. `key` stays C++-only for now, to keep getrandom out of the dependencies; the test writes key files itself and reads the public key back through `file` and `verify-file`. At the cutover, CMake's target becomes the Rust binary, and `key` and `archive` are ported then.

build-index.py chooses its path per release from the manifest's format. A repository mixing versions 3 and 4 is refused, and the index is version 2 only for version 4. One file, not a copy, so the index chain, revocations and deltas stay shared; the version 3 functions are deleted at the cutover.

verify prints `part` and `absent-part` lines, and build-index requires exactly one per manifest part (#505's rule extended). A missing required part never shows as absent-part: the reader refuses the whole package, so the message is the reader's ("it does not have the assets part ..."). Submissions are verified with `--blobs <cache>`, so a content-only update can leave out the blobs of unchanged builds.

Watch out: Python's zipfile writes stored entries with no data descriptor only to a seekable file. build-index.py writes the index key with write_text, which is CRLF on Windows (#557), so the version 4 test writes it the same way. The Rust reader refuses data descriptors (flag bit 3), so ready-made archives must be written to a real file, never to a pipe. The libraries.rs port drops the C++'s allowance for sanitizer runtimes. A TSan-built fixture plugin would be refused by the Rust tool, so the version 4 tests use fake build files, not real plugins.

---
title: "Removing the C++ reader for format 3 packages waits for the owner's word on format 3"
author: Jacob
date: 2026-12-22
branch: opus-24-rust-package-reader
cost: { minutes: 1, tokens: 2328 }
id: l-5a2f1ba9
scope: repo
status: active
src: agent
touches:
  - core/control/src/package.cpp
---

## Decided
The Rust reader reads every format 4 package and all audio metadata. The C++ format 3 reader was left in place, because removing it decides a question put to the owner on #799, although RFC 0050 had already said format 3 stops installing.

In the code: `readPackage` and `unpackPiece` (core/control/src/package.cpp), called from `archiveContents`, `installArchive` and `packageJob`; `repository::pieces` exists in both languages.

## Tried and ruled out
Removing it together with the extractor: it touches the installer, the index, the recorded `pieces` vectors and most of tests/package.cpp, too much to ride along.

## Watch out
miniz wrote format 3 archives with data descriptors, so the strict Rust zip reader refuses them as an odd entry before it sees the manifest. The message "from an older Oscairn" needs a check ahead of the entry checks. `manifestJson`, `installUnpacked` and `packageView` look like format 3 code but format 4 uses them.

---
title: "Format 4 exports: carried parts as published, readPackage as a version 3 view"
author: Jacob
date: 2026-12-11
branch: package-v4-exports
cost: { minutes: 25, tokens: 24130 }
id: l-08f33ab6
scope: repo
status: active
src: agent
touches:
  - core/control/tests/package_parts.py
  - docs/releasing.md
  - tools/preinstall-fetch.py
  - core/control/CMakeLists.txt
  - core/control/include/oscairn/control.h
  - core/control/include/oscairn/session.h
  - core/control/src/packages.cpp
  - core/control/src/performance.cpp
  - docs/control-protocol.md
  - core/CMakeLists.txt
---

Decided: exports (Session::exportArchive) write format 4 through the Rust writer (rust_package_call op write). A carried init library goes only if every file its kept listing (Parts/<sha256>.json) names is found here by its hash: from Libraries/<id>/, the data folder (Types/), or the sample and waveform handlers. Then the writer makes the same listing, and a device that has the package leaves the part alone. Re-deriving it from Libraries/<id>/ instead gave another listing at the same ID and version, which the one-listing rule refuses on install. An installed export is no plugin's source package (packagesHolding skips records whose own library part has the package's ID), or a second export would carry the first one's items as an init library.

readPackage of a format 4 file returns a version 3 view (packageView in package4.cpp), staged even without into, so the item types' tests, plugin check and the C++ oscairn-sign keep reading exports. Format 4 is told apart by a blobs/ entry (openPackage4). The Rust error heuristic alone misread version 3 zips that miniz wrote with data descriptors, which the Rust zip reader refuses before naming the entries.

Watch out: miniz's mz_zip_writer_add_mem always sets the data-descriptor bit, so a test that rewrites library.json of a format 4 zip with miniz makes a file the reader refuses. Write a package folder instead, or copy the entry unchanged. Two platforms' builds identical file for file would share a listing, which the format forbids, so the export keeps one and says so. The fixture plugin reports version 1, so test packages must name it 1, not 1.0.0, for exports to find their source package. An export's builds need a license: the stored plugin.json license joined with AND (NOASSERTION when unknown), and the source comes from source.json, which installs now write beside the build.

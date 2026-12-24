---
title: "Package downloads: parallel fetches and reuse only in the Rust control layer; cancel, progress and cache clearing in both"
author: Jacob
date: 2026-12-22
branch: opus-541-format4-remainder
cost: { minutes: 1, tokens: 2454 }
id: l-a8718bc2
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/packages_fetch.rs
  - core/control/rust/src/session/packages_install.rs
  - core/control/src/packages.cpp
  - ui/src/library/catalog_flow.rs
---

## Decided
Fetching four blobs at once and reusing chunks and files the device already has were built only in the Rust control layer, because the C++ one is deleted at RFC 0049's step 4 and a parallel fetcher there would be thrown away. Cancel, byte progress and the cache's clearing rules are in both, because the app grants and the hello capabilities must be the same in both layers, and the interface shows them with whichever engine runs.

A canceled install clears the download cache; a session that ends (the same stop flag) keeps it, so the next start resumes. That is why the job has a "canceled" mark of its own beside the flag.

The cache is told to be another package's by a missing manifest folder for the release being installed, not by a record of its owner: an attempt that got far enough to leave blobs always left that folder.

On a Catalog page an optional part already installed is always removed at once after a question, never by unticking it for an update, so an update's checkboxes only ever add.

## Watch out
A damaged blob left in the cache refuses every later attempt, since whole blobs are not hashed again until the reader opens them. Whatever the reader refuses must clear the cache.

The repository index has no part names (RFC 0050), so a part not installed yet is labeled by what its ID adds to the package's.

A test that holds a web fetch halfway must set the hold under the same lock that counts the requests, or the next blob slips past.

In the code: PackageWorkShared::end_canceled, fetch_all, reuse; Session::PackageWork::endCanceled; Screen::part_press. The C++ web test needs OSCAIRN_ENGINE=ON: ctest -R control-repository-web.

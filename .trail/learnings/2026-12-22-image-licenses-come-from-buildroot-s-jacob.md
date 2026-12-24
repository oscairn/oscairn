---
title: "Image licenses come from Buildroot's legal-info, collected in an output folder apart from the image's build"
author: Jacob
date: 2026-12-22
branch: opus-117-os-licenses
cost: { minutes: 53, tokens: 361792 }
id: l-9ea12f2b
scope: repo
status: active
src: agent
touches:
  - os/scripts/container-build.sh
  - os/scripts/ui-crates.py
---

## Decided
The licenses a device shows are made from Buildroot's own legal-info, never from a hand-kept list, and it runs in a second output folder before the image is built. A prebuilt base has its package sources deleted, so running it in the image's folder would find no license files there. The build stops on a missing license, a warning nobody reviewed, or one of our own packages left out of the manifest.

## Tried and ruled out
- Trusting legal-info to complain: a package that declares no main source is skipped without any warning. All 605 Rust crates, notices and sources, were missing from an otherwise clean result.
- Letting Buildroot's vulnerability check fetch its own database: it clones the full history (past 3.7 GB and still going). A shallow clone made beforehand is 4.4 GB on disk and its later pulls work.

## Watch out
- An apostrophe in any package's license text ends the build with a shell syntax error, far from its cause, because the manifest is written through a single-quoted string.
- The vulnerability report does not see code vendored in our own repository, nor the crates.

In the code: os/scripts/container-build.sh (collect_legal, sources, cve), os/scripts/device-licenses.py, os/legal/, os/scripts/ui-crates.py (the first crate is the package's SOURCE), os/scripts/test_licenses.py.

---
title: An archive that needs missing packages installs as a job; its yes to unknown code never covers those packages
author: Jacob
date: 2026-12-25
branch: opus-892-auto-install-deps
cost: { minutes: 18, tokens: 364440 }
id: l-018ff766
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/packages_install.rs
  - ui/src/library/jobs.rs
  - core/control/tests/package_dependencies.py
  - core/control/rust/tests/packages_install.rs
  - core/control/rust/src/rpc/packages_install.rs
  - core/control/rust/src/session/packages_lookup.rs
  - core/control/rust/src/session/preinstall.rs
  - docs/control-protocol.md
---

## Decided
A repository install already found and fetched what a package needs, and still failed on a blank device: each package was checked against the item types installed so far, and the types its own needs declare are not installed yet at that point. Each one is now checked with the types declared by those before it.

A file's install answers a job, only when packages are missing and a repository is on, because the control thread must not wait for a download. The device's own repositories are the only ones asked: an archive can name one, but naming adds none.

A need that cannot be had never blocks the archive. It is left out and named with the reason, as an offline user must still be able to import their own work. The exception is an archive holding files of a type only the missing package declares.

The user's yes to code from an unknown source was given for the archive they were shown, so it does not reach the packages it brings.

In the code: core/control/rust/src/session/packages_install.rs `ResolveCtx::stage`, `fetch_needs`, `admit`, `install_archive_after`; ui/src/library/jobs.rs `Kind::InstallPoll`.

## Tried and ruled out
Fetching for a choice of some items too: the manifest names needs for the whole package, not per item, so one chosen Sound would bring every plugin the rest use, against the rule that a choice brings nothing only the others need (#55).

## Watch out
The older chain test through RPC passed all along, since its content package held a Sound and never a file of the type its dependency declares. A test of needs has to use what the need provides.
A client that sends a file install and does not look for a job in the answer takes it for finished.
In the code: core/control/tests/package_dependencies.py; core/control/rust/tests/packages_install.rs `fresh_unit`.

---
title: "A missing plugin version is played by the newest installed one of the same major version, claim or not, unless that release's own claim says otherwise"
author: Jacob
date: 2026-12-29
branch: opus-988-compat-plugin-ver
cost: { minutes: 17, tokens: 160911 }
id: l-3217f674
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/compat.rs
  - core/control/rust/tests/versions.rs
  - core/clap-host/tests/CMakeLists.txt
---

## Decided
Since #988 (owner's issue), a Performance or Sound whose plugin version is not installed plays at the newest installed version of the same major version that is not older, with no publisher claim needed (0.1.5 plays at 0.1.6 or 0.2.0, 1.0.0 at 1.2.0; never 2.0.0 or 0.1.4). This loosens the #893 rule that only a claimed same-sound version stands in. A release that declares `opensStateFrom` newer than the saved version, or names `soundChanges`, is still not put in on its own: the publisher's word wins over the version number. The claim path still covers moves across a major version.
It is one function both paths share (`newest_automatic`), so load, Sound load, import, audition's budget, `library.query`'s `missing` and the compatibility report all agree.

## Watch out
The kick fixtures' CLAP descriptors hardcode version "1" or "2", and the saved document takes the descriptor's version, so installing a fixture under another package version does not model 0.1.5 -> 0.1.6. Fixtures `kick-clap-fixture-at-<version>` exist for that.
Breaking "not older" in `in_line` is caught only by its unit test: the store listing already keeps strictly newer versions.

In the code: core/control/rust/src/session/compat.rs (`newest_automatic`, `same_line`, `in_line`), tests in core/control/rust/tests/versions.rs under "#988", fixtures in core/clap-host/tests/CMakeLists.txt.

---
title: "The nested JSON advisory did not reach our builds, and the crate check must run with pipefail"
author: Jacob
date: 2026-12-24
branch: opus-stage-powercut-rec
cost: { minutes: 17, tokens: 112580 }
id: l-879cc0b9
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/recording.rs
  - core/engine/rust/src/recorder.rs
  - core/package/rust/src/extract.rs
  - core/package/rust/tests/extract.rs
  - docs/rfcs/0020-recording.md
  - core/control/rust/src/files/library.rs
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/install_undo.rs
  - core/control/rust/src/session/packages_install.rs
  - core/control/rust/tests/packages_install.rs
---

## Decided
The JSON crate moves past its stack overflow advisory anyway: any crate that joins a build can turn on the feature that makes it reachable, and nothing would say so. One advisory is left out of the check, for code only a nightly compiler builds.

## Tried and ruled out
Tests that expected the old JSON crate to crash in our own builds: it does not, because no build of ours turns the feature on. The two tests only fail (stack overflow) on the old version with that feature switched on by hand, so they assert that the document is refused, nothing more.

## Watch out
A workflow step without an explicit bash shell has no pipefail on GitHub, so an audit piped into tee always passes. The first form of the new check had this fault, and a local run did not show it until it was run the way GitHub does.

In the code: RUSTSEC-2026-0650, serde_json 1.0.157, feature raw_value (cargo tree shows it off in core, hosts/audio/rust, ui, ui/compositor); RUSTSEC-2026-0620 in .cargo/audit.toml; the crates job in .github/workflows/cve.yml, `shell: bash`. Checked with the old ui/Cargo.lock: exit 0 under `bash -e`, exit 1 under `bash -eo pipefail`.

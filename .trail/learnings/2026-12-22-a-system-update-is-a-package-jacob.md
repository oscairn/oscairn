---
title: "A system update is a package's container with its own manifest and signature prefix, and update trust is given apart from package trust"
author: Jacob
date: 2026-12-22
branch: opus-264-update-format
cost: { minutes: 1, tokens: 5097 }
id: l-23573014
scope: repo
status: active
src: agent
touches:
  - core/package/rust/src/update.rs
  - core/package/rust/src/tests.rs
  - docs/rfcs/0028-system-image-updates-boot-and-power.md
---

## Decided
A system update reuses the package container and signing code rather than getting an archive format of its own, because the owner asked for the same scheme and the zip reader already checks hostile files. Its signature is over a prefix of its own, so a signature a key made over a package can never pass as one over an update. The signer is checked before the manifest is parsed: the JSON reader's duplicate-key check is quadratic, so a large hostile manifest should not reach it.

The reader takes the list of keys trusted for updates from its caller. The package trust store must not be passed in whole: trusting a plugin author would let them replace the system.

## Watch out
Flipping random bytes in the finished archive hardly tests the signature: the zip's CRC-32 refuses the change first, and the fuzz test stayed green with the signature check removed. A changed manifest has to be written into a new, sound zip under the original signature.

A file's hash is only known after its last byte, so an installer has already written it by then. It must not switch systems until every file has checked.

In the code: `core/package/rust/src/update.rs` (`Update::open`, `Update::read`), `update_message` in `signing.rs`, `forged` in `tests.rs`. Workspace-wide clippy with `-D warnings` fails in the vendored clap-sys; use the crate list in `ci.yml`.

---
title: "A newer plugin version stands in for a missing one by renaming it in the document as it is read, and only when the publisher says it sounds the same"
author: Jacob
date: 2026-12-25
branch: opus-893-plugin-compat-upgrades
cost: { minutes: 42, tokens: 673387 }
id: l-03b34330
scope: repo
status: active
src: agent
touches:
  - docs/rfcs/0043-moving-sounds-to-newer-plugin-versions.md
  - core/control/rust/src/session/versions.rs
  - core/control/rust/src/session/plugins.rs
---

## Decided
A sound whose plugin version is not installed is played by the newest installed version that claims to open its state with no sound changes. The swap is made on the parsed document before anything is loaded, because the version and path are part of a plugin's identity everywhere in the loader; swapping later would have touched every place that compares them. If the newer version does not open the state, the document is read again as written, so the player gets the same silent stand-in as before, still named by the version it was saved with.
A version that may sound different is never put in unasked. The player is asked, or chooses it per read-only library on this device.
The publisher's claim now counts without a build of the old version here. There is nothing to compare signers with, so a key trusted for plugins that signed the newer build is enough.

In the code: `Session::with_newer`, `claim_with` (its `absent` argument), the reader's own `pinned` member, `compatibility.json`.

## Tried and ruled out
Keeping the old rule that both builds must be here and share a signer: the feature is for exactly the case where the old build is gone. Checking the signer through a repository's index is still not built.

## Watch out
`pinned` belongs to the reader. A file that carries it is refused, and it must never be written.
A kept move does not stop the old version from being removed when the player asked for that with the upgrade; undoing the move then needs the version installed again.

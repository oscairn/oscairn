---
title: "A mirror is read as the whole repository, a revoked index key is remembered by the last list kept, and a revoked build's part is taken down whole"
author: Jacob
date: 2026-12-22
branch: opus-77-85-repo-policy
cost: { minutes: 70, tokens: 812160 }
id: l-659d332b
scope: repo
status: active
src: agent
touches:
  - core/control/src/packages.cpp
  - core/control/src/repository.cpp
  - tools/package-repository/template/scripts/build-index.py
  - core/control/src/preinstall.cpp
---

## Decided
When a known repository's address fails in any way (gone, server error, or answering with something else, as a lapsed domain does), a device reads root, revocation list and index from one mirror as if it were the repository. A root and its signature from two places may be of two publishes, so files are never mixed between places. It stays safe because the root key recorded for the address and the serials seen still apply.
A revoked index key is remembered through the revocation lists the device keeps already, not a new store. The price is a rule on the publisher's side: a list must go on naming an old index key for good, so the index builder refuses one that stops. A publisher's key may leave the list, for an appeal.
A takedown deletes files only from an explicit list the index builder writes, never "everything not listed", so a builder bug cannot empty the releases.

## Tried and ruled out
Deleting a revoked build's files but keeping its listing, so that a device could read it on the way to refusing the build: a repository in a folder (USB, a snapshot) is read whole, and a listing whose files are missing fails the install on every other platform. The part goes whole, and the device refuses on the manifest, before it reads any listing.
Making the test's official revocation list by signing: the official key is not ours to use in a test. Kept lists are not signature-checked, so the test puts one where the device keeps it.

## Watch out
Whoever steals an index key can publish a very high serial, or a list revoking the next index key, to devices that have not yet read the real revocation. The key document says what to do; against the largest serial there is only a new root key or clearing the device's kept serial.
The Rust session does not read the shipped snapshot, so a product built on it learns of withdrawals and mirrors from the network alone.

In the code: readRepository and restore4 in core/control/src/packages.cpp, repository::open and keptRevocations in core/control/src/repository.cpp, their Rust twins, unrevoked and removed.txt in tools/package-repository/template/scripts/build-index.py.

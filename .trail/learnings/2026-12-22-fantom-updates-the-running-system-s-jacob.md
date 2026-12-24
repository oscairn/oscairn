---
title: "FANTOM updates: the running system's boot script tries the new one, and an update is refused while the user's content is inside the system"
author: Jacob
date: 2026-12-22
branch: opus-218-updates
cost: { minutes: 29, tokens: 202016 }
id: l-186051f7
scope: repo
status: active
src: agent
touches:
  - core/package/rust/src/tests.rs
  - core/package/rust/src/bin/oscairn-sign.rs
  - core/package/rust/src/lib.rs
  - core/package/rust/src/manifest.rs
  - core/package/rust/src/signing.rs
  - core/package/rust/src/update.rs
  - core/package/rust/src/write.rs
  - core/package/rust/tests/sign_tool.rs
  - docs/developer-guide.md
  - docs/rfcs/0028-system-image-updates-boot-and-power.md
---

## Decided
The system that already runs starts the new one at power-on, watches it for a minute and only then moves the link. Nothing has to be undone after a power cut or a hang, because until the very end the link still names the old system. Letting the new system confirm itself was the other way round: a broken new boot script could then not go back.

Going back happens in the same boot as well as at the next power-on. A stop that keeps the panel holder, then another start, is what a swap by hand has always done on the unit.

An update is refused while the user's content is inside the system being replaced, instead of copying it over. A copy made at install time goes stale the moment something is saved, and a copy at power-on would hold the start up for gigabytes.

## Tried and ruled out
Considered, not built: a tar reader of our own. The archive is signed and its hash checked first, so the system's tar is enough. The unpacked size, for the free space check, is read from the end of the gzip file, which the signature covers.

## Watch out
A bind mount from the same file system has the same device number, so "do not cross file systems" does not protect the content when a system folder is deleted. Only the mount table tells; an unreadable one counts as a refusal.

The first refusal of an update carrying files in the content's place left its half-unpacked folder behind, since the delete guard saw content in it, and every later install would have failed. Our own work folder is cleared without that guard.

A shell test that waits for a line in a log file must empty the file before starting the next case in the background: it read the last case's line and failed 39 runs in 40 under load.

A file lock taken with flock can outlive its file while another thread's child is between fork and exec; it is unlocked by name.

In the code: core/package/rust/src/bundle.rs, devices/roland-fantom0/bundle/oscairn-fantom-boot (trial), os/buildroot/board/fantom-bundle/overlay/start-chroot.sh, devices/roland-fantom0/tests/fantom_update.sh.

---
title: "USB drives reach the FANTOM's chroot as a slave mount, without the internal partitions, and the chooser finds them in the mount table"
author: Jacob
date: 2026-12-23
branch: opus-usb-flash-picker
cost: { minutes: 26, tokens: 224811 }
id: l-5cf59df0
scope: repo
status: active
src: agent
touches:
  - os/buildroot/board/fantom-bundle/overlay/start-chroot.sh
  - devices/roland-fantom0/tests/fantom_chroot.sh
  - ui/src/library/files.rs
---

## Decided
The system's whole removable-media folder is mounted in the bundle recursively and made a slave, so later drives come and go by themselves. Everything there that is not a USB disk is then unmounted in the bundle: Roland's system keeps the internal boot partition in the same folder, and an export written there could stop the unit from starting.

The file chooser finds drives on Linux from the mount table, by disk name and mount folder, not by listing folders. That needs no nesting rules for desktops, never waits on a dead network mount, and leaves out folders whose drive is gone.

## Tried and ruled out
Considered, not built: a shared bind without the slave step. Unmounting a drive in the bundle would then unmount it in Roland's system too, so the stop script also refuses to unmount the drives when it cannot make the folder a slave.

## Watch out
A shell's echo may turn the \040 of a mount table line into a space. The test's stand-ins use printf; with echo the test of a drive name with a space passed even with the unescaping removed.

Not run on the unit: whether Roland's system mounts a drive while its application is stopped is unknown.

In the code: os/buildroot/board/fantom-bundle/overlay/start-chroot.sh, stop-chroot.sh, devices/roland-fantom0/tests/fantom_chroot.sh, ui/src/library/files.rs.

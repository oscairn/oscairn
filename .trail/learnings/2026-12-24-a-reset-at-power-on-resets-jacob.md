---
title: "A reset at power-on resets the settings only, and the discard comes after the request is gone"
author: Jacob
date: 2026-12-24
branch: opus-205-reset-remainder
cost: { minutes: 30, tokens: 22016 }
id: l-7a947925
scope: repo
status: active
src: agent
touches:
  - core/factory-reset/rust/src/lib.rs
  - os/buildroot/board/common/session/usr/libexec/oscairn-session
  - ui/src/notice.rs
---

## Decided
A key held at power-on asks only for a settings reset. There is no screen to ask on, so a key held by mistake must not be able to erase what the user made; everything is erased from Settings alone. An erase already asked for is left as it is, or the key would turn it into the smaller reset.

The partition's freed blocks are discarded after the request file is removed, not before. If the storage hung on it with the request still there, the instrument would hang at every start. What a power cut then costs is a discard not made, which was best effort anyway.

A hold is told from a press by a count of its own, `release` in `controllers.get`'s navigation, sent only for a control whose press confirmed. Press and release read together count as let go, so a slow reader never erases by mistake.

## Tried and ruled out
Removing the files alone on a partition of its own: on an ext4 image all 200 files' contents were still readable in the raw image. After `fstrim` none was.

## Watch out
Nothing in the test suite runs the discard on a real partition, as that needs root and a loop device: a privileged container with a loop-mounted ext4 file shows it. A folder counts as a partition only when it is the mount point itself, so a data partition mounted above the data folder (#203) would not be discarded.

A board's button on GPIO needs CONFIG_INPUT_KEYBOARD, which the common kernel fragment turns off.

In the code: `apply`, `own_partition` and `discard` in core/factory-reset/rust/src/lib.rs, `reset_if_held` in oscairn-session, `Notice::hold` in ui/src/notice.rs, `Totals::take_release` in ui/src/nav.rs.

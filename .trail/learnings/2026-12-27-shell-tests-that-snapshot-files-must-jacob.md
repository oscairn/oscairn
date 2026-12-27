---
title: "Shell tests that snapshot files must use a stat that works on macOS too, or their unchanged checks pass on nothing"
author: Jacob
date: 2026-12-27
branch: opus-847-fantom-usb-installer
cost: { minutes: 9, tokens: 31391 }
id: l-916139a4
scope: repo
status: active
src: agent
touches:
  - devices/roland-fantom0/tests/fantom_usb_install.sh
---

## Decided
The device shell tests run under ctest on macOS as well as Linux. A snapshot made with GNU `stat -c` gives empty output on macOS, so a check that compares two snapshots for "nothing changed" passed whatever the installer did. The USB installer test now picks `stat -c` or BSD `stat -f` once at the top.

## Tried and ruled out
Proving the snapshot can fail by having the installer `touch` a user file: the mtime is in seconds and the run finishes in the same second, so nothing showed. Append to the file instead; cksum catches it.

## Watch out
A check that compares two outputs of a failing command is true. Look at stderr for "illegal option" when a shell test runs on the Mac.

In the code: devices/roland-fantom0/tests/fantom_usb_install.sh (st/all/mode near the top, snap()); GNU '%n %i %Y %s %a' = BSD '%N %i %m %z %Lp'.

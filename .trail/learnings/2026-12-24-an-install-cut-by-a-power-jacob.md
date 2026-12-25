---
title: "An install cut by a power loss is always taken back, never finished, and a lock tells a dead install from a running one"
author: Jacob
date: 2026-12-24
branch: opus-stage-powercut-rec
cost: { minutes: 13, tokens: 358918 }
id: l-0f810a3d
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/install_undo.rs
  - core/control/rust/src/session/packages_install.rs
---

## Decided
An install writes down what it is about to replace or add before each change, with copies on the drive, and the removal of that list is the moment the install counts. A start that finds the list puts everything back as it was. The same list serves an install that merely fails, so there is one way back, not two.

Whether the install's process is gone is told by a file lock on the list, not by its process ID: after a power cut a small device often gives the same ID to another process, and the copies would then be kept forever and never used.

## Tried and ruled out
Finishing the install at the next start: the staged new files are moved into place as it goes, so what is left cannot rebuild it.

Moving the old copies back by a rename: when the start doing it was cut too, the next one found some copies gone and removed what had just been restored. The copies are copied back and deleted last.

Taking it back whenever the library opens: one caller opens it while it holds the lock on the record of installed packages, which the way back needs too. It runs when a session is made and before an install.

## Watch out
Everything an install changes must be on the list first; a new kind of change that is not listed stays half done after a cut. On Windows the copies are not flushed to the drive.

In the code: core/control/rust/src/session/install_undo.rs; OSCAIRN_INSTALL_FAULT="cut <point>" ends the process there.

---
title: "Version moves: flock across processes, journal before copies, settles remove only what a move made"
author: Jacob
date: 2026-11-28
branch: moves-179
cost: { minutes: 230, tokens: 576870 }
id: l-1d4a2cf9
scope: repo
status: active
replaces: l-eb39cfee
src: agent
touches:
  - "core/control/src/versions.cpp#Session::versionJob"
  - "core/control/src/versions.cpp#Session::recoverVersionMoves"
---

Decided: every move, undo, forget and settle holds an exclusive flock on the data folder's .moves.lock (plus the in-process mutex), because every Session constructor settles kept moves and a second process (a CLI, the check tool) otherwise settled a live move: it read an item as not started, removed its copy, and remove_all'd the move folder holding the user's only copy. A start that cannot get the lock skips settling and logs it; a move or undo that cannot get it is refused. The journal is written in state preparing before the copies are renamed beside it, because a crash between the copies and the journal left a folder nothing could forget, which #361 then counted as an unreadable kept move forever. settleSwap/settleUndo end with removeMoveDir, which removes only move.json, its temp and *.new copies and then rmdir, so a folder still holding an item folder is never deleted. Journal paths are relative to the data folder because the crash test copies data folders. Watch out: OSCAIRN_MOVE_CRASH_AT=N exits and OSCAIRN_MOVE_PAUSE_AT=N waits 4 s at the Nth journal step (9 steps for a two-item move: preparing, two copies, swapping, four renames, done).

---
title: "Comparing versions is an audition: side a the set-aside chain, side b moved by useVersion, steps folded"
author: Jacob
date: 2026-12-04
branch: worktree-agent-aa3f61ece3dab2d1d
cost: { minutes: 2188, tokens: 21101390 }
id: l-934497ee
scope: repo
status: active
src: agent
touches:
  - "core/control/src/audition.cpp#Session::auditionStart"
  - "core/control/src/audition.cpp#Session::auditionSwitch"
  - core/control/tests/version_moves.cpp
---

Decided: audition.start's versions (RFC 0043 step 4) runs the ordinary audition, then Session::useVersion on the tried nodes only, so side b gets the same state, port and claim checks as parts.useVersion; side a is audition_->before (what was set aside), so 'Keep A stops' is literal and auditionStop(keep) on side a is a stop. The useVersion step is folded into the audition's own load step (Sound) or dropped with floor_ set to its serial (Performance, whose history loadPerformance cleared, so a kept compare reads unsaved): otherwise the undo history held the tried item at the old version too, three copies loaded instead of two. Switching swaps Auditioning::other with the model through Session::soundInstead, the ring-out-and-apply that auditionStop already did, so no instance is loaded again. Why not rewrite the document to the new version before loading: versions.move does that as a journaled job for library files; for a compare the in-memory move was the existing, checked path. Watch out: the budget check counts the tried item at its saved versions (the newer build borrows the older's figures until measured), and only the Model swaps on a switch, not a Performance's info, tempo or scene.

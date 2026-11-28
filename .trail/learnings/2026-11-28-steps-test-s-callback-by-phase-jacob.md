---
title: "Steps test's callback-by-phase read nothing when the read phase was shorter than a paced block (issue 350)"
author: Jacob
date: 2026-11-28
branch: flaky-350
cost: { minutes: 90, tokens: 27156265 }
id: l-6ff83e68
scope: repo
status: active
src: agent
touches:
  - core/control/tests/performance_switch.cpp
---

Cause: the callback-by-phase case (engine.timing open.callbackMax, issue 340) feeds a block time per block of a Live audio thread that ticks every 1 ms, and loaded eight instruments for the read phase. On a macOS runner the read took under a block, so no block was recorded in it: 'read 0.000000, after 900.000000' and 'after ends with its 512 blocks' (main red, run 46161208505, shard 3, twice). Decided: the read now loads 32 instruments, many blocks long on any runner, the feeder and the claims unchanged; 210 of 210 passes each for steps and steps-hosts under 72 busy loops. Also changed here: Audio::run counts a false render as the machine's only when the session's deadlineMisses rose in that block or the next (a miss is counted as the answer is collected in the next: one false render of 70 had no rise yet). Not fixed: 'steps, silent ones: the held note rings on through the change' failed once in 240 runs of the engine variant under heavy load (no workers, so no lost block); its cause is not known.

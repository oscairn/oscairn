---
title: "voice-importance-scenario under heavy load: failures seen, cause not found (issue 350)"
author: Jacob
date: 2026-11-28
branch: flaky-350
cost: { minutes: 240, tokens: 118198 }
id: l-93b2aac3
scope: repo
status: active
src: agent
touches:
  - core/engine/tests/voice_scenario.cpp
---

Not fixed. The reported 'the lead keeps its held keys' (chain, plugin) did not reproduce. Under 36 to 108 busy loops (load average 40 to 100) about 600 runs gave five failures in two shapes: chain, 'lead's own lane over', the piano at 1 voice at block 99 and at the end ('1>1', 3 times: 'the piano, on another lane, loses nothing for the lead's' fails on its 1 voice given up across lanes), and 'plugin, the unit's take: no part silent' or '...overload: no part silent' (voices 0 at some block from 30, 2 times). In those runs both hosts' statistics()' deadlineMisses, lateBlocks, silentBlocks, busyBlocks, missPanics, restarts and involuntarySwitches were 0, blocks 400 of 400 on both, the guard's lostBlocks 0: nothing the developer guide's premises (lost blocks, held off a core, deadline steals) can see, so no premise was added and no bound changed. Ruled out as the cause of the chain 1>1: a worker restart, a missed block. Not tried: whether the pedal at block 10 or the first notes reach the piano's worker before it is processing (the piano has one voice if the pedal is lost: the note offs end the others), which would fit both shapes; whether the fixture's report is read before its first block.

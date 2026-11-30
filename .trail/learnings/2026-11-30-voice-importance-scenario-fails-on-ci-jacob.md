---
title: "voice-importance-scenario fails on CI: the lead's held keys"
author: Jacob
date: 2026-11-30
branch: voice-importance-fix
cost: { minutes: 3561, tokens: 25891588 }
id: l-05ca0490
scope: repo
status: active
src: agent
touches:
  - core/engine/tests/voice_scenario.cpp
---

decided: the failure (CI macOS-15, 3 cores, #350) is the test's premise, not the engine. In every failing run read from CI (46465146419 pool two processes: piano lost 4 blocks, heldOff 1; 46401356450 plugin: piano lost 8, heldOff 1) the LEAD's own counters were clean (lost 0) while the PIANO's worker was starved. The OwnLane case puts the lead's lane over its time on purpose, so its voices go by its measured wall time; a starved machine inflates that for the lead too, and the lead sheds a held key (lead left 1) with no counter of its own showing it. The check's premise looked only at leadLost. Fix: premise is calm() (both parts) and heldOff==0, and the case is measured again up to twice until it holds. ruled out: a race in WorkerHost's carry of the pedal or first notes (no run showed an event lost; the failing row is at block 100+ long after workers run). watch out: run it locally under a busy loop per core and it passed 128 of 128, so only the 3-core runner shows it; read the whole table in the CI log (piano lost, heldOff columns) before blaming the lead.

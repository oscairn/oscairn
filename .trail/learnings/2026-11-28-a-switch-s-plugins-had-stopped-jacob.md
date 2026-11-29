---
title: "A switch's 'plugins had stopped' notice was lost when stopped workers failed and were restarted inside the open (issue 350)"
author: Jacob
date: 2026-11-28
branch: flaky-350
cost: { minutes: 300, tokens: 26220963 }
id: l-de43a68e
scope: repo
status: active
src: agent
touches:
  - "core/control/src/performance.cpp#Session::readTaking"
  - core/control/tests/performance_switch_stress.cpp
---

Cause: readTaking named the nodes whose worker had stopped only from failure(), looked at before the read and after a pass that threw. In the stopped-workers round of control-performance-switch-stress-workers (SIGSTOP on all 8 workers, each failed after the 500 ms ReplyBound, the open took 3.4 s) the supervisors restart a failed worker, which clears its failure text, so the nodes read as healthy by the time they were looked at and the open finished without 'Plugins ... whose worker had stopped' (check 'a notice says the plugins had stopped'). Debug output of the failing runs: readTaking saw stopped=0 at its start and the restarted pids (restarted=1) in later checks. Failed 74 of 104 runs under thread-sanitizer (8 at once beside 36 busy loops) and 2 of 40 native with the same busy loops. Not the cause, though first guessed: the supervisor mid-tick when exitedNow try_locks, or reaping before fail() records it (every exitedNow in the failing runs had the lock; a polling lock was tried and reverted). Decided: readTaking records each node's worker restarts (statistics().restarts) when it starts, counts a node as stopped when its failure is set or its restart count rose, and looks once more after the read; the tests are unchanged. After: 100 of 100 native under load, 104 of 104 under TSAN. Watch out: a worker stopped and already restarted before the switch began (a supervisor quicker than loadPerformance's prelude) still gives no notice; the kill rounds assume the switch comes within the supervisor's 10 ms tick (developer guide, Timing tests), and that one did not fail in these runs.

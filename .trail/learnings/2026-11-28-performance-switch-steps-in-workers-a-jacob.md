---
title: "Performance-switch steps in workers: a block the machine lost is a hole in the samples and a false 'render' (issue 350)"
author: Jacob
date: 2026-11-28
branch: flaky-350
cost: { minutes: 200, tokens: 118198 }
id: l-94dc2e85
scope: repo
status: active
src: agent
touches:
  - "core/control/tests/performance_switch.cpp#Live"
  - "core/control/tests/performance_switch.cpp#Audio"
  - docs/developer-guide.md
---

Cause: under heavy load (36 to 108 busy loops, load average 40 to 100) a worker kept past its 50 ms allowance loses a block: Session::process returns false. control-performance-switch-steps-workers then failed in two ways that the code under test did not cause: 'render' (Audio::run checks every block of the quiet()/blocks() runs; 3 of 360 runs, nothing in sessionStatus().failures) and checks on the samples of the Live thread's output (every sample at its level, the first still ringing, 'faded out, not cut: a step of 0.2'): debug output showed the 0.2 step at sample 112 of a block process() had called lost. Decided: Live records each block's process() result and its sample claims (a held note's level, the same-Performance and silent-ones runs, the partly and cut fades, the rings-on reads) are checked only when no block in the stretch they read was lost, saying so otherwise; Audio::run excuses a false render only when the session's deadlineMisses rose. In the engine variant (no workers) process() is never false, so nothing is excused there. A cut the engine makes does not set lost, so it is still caught. Before: steps-workers 59 of 60 under load (render) and 1 to 2 of 100 on the sample claims with heavy load; after: 0 of 200 under load. Not covered: control-performance-switch-steps once failed 'CPU alone: the held note rings on, not faded' (1 of about 1,400 runs under load, engine variant, no fade notice); eight loops of 100 with output of the figures did not show it again, so its cause is not known.

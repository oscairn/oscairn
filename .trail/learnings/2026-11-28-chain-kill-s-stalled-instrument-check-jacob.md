---
title: "Chain kill's stalled-instrument check needed the stall to meet a block, not 6 ms of wall time (issue 350)"
author: Jacob
date: 2026-11-28
branch: flaky-350
cost: { minutes: 90, tokens: 15217383 }
id: l-337b9c54
scope: repo
status: active
src: agent
touches:
  - "core/engine/tests/plugin_groups.cpp#killOneChain"
---

Cause: the second chain-kill run SIGSTOPs the instrument's worker for a fixed 6 ms as part 3 comes back and checks that its missed blocks were seen ('the instrument stalled as part 3 came back'). The paced block loop and the stall thread run on a shared machine; if the loop is held off as long as the worker is, no block is asked of the stopped worker and nothing is missed. Seen once on CI; not reproduced in 160 runs with CI set under 108 busy loops. Reproduced by pausing the paced loop 8 ms right after the stall started: the CI message, 6 of 6 runs; with the change below 6 of 6 pass. Decided (test problem, not a defect): the stall thread holds the worker stopped until the instrument's deadline misses rise (at most 1 s), then continues it, and is joined before the checks; what the test claims is unchanged. Watch out: the stall now lasts as long as the loop takes to meet it, so a machine that holds the loop up for long stalls the instrument for long; the chain-kill checks still excuse another part's silence only where a plugin on its path missed a deadline.

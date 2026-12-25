---
title: "Four CI failures were tests that a busy machine breaks: a stall is no sample, a stop comes from the test's own thread, and a slow test plugin sleeps"
author: Jacob
date: 2026-12-25
branch: batch-1223b
cost: { minutes: 96, tokens: 309220 }
id: l-0c0ff9d5
scope: repo
status: active
src: agent
touches:
  - core/engine/tests/voice_fixture.cpp
---

## Decided
- The CPU estimate's test holds that one stalled block does not move the cost at rest, asleep or computing. It used to demand that a computing stall move it a little, which has been false since a tick averaging more than the block period stopped being a sample (2026-11-16, RFC 0025): what the test then measured was the figure's own wandering, and it passed or failed by the machine's noise.
- The test that stops the shared instrument's worker as a killed chain comes back stops it from its own loop for one block, and wakes it before the graph's service. A thread that did it could run too late on a busy machine, and no missed block was seen.
- The three slow plugins that share a host sleep through their 110 ms. macOS holds back a real-time thread that computes that long when the machine is busy, past the 250 ms hang limit in one block, which is a hang by the rule.

In the code: core/control/rust/tests estimates.rs, plugin_groups_graph.rs (Wide::stopped), plugin_hosts.rs (crawling); OSCAIRN_FIXTURE_ASLEEP in core/engine/tests/voice_fixture.cpp.

## Tried and ruled out
- Ten plugins of 30 ms in place of three of 110 ms, for more room before the limit: 9 of 16 runs failed under load, as many as before.
- Waking the stopped worker from the test's loop after the block: the graph's service in that same call asks the stopped worker and waits the whole 250 ms, so the worker counts as hung.

## Watch out
- The slow host's failure is reproduced on a Mac with about six busy processes a core: 17 of 34 runs with computing plugins, none of 84 with sleeping ones.
- The UI client's test of a reply cut short fails now and then on Windows runners only: the closed connection is not heard within 20 s. Cause not known. It now says whether the client saw the close.

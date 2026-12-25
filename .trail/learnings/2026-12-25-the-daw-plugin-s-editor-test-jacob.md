---
title: "The DAW plugin's editor test lost blocks because an earlier test left the workers a short allowance, and because saving a plugin's state costs a block"
author: Jacob
date: 2026-12-25
branch: opus-885-887-899-903-polish
cost: { minutes: 58, tokens: 394538 }
id: l-55cbb369
scope: repo
status: active
src: agent
touches:
  - ".github/workflows/ci.yml"
  - docs/releasing.md
  - hosts/standalone/CMakeLists.txt
  - os/scripts/crate-licenses.py
  - os/scripts/test_licenses.py
  - tools/crate-licenses/README.md
  - tools/crate-licenses/clipboard-win.txt
  - tools/crate-licenses/dasp.txt
  - tools/crate-licenses/dispatch.txt
  - tools/crate-licenses/lyon.txt
---

## Decided
The test of a bounce takes the long worker allowance away to see voices shed, and never gave it back. Every worker made after it had half a block's time (1.3 ms at 128 frames), so on a busy machine blocks were missed while the editor's requests ran. It gives it back now.

The other cause is meant to be so: while a plugin's whole state is saved, its worker does not render, and one block is missed. The editor's check therefore allows fewer than ten missed blocks per request, and wants a block that plays after the answer, so it still fails when audio stops.

In the code: `offline` and `editor` in hosts/plugin-core/rust/tests/plugin_core.rs, OSCAIRN_WORKER_BUDGET_US, `controlSilences`.

## Tried and ruled out
Allowing missed blocks alone: with the short allowance a Performance loading missed ten and more on a busy Mac, 5 of 96 runs, which that allowance does not cover.

## Watch out
Not seen on CI itself: which of the two hit audition.start and audition.stop there is not known. On a saturated Mac audition.stop missed blocks by the short allowance, never by a state save.

An environment variable a test changes stays changed for every test after it in the same program.

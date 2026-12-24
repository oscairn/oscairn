---
title: The plugin group tests lost a sound on slow runners because the pool kept a host made with the short default allowance
author: Jacob
date: 2026-12-24
branch: opus-23-step5-delete-cpp
cost: { minutes: 28, tokens: 166070 }
id: l-3384ccb1
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/plugin_groups_graph.rs
  - core/engine/rust/src/worker_host/mod.rs
---

## Decided
The test that kills a shared plugin host sets the long block allowance before it makes the host, as the tests that compare samples do. The pool keeps a host after its plugins are gone, and a host reads its allowance only when it is made. The kill test runs first and had none set, so the later tests played on a host with the default 1.3 ms, whatever they set themselves. On a busy runner a block took longer and was silenced, which looked like an engine fault. This is the lost sound an earlier learning gives as cause not known.

In the code: fixture_env OSCAIRN_WORKER_BUDGET_US in a_killed_host_brings_its_group_back_grouped. To see it fail for certain, start the test program with OSCAIRN_WORKER_BUDGET_US=1: without the line the sample comparison fails after the kill test and passes alone.

## Tried and ruled out
The worker rendering an effect before its source, a wait that ends early, the control gate held during a block, and the load guard: each was read and cannot happen in this test.

A host apart by its memory limit, as the plugin host tests do: the recorded worker transcripts hold which plugins share a process, so they would differ.

## Watch out
Setting the allowance in a test does nothing for a pooled host that is already there.

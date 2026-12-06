---
title: "Graph planning moves to Rust: the compile as a function of plain data (RFC 0049 step 1, first PR)"
author: Jacob
date: 2026-12-06
branch: worktree-agent-a6ebfac935636b023
cost: { minutes: 8663, tokens: 45541506 }
id: l-784319e2
scope: repo
status: active
src: agent
touches:
  - core/engine/src/graph.cpp
---

## Decided
- Graph::compile's planning is a pure function over plain data: the graph gathers an Input (staged topology plus what each host says: ports, ringsOut, lane, groupable, oneBlockLate, a SoundContext's engine, bus and channel, the targeted parameters) into graph_plan.h's bytes, a planner returns an Output (steps, waves, groups, routes, lanes...), and the face builds the Plan and the core objects from it. The C++ planner (graph_cpp.cpp) is the old compile moved; the Rust (core/engine/rust/src/plan.rs) is proven equal byte for byte. OSCAIRN_GRAPH_PLAN=cpp|rust|both picks it at run time (both aborts at the first difference); cpp stays the default until the switch-over PR.
- OSCAIRN_ENGINE_CORE, which the RFC names for the switch, was deleted with the engine core's twin (Nov 17); a run-time env switch replaced it, so the whole suite runs under both planners without a second build.
- Hosts, effect groups, lanes and note ledgers are numbered by first appearance as the graph gathers, so the bytes are the same every run and recorded plans replay anywhere; lane 0 is in-process.
- The suite's plans are kept as core/engine/tests/graph-vectors/suite.plans.tar.xz (3,444 distinct inputs, each output as a 64-bit FNV-1a digest), unpacked by CMake's file(ARCHIVE_EXTRACT) at configure: 7.3 MB raw, 113 KB as xz.

## Tried and ruled out
- Committing the recorded plans raw (11.5 MB with full outputs, 7.3 MB with digests), or delta-encoding consecutive inputs (only 40% smaller). Sending only the targeted parameters is kept but barely shrank them: routes and nodes of the big Performance tests are the bulk.

## Watch out
- Proving the restructured C++ equal to the old compile was done once, not kept: the old compile was pasted back as compileOld and every compile's core-construction inputs (steps, contexts, note sources and peers, lane routes, fused routes, audio routes, links, late, may_rest, lanes, taps, harmonies, controls, errors) were compared as text across the full suite (7,966 plans, 325 tests, with OSCAIRN_GRAPH_PLAN=both at once). Rerun it that way if graph_cpp.cpp is suspected.
- The random graphs reach a group's 64-channel route limit and a ledger shared between two connections into one target too seldom for mutations there to be caught; engine-graph-diff builds one graph by hand for each.
- What compile throws must keep its type: a cycle is runtime_error (and leaves the engine costs untouched), a bad route invalid_argument; out_of_range only for states the graph never stages, with the planners' own message.

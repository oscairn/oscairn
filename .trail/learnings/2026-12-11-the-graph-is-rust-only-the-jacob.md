---
title: "The graph is Rust only: the C++ planner, edits, note side and node table deleted, kept as recorded digests (RFC 0049 step 1, the flip)"
author: Jacob
date: 2026-12-11
branch: graph-flip
cost: { minutes: 9811, tokens: 55852168 }
id: l-fa766ebd
scope: repo
status: active
src: agent
touches:
  - core/engine/src/graph.cpp
  - core/engine/tests/graph_digests.h
---

## Decided
- graph_cpp.cpp, graph_edit_cpp.cpp, graph_notes_cpp.cpp, graph_nodes_cpp.cpp and the cpp_graph_* tables are deleted; Graph calls rust_graph_edits, rust_graph_note_edits, rust_graph_node_edits and rust_graph_plan directly. OSCAIRN_GRAPH_PLAN is gone: with one implementation nothing needs a choice. OSCAIRN_GRAPH_RECORD stays (it re-records suite.plans for engine-graph-diff).
- The four differentials replay the C++'s answers recorded before the deletion: graph_digests.h folds every answer and the whole state field by field (never struct bytes, so padding cannot leak in) into FNV-1a, one digest per stretch (per 1,000 random plans, per graph or run), kept as hex lines in core/engine/tests/graph-vectors/engine-graph-*-diff.digests. A test's record FILE mode writes them. Recording again needs the C++ back from git history, since only it is the reference.
- Compile cost after the flip (scratch bench, #555's method: 16 played parts, 3,000 commit(true) per run, mean of 5 interleaved runs, Mac): main with cpp 61.0 / 145.9 us median / p99, main with rust 69.2 / 157.5, the flip 64.6 / 142.1. The flip's median is about 3.6 us (6%) over main's C++ planner and under main's rust mode; its p99 is level. Run 1 of each was noisier (before-rust 80 us).

## Watch out
- The digests were recorded on macOS arm64 only; the random generators draw one value per statement so compilers agree, and CI replays them on the other targets.
- A notes-diff mutation in tap keeping is caught by the test's own keep check, not the digest: a renewed ledger takes the same first-appearance number as the kept one.

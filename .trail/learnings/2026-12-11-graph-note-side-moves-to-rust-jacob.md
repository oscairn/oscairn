---
title: "The graph's note side moves behind a C table: connections, draining, taps, harmonies and their ledgers (RFC 0049 step 1, third PR)"
author: Jacob
date: 2026-12-11
branch: graph-notes-rust
id: l-5e1d0a73
scope: repo
status: active
src: agent
touches:
  - core/engine/src/graph.cpp
  - core/engine/src/graph_edit.h
  - core/engine/rust/src/edit_notes.rs
---

## Decided
- Graph's note connections (each with its engine-core ledger and zones), draining marks, MIDI taps and harmonies live behind graph_edit.h's oscairn_graph_note_edits: the C++ (graph_notes_cpp.cpp, Graph's code moved) and the Rust (edit_notes.rs, ledgers in Arc). OSCAIRN_GRAPH_PLAN picks it with the planner; with both, a second Rust copy is edited too and compared after every edit (carry_over and take_notes compared across both graphs, so a ledger shared between them counts).
- A plan keeps its ledgers alive through hold/release (a plan's first member, so freed after the engine core objects that use them); the plan's note sources, taps and harmonies hold raw ledger pointers.
- engine-graph-notes-diff numbers ledgers by first appearance across both graphs, and checks each ledger's shape (rust_core_route_shape, declared in the test so engine_core.h and its bindgen hash stay as they are) and which ledger every replaced tap and harmony kept.

## Watch out
- `std::span( p, list( notes, &p ) )` reads p before the call fills it (clang goes left to right): 144 suite tests crashed. graph.cpp's `listed()` takes the count first.
- Equivalent mutation the differential misses: take_notes inserting zones only when absent (zones exist only with their connection, and the connection is absent there).
- Not covered by the differential: a hold that leaves out a ledger (it would only show as a use after free in a plan).

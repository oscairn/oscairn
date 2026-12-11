---
title: "The graph's node table moves behind a C table; hosts stay in a C++ registry (RFC 0049 step 1, fourth PR)"
author: Jacob
date: 2026-12-11
branch: graph-nodes-rust
cost: { minutes: 9705, tokens: 53472186 }
id: l-8b064c20
scope: repo
status: active
src: agent
touches:
  - core/engine/src/graph.cpp
  - core/engine/src/graph_edit.h
---

## Decided
- Graph's nodes_ is graph_edit.h's oscairn_graph_node_edits: each node's ID, retiring flag, audio channel counts and effect group, in ID order, in the C++ (graph_nodes_cpp.cpp) or the Rust (edit_nodes.rs), picked by OSCAIRN_GRAPH_PLAN; with both, a second Rust table is changed too and compared after every change, and effect_source's answer compared. The C++ objects (host, activity, peaks, the effect group's shared_ptr) stay in Graph::hosts_, keyed by the same ID, because the plans and the audio thread share them. Graph::Node stays the public value type because undo stores and restores whole nodes; node() assembles it, put() splits it.
- A node's group in the table is the address of its effectGroup char, which hosts_ keeps alive, because a sound context's group is its engine's shared_ptr and a counter could not match it. carryOver checks every ID before copying, so a taken ID leaves the graph unchanged (the old loop copied the IDs before it, then threw).

## Watch out
- engine-graph-nodes-diff first drew groups whose low 32 bits never collided, so truncating the group compare to u32 went unseen; groups now differ only in their high bits too. The other ten mutations of edit_nodes.rs were caught from the start.

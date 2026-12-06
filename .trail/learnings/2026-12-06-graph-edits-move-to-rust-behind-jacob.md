---
title: "Graph edits move to Rust behind a C table; compile cost measured (RFC 0049 step 1, second PR)"
author: Jacob
date: 2026-12-06
branch: graph-edits-rust
cost: { minutes: 8881, tokens: 45787665 }
id: l-ba0c2ef5
scope: repo
status: active
src: agent
touches:
  - core/engine/src/graph.cpp
---

## Decided
- The graph's staged audio routes and the checks of its edits sit behind graph_edit.h's table of operations: the C++ (graph_edit_cpp.cpp, Graph's code moved) and the Rust (edit.rs). This covers connect, disconnect, erase, share, ring-out, carry-over, fades and ring-out counts, plus the checks of note connections, taps and harmonies and the keep rules for taps and harmonies. What an edit asks of the nodes (ports, main ports, ring-out, held channels, retiring, note ports) comes through oscairn_graph_facts callbacks, so it reads the hosts at the moment of the edit, as before. OSCAIRN_GRAPH_PLAN picks the edits with the planner; with both, each Graph keeps a second Rust copy of its routes and aborts on the first answer or routes that differ.
- Note connections (their ledgers), the node table, taps' and harmonies' objects stay C++ in the face for the next PR: they hold C++ objects (NoteRoute, HeldKeys, hosts) that plans share.
- Compile cost (16-part played sweep, commit(true), control-thread CPU, Mac): #550 made the C++ planner's median 17% slower than its parent (66 to 77 us). The fix keeps the gather's Input per thread, numbers identities in small vectors, and passes the planner's arrays to the core as they are (static_asserts hold the layouts). The C++ planner is now within about 4-6% of the parent; the Rust planner is about 15 us over the C++ (its encode and decode).

## Watch out
- Three mutations engine-graph-edit-diff misses are equivalent: e.channel > p.channels (the count check fails the same), scale > 4096 (4096 is even, refused anyway), and dropping `audio &&` in the destination check (note checks never have the graph's outputs).
- rustfmt on route.rs rewrites unrelated lines (the file is not rustfmt-clean); format new files only.

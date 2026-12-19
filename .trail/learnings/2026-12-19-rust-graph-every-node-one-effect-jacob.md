---
title: "Rust graph: every node one effect group, so no plugin groups and every node its own wave"
author: Jacob
date: 2026-12-19
branch: rust-placement
cost: { minutes: 2832, tokens: 8472525 }
id: l-82d32d95
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/graph.rs
---

## Decided
- The Rust graph's compile (core/engine/rust/src/graph.rs) gave every node plan::Node group 0, read as "none", but plan.rs's waves treat an equal group as one engine (`apart`): each node waited for every earlier one, so the plan was fully serial and no plugin group formed (`fused` empty). The C++ Graph gives each node its own effectGroup (make_shared<char>) and a native effect context its source's. Ported: Hosted carries `group: Arc<u8>`, add_effect_context copies the source's, compile numbers them by first appearance. Graph::grouped is ported too (from the plan's `grouped`).
- Found reproducing the FANTOM's Sick tines failure on the Mac: 5 parts x (Basic Synth + 4 kick test effects), OSCAIRN_WORKERS=chain, paced 128-frame blocks with the callback deadline. Same 10 worker processes under both Sessions; block p50/p99 Rust 308-337/478-516 us against C++ 113-123/184-192 us; with the fix Rust 99-137/178-206 us. OSCAIRN_WORKER_GROUPS=0 changed nothing on Rust before the fix (no groups formed anyway).
- Test: control-rust's tests/plugin_groups.rs (3 parts, instrument + 3 delays, saved and opened under chain): inserts 2 and 3 grouped. Fails with group 0 restored.

## Tried and ruled out
- Placement: the Rust Session's read already loads under documentPlacement's PlacementScope and prestarts workers; fresh loads give the C++'s process count (6 for the chain-placement shape).
- A switch's extra processes in a delay-based Mac test: the C++ made the new delays effect contexts of the old Delay engine; the Rust Session has none yet. The FANTOM's effects bundle offers no context room, so that is not the unit's difference.

## Watch out
- The Rust Session still sets no profile budget (RustSession.h shortcut): voice budget -1 (load guard) where the C++ has 0.75 of the block.
- A test that loads fixtures from a build folder must make them bundled plugins (set_bundled_plugins): otherwise they open as silent in-process stand-ins and engine.timing says "engine".

---
title: "The Rust Session makes room for a Performance only from silent plugins and apps, and tells loading progress straight from the load"
author: Jacob
date: 2026-12-23
branch: opus-20-360-ui-polish
cost: { minutes: 21, tokens: 23502 }
id: l-bcd1363a
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/budget.rs
  - core/control/rust/src/local_socket.rs
  - ui/src/shell/wait_glue.rs
---

## Decided
- A switch short of memory gives up the open Performance's silent plugins first and then apps nothing keeps, least recently used first, and stops there. Cutting or fading what still sounds is left to #819, because that work also changes how costs of ringing plugins are counted. Until then a load that still lacks room rings out beside the old one over the budget.
- The whole change, CPU included, is judged before an app is told to go, so a refused switch costs the player nothing.
- Loading progress is sent directly from the control thread while the load runs, to the followers of the status topic. Waiting for the usual poll would deliver every step after the load, because the load holds the thread that polls.
- The client that asked for the load hears the steps too. Its connection's own state is taken out while its request runs, so whether it follows status is remembered before the request starts.
- The top bar's count is shown only when the engine's name matches the name on the chip. A player's choice waiting behind another client's load would otherwise show the other load's progress as its own.
- The first plugin's step sweeps instead of showing an empty bar, because a Performance of one large plugin would look stuck.

## Tried and ruled out
- Reading progress from session.status alone: it is refused as busy between two plugins and while states are given to instances taken over, so a client polling it misses steps.
- Counting plugins in the order they are read: those taken over get their state last, and the bar reached the end while a new plugin was still loading.

## Watch out
- The C++ Session, which still ships, sends no progress, so the transcripts compare a field only one side has. In the code: `# mask ?loading` in replay.py lets a field be missing on one side.
- A test Session refuses plugin builds it was never given and loads silent stand-ins, which makes a load test pass for the wrong reason. In the code: add and remove the plugin first, then check failures is empty.

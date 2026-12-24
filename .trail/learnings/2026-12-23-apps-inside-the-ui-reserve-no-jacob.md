---
title: "Apps inside the UI reserve no memory of their own, and the engine's per-load heap growth was a list of finished plugin groups (#12)"
author: Jacob
date: 2026-12-23
branch: opus-12-35-host-polish
cost: { minutes: 92, tokens: 531759 }
id: l-9273f1ba
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker_host/mod.rs
  - hosts/common/rust/src/session_setup.rs
  - hosts/common/profiles/fantom-07.json
  - AGENTS.md
---

## Decided
- An app reserves memory only where it can run as a process of its own, at its manifest's figure. The UI's own apps run inside the UI, which already says its memory, so their placeholders counted the same memory twice.
- The placeholders had been covering for a FANTOM-07 system figure that was too low, so that figure went up in the same change (250 to 410 MiB). It is worked out from unit figures of 2026-11-16 and has not been run on the unit since.
- A plugin group is listed only while a plugin of it, or a load under way, holds its token. The shared plugin hosts outlast their plugins, so asking whether the process lives never let a finished group go.

## Tried and ruled out
- Holding the process itself from the group's token: a node can move to another worker after a crash, and its old process would then have been kept alive.
- Dropping a group when its host has no nodes: a host is seldom empty while Performances change, as the next one's plugins are already in it.

## Watch out
- Most of the growth seen per load is the change history filling to its 4096 entries, which is bounded. A heap test has to fill it first, or it reports about 128 bytes a load that are not a leak.
- The leak shows only with shared plugin hosts, not with a worker per plugin or plugins in the engine.

In the code: core/engine/rust/src/worker_host/mod.rs (pool::Member, grouped), core/control/rust/tests/heap_growth.rs, hosts/common/rust/src/session_setup.rs, hosts/common/profiles/fantom-07.json.

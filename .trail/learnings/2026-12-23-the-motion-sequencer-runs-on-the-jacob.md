---
title: "The Motion Sequencer runs on the SDK's own lanes and beat events; the second lane and beat API its branch brought was dropped in the batch"
author: Jacob
date: 2026-12-23
branch: batch-1222e
cost: { minutes: 55, tokens: 350433 }
id: l-92d5739f
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/lib.rs
  - hosts/audio/rust/src/audio_host.rs
  - hosts/engine/CMakeLists.txt
  - hosts/engine/rust/src/main.rs
  - core/control/include/oscairn/control_rust.h
  - core/control/rust/src/asset_store.rs
  - ".github/workflows/ci.yml"
  - core/clap-host/README.md
  - core/clap-host/rust/src/host.rs
  - core/clap-host/rust/src/instance.rs
---

## Decided
Two branches gave the Rust SDK parameter-target lanes and the free-running beat at the same time. The one already on main was kept, as it can also modulate and address one note, and the plugin was moved onto it. The host's beat then comes as an event, so the plugin itself keeps the position going in a block that brings no beat (one split into several calls).

## Tried and ruled out
Keeping both APIs in the SDK: two names for the same thing, and the test host would need two event spaces for each.

## Watch out
When a worker's asset answer changes its arguments, the default macOS build does not show every place that must follow: the Rust Session has an answerer of its own, and its C declaration is only compiled with the Rust control layer on. Build that configuration too, on Linux.

In the code: plugins/motion-sequencer/src/lib.rs (Beat), sdk/rust/oscairn-plugin (LANES, BEAT_EVENTS, Block::param_target), core/control/rust/src/asset_store.rs, core/control/include/oscairn/control_rust.h, OSCAIRN_CONTROL=rust with OSCAIRN_ENGINE=ON.

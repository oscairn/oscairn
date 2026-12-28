---
title: "A clap-wrapper AUv3 keeps its CLAP state under fullState's clapState key, but never tells a host which CLAP plugin it wraps"
author: Jacob
date: 2026-12-28
branch: opus-965-ios-app
cost: { minutes: 32, tokens: 186207 }
id: l-f659841a
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/bench/handoff.rs
  - core/engine/rust/src/bench/measure.rs
  - core/engine/rust/src/bench/rest.rs
  - core/engine/rust/src/worker/sys.rs
  - core/engine/rust/src/worker_host/os.rs
  - hosts/ios/rust/src/app.rs
  - core/control/rust/src/auv3.rs
  - hosts/ios/Sources/AUv3Host.swift
  - docs/ios.md
---

## Decided
The iOS app hands a saved CLAP state to a clap-wrapper AUv3 through its fullState dictionary, under the key `clapState`, as data. This was read from clap-wrapper's own source at commit c3a2531: its fullState saves the plugin's state there, and its setFullState loads it and skips a dictionary without it. The Swift side reads the unit's fullState first and replaces `clapState` only when the unit already holds one as data. An Audio Unit that is not a clap-wrapper never gets a key it does not know, and the node keeps its saved state.

## Watch out
clap-wrapper's AUv3 does not tell a host which CLAP plugin it wraps. The CLAP ID and name are compiled into its factory, and its Info.plist AudioComponents entry has only the Audio Unit's own codes and version. Until wrappers declare the ID some other way, every Audio Unit resolves by alias and open_node never reaches the state handoff, so a mutation of that call survives the tests. clap-wrapper's setFullState does not check the value's type, so never put anything but data under that key.

A test that calls the C render entry point with a null channel catches a removed null check only in a debug build. In release the undefined behavior gets optimized away and the test still passes.

In the code: core/control/rust/src/auv3.rs (CLAP_STATE_KEY, hand_state, saved_clap_state), hosts/ios/Sources/AUv3Host.swift (oscairn_ios_au_set_clap_state, oscairn_ios_au_clap_state), docs/ios.md; upstream src/detail/auv3/auv3_audiounit.mm.

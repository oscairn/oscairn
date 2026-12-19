---
title: "Rust Session: Sick tines' level and switch time against the C++ (#23)"
author: Jacob
date: 2026-12-19
branch: rust-level-switch
cost: { minutes: 1329, tokens: 3464011 }
id: l-6b5459d2
scope: repo
status: active
src: agent
touches:
  - core/control/tests/transcripts/sick_tines_mix.txt
  - core/control/rust/src/session/performance/load.rs
  - core/control/rust/src/session/hosts.rs
---

Found: the Rust Session's read built all three plugin candidates of each node loaded afresh up front, so bundled_plugin opened every plugin in the bundled folder (dlopen, entry init, descriptors) per node even when the saved build loaded; resolvePlugin in the C++ reads that folder only when the first two fail. On the Mac with the fixture plugins this was ~2 ms a node (517 ms for a first open of 27 nodes, C++ 89); on the FANTOM, with FM, effects and Sampler bundles in that folder, it is the likely bulk of the 2x switch time (unverified on the unit). Measured with engine.timing's open, which the Rust now fills (read, load, restore, publish, counts). Still different: the C++ takes over effects as effect contexts of a playing engine (reused 15 against 5 on the Mac's 5-part switch); not ported. Ruled out for the 2.5 dB Sick tines gap: the Session's mix. sick_tines_mix.txt (Sick tines' parts, buses, sends, pans, master, scenes, controls and assignments, the fixtures in place of FM and effects) renders bit-equal on both, in process and with OSCAIRN_WORKERS=plugin or chain; a 0.999 planted on the pan gain fails it. Watch out: the Rust has no parts.level, parts.pan or master.set RPCs yet, so a transcript sets a mix by '! replace' in the saved performance.json. Not checked: the real FM and effects plugins (no macOS builds of those versions here), and the voice budget, which differs (no profile budget on Rust: the load guard, -1; the C++ gets the profile's CPU budget) and acts only in real time.

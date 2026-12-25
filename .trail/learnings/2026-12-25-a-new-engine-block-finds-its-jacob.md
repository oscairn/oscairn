---
title: "A new engine block finds its init sound by where the package keeps it, and an imported block is a plain copy with no link back"
author: Jacob
date: 2026-12-25
branch: opus-17-engine-blocks
cost: { minutes: 47, tokens: 689369 }
id: l-8199edb8
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/rpc.rs
  - core/control/rust/src/rpc/performance.rs
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/performance.rs
  - core/control/rust/src/session/performance/blocks.rs
  - core/control/rust/src/session/performance/import.rs
  - core/control/rust/src/session/performance/load.rs
  - core/control/rust/tests/blocks.rs
  - docs/control-protocol.md
  - docs/control-protocol.schema.json
---

## Decided
A new block starts from the init Sound its engine's package ships, found by convention: the required library part named after the package with `.init`, and in it the Sound that holds that plugin alone (the one named Init first). Nothing was added to the package manifest. An init that does not load never blocks adding the plugin: it starts as it does by itself and the answer says why. Only a lack of memory refuses.

An imported block (issue 17, the first version) takes its values from one scene or as it was saved, the same in every scene here. Its on or off state, off mode and role are its place there, not its settings, and stay behind. Pairing scenes is not part of it.

## Tried and ruled out
Always listing a Performance's blocks in `performance.contents`: the recorded transcripts compare that answer whole, and a document with damaged nodes could no longer have its parts listed. The blocks come only when asked for.

Listing `performance.importBlock` in the hello's capabilities: the recorded transcripts compare the hello too.

A second instrument in series in a test, expected to sound: a plainly added one is silent there as well, so it says nothing about the import. Check the sound of a copy where it is the part's instrument.

## Watch out
A split that names itself in a hostile document made the list of blocks run for ever until each split was opened once.

`graph.add` can now take as long as loading samples does, so the shell counts it as an expected wait.

In the code: core/control/rust/src/session/performance/blocks.rs (`init_sound`, `import_block`, `blocks_of`), rpc/performance.rs `contents`, ui/src/chain.rs `source`, ui/src/library/mod.rs `sourcing`, docs/plugin-porting.md "The init Sound".

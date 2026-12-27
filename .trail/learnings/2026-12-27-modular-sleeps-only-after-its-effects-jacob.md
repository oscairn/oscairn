---
title: "Modular sleeps only after its effects' delay lines have emptied, and a huge tempo is clamped rather than ignored"
author: Jacob
date: 2026-12-27
branch: opus-451-rust-modular
cost: { minutes: 13, tokens: 109298 }
id: l-880ad199
scope: repo
status: active
src: agent
touches:
  - plugins/modular/rust/Cargo.lock
  - plugins/modular/rust/Cargo.toml
  - plugins/modular/rust/src/engine.rs
  - plugins/modular/rust/src/lib.rs
  - plugins/modular/rust/src/modules.rs
  - plugins/modular/rust/src/patch.rs
  - plugins/modular/rust/src/tree.rs
  - plugins/modular/rust/tests/vectors.rs
---

## Decided
- The plugin stays awake for a quiet countdown equal to the effects' delay-line lengths added together (they run in series). The countdown restarts while the engine is busy as well as while there is sound: a fully wet effect can take input while the output is silent. A preset that is still waiting for the main thread also keeps it awake.
- A tempo that is not finite is ignored. A finite one is clamped to 1 to 1000 bpm, so 1e300 plays like 1000 bpm, not like the previous tempo. Tests compare it with 1000.

## Watch out
- After any preset change the plugin can take up to about 2 s to sleep (the fxdelay line is 2 s), so idle-sleep tests must wait that long.
- On darwin-aarch64, the C++ differential (answers_as_the_cpp_plugin_did) shows 35 of 145 runs differing even on a clean checkout of the port commit. That failure is not caused by later changes; compare its failure list against a clean tree before blaming a change.
- render is called once per event slice, not once per block, so per-block state belongs in render and not in status, which takes &self.

In the code: plugins/modular/rust/src/lib.rs (render, status, tail_left), src/engine.rs (set_tempo, effect_tail), src/modules.rs (tail_frames), tests/vectors.rs (stays_awake_for_an_echo_after_a_silence).

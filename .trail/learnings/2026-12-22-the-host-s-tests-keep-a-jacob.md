---
title: "The host's tests keep a delay of their own: no built-in plugin has effect contexts, and the released Oscairn Delay has none either"
author: Jacob
date: 2026-12-22
branch: opus-441-retire-delay
cost: { minutes: 53, tokens: 264185 }
id: l-50705cff
scope: repo
status: active
src: agent
touches:
  - core/engine/tests/test_delay.cpp
  - plugins/CMakeLists.txt
  - hosts/audio/AudioEngine.cpp
  - core/control/rust/src/capi.rs
---

## Decided
Oscairn Delay left this repository for oscairn/effects (#441), but its last C++ source stays as a test fixture, built beside the plugins and never installed or bundled, with the same plugin ID and state. 61 tests load it, the recorded control transcripts among them; between them they use a stereo effect, its native effect contexts, its tail and its saved state, which no built-in plugin has together.

## Tried and ruled out
- Basic Synth or the LFO in its place: neither is an audio effect, so chain, shared-effect, tail and switch coverage would go.
- Fetching the released Effects CLAP for the tests: its Oscairn Delay (Effects 0.5.2) answers effects.create with "Plugin has no native effect contexts".

## Watch out
The startup Performance no longer has a node named "delay"; a tool or example that wants one must add it. oscairn/effects builds its comparison reference from this repository's old delay source at the commit its SDK dependency pins: moving that pin past the retirement breaks it unless the reference keeps an older commit.

In the code:
- core/engine/tests/test_delay.cpp, target oscairn-test-delay in plugins/CMakeLists.txt
- startup graph: hosts/audio/AudioEngine.cpp and core/control/rust/src/capi.rs
- oscairn/effects: compare/references.sh

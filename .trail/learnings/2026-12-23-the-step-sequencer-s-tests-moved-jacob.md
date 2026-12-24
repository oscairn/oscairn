---
title: "The step sequencer's tests moved off the plugin first; the plugin itself stays until its repository is out"
author: Jacob
date: 2026-12-23
branch: opus-441-modular-stepseq
cost: { minutes: 64, tokens: 576645 }
id: l-a8774fba
scope: repo
status: active
src: agent
touches:
  - ".github/workflows/ci.yml"
  - CMakeLists.txt
  - CREDITS.md
  - README.md
  - core/README.md
  - core/control/CMakeLists.txt
  - docs/README.md
  - docs/developer-guide.md
  - docs/modular-engine-evaluation.md
  - docs/plugin-porting.md
---

## Decided
The host's tests use a copy of the step sequencer as a fixture, not Basic Synth or the LFO: the recorded transcripts hold its plugin ID and state, and the timing, lane and pattern tests need a note source that follows the transport.
The startup Performance has a Sequencer part only when the plugin's file is there, so the plugin can leave without the engine failing to start.

## Tried and ruled out
Removing the plugin at once: the device and VM images start with --play, and the audio comparison of the OS builds listens for its pattern. What the first Performance plays then is the owner's decision.
Putting the fixture beside the bundled plugins: the folder would have the same plugin ID twice.

## Watch out
oscairn-plugin-check fails the sequencer, the bundled 0.2.0 too ("transforms notes: 0 note ons out"): it plays notes in and expects notes out, and a sequencer makes its own from the transport. Its package cannot pass the import check until that is solved.
engine-audio-devices-worker misses deadlines now and then on a Mac, on the unchanged base as well (2 of 12 runs).

In the code: core/engine/tests/test_sequencer.cpp, target oscairn-test-sequencer in plugins/CMakeLists.txt, hosts/audio/AudioEngine.cpp, Session::startup, os/scripts/compare-audio.py (#441).

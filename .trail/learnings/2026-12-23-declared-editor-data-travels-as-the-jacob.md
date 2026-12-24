---
title: "Declared editor data travels as the last part of a worker's message, and a new host call to a plugin shows up in the recorded-fixture replay"
author: Jacob
date: 2026-12-23
branch: opus-175-511-ui-polish
cost: { minutes: 1, tokens: 4993 }
id: l-59041265
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker_host/node.rs
  - core/engine/rust/src/worker/mod.rs
  - core/engine/tests/recording_fixture.cpp
---

## Decided
What a plugin declares of its pages, tabs and icons is written only when there is some, after everything else in the worker's description and rescan messages, so replies of plugins that declare nothing keep their bytes and the recorded worker vectors of all four platforms stay valid. The recording fixture still marks its hash for the calls a host must not make (a tab when it declared none, a parameter's tab), and no longer for the count and the icons, which the host now asks. That kept the C++ host's recordings instead of recording again on every platform.
An open parameter page lists its parameters again when the node's parameterRevision moves, keeping the cursor and an edit by parameter ID and stop, because the edit under way may be the model choice that caused it.

## Tried and ruled out
Keeping only the parsed part of the description on the engine side: the restart compares the whole reply with it, so a plugin that declares tabs was refused as "the plugin changed" and given up after three restarts.

## Watch out
clap-host-rust-replay fails with an audio difference in the recorder's block 0, nothing about tabs, when the host starts calling a member the fixture marks. Look at recording_fixture.cpp's marks before suspecting the audio path.
The Rust control layer had the FM view fields at the wrong numbers (80 to 86, ui.h has 96 to 102) and no transcript showed it, because none listed a plugin with an algorithm field; ui_tabs.txt does.
In the code: put_editor (worker/mod.rs), Node::attach and reconnect (worker_host/node.rs), Screen::graph and keep_cursor (ui/src/params.rs).

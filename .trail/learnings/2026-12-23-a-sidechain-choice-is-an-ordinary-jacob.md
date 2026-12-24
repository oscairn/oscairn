---
title: "A sidechain choice is an ordinary user wire into the effect's side input, not a new field or request"
author: Jacob
date: 2026-12-23
branch: opus-830-sidechain-ad
cost: { minutes: 25, tokens: 728136 }
id: l-5e2a2c50
scope: repo
status: active
src: agent
touches:
  - ui/src/edit.rs
  - core/control/rust/src/session/performance/load.rs
  - hosts/audio/rust/src/audio_host/devices.rs
  - core/control/tests/plugin_check.cpp
  - core/control/rust/tests/sidechain.rs
---

## Decided
What feeds an effect's side input is a user wire, as the Routing screen makes, chosen from a Sidechain menu in Part Edit. It is saved, undone and kept when the plugin is replaced like any other wire. A Performance opens on a device that lacks the audio input: the wire stays, silent, instead of the load being refused.
Where the audio input does not open, the Rust audio host opens the output alone. Only an input the user picks right then must open.

## Tried and ruled out
A sidechain field per effect slot with a request of its own: it would repeat what wires do, and needs the C++ side and the recorded answers changed too.

## Watch out
The engine refuses a loop only at the commit, and the refused edit stays staged, so later commits fail as well. The menu therefore leaves out the parts the effect feeds.
A part is tapped where its chain ends when it is chosen. An effect added after that is not in the tap, and switching off that last plugin silences it.
The C++ control layer still refuses a Performance saved with other audio inputs.

In the code: Column::sidechain_menu (ui/src/edit.rs), read_ports (core/control/rust/src/session/performance/load.rs), Devices::open_stream (hosts/audio/rust/src/audio_host/devices.rs), wireSidechains (core/control/tests/plugin_check.cpp), core/control/rust/tests/sidechain.rs.

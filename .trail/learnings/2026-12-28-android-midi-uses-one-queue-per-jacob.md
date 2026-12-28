---
title: "Android MIDI uses one queue per port, and AMidi's packets must be parsed before they are queued"
author: Jacob
date: 2026-12-28
branch: opus-964-android-midi
cost: { minutes: 8, tokens: 138100 }
id: l-17f58305
scope: repo
status: active
src: agent
touches:
  - docs/devices/android.md
  - hosts/android/README.md
  - hosts/android/rust/src/android.rs
  - hosts/android/rust/src/lib.rs
  - hosts/android/rust/src/midi.rs
---

## Decided
Each Android MIDI input gets its own single-writer, single-reader queue that the port owns, and the audio callback reads every queue. midir's AMidi backend reads each port on a thread of its own, so one shared queue would have several writers and need a claim-and-publish spin.
## Watch out
AMidi hands over raw packets, not messages: one packet may hold several messages, half of one, running status or SysEx. They go through hosts/audio's MidiStream first. A whole 3-byte SysEx (F0 7E F7) passes a "1 to 3 bytes" check, so SysEx is refused by its status byte.
In the code: hosts/android/rust/src/midi.rs (Port::new, Queue::push), hosts/android/rust/src/android.rs open_midi.

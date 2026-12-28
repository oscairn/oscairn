---
title: "The Rust SDK's note handling tells a MIDI note off from a CLAP one, and ends a choked voice at the sample it went silent"
author: Jacob
date: 2026-12-28
branch: opus-403-rust-sdk
cost: { minutes: 9, tokens: 178033 }
id: l-20f7cc9c
scope: repo
status: active
src: agent
touches:
  - sdk/rust/oscairn-plugin/src/notes.rs
  - sdk/rust/oscairn-plugin/tests/notes.rs
---

## Decided
- `Event::NoteOff` carries `midi: bool`. The C++ Engine releases only the oldest held voice of a key on a MIDI note off (raw MIDI has no note ids), but every voice a CLAP note off names; the SDK had folded MIDI note offs into the same event with note id -1, so the difference was lost. The `notes` module uses the flag.
- `Notes::advance` sends a choked voice's NOTE_END at the sample its 3 ms fade reached zero, not at the run's last sample as the C++ `renderSegment` does: the sine example's test already wanted 143..145 at 48 kHz in a 480-frame block.
- `Voice::release` is called once per note: CC 64 up releases only pedaled voices and CC 123 only held or pedaled ones (the C++ calls release again on voices already releasing, which is the same sound if release is idempotent).

## Watch out
- The Rust Basic Synth calls its own `note_off(note, false, false)` for every SDK note off, so it releases every voice of a key on a MIDI note off, unlike the C++ it was ported from. It can now pass `midi` from the event (a plugin change, so a version bump).
- The derive macro is still not built: syn/quote are not vendored and the SDK workspace builds offline.

In the code: sdk/rust/oscairn-plugin/src/notes.rs, tests/notes.rs; Event::NoteOff in src/lib.rs; decode in src/ffi.rs.

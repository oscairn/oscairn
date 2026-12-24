---
title: "What goes away mid-song lets go of what it held: a MIDI input, a control client, the panel holder"
author: Jacob
date: 2026-12-24
branch: opus-stage-hw-resilience
cost: { minutes: 16, tokens: 278107 }
id: l-d372c49b
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/local_socket.rs
  - core/control/rust/src/rpc.rs
  - hosts/audio/rust/src/audio_host/readers.rs
  - devices/roland-fantom0/rust/src/panel_reader.rs
  - devices/roland-fantom0/rust/src/panel_stream.rs
  - devices/roland-fantom0/rust/tests/panel_reader.rs
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/controller_input.rs
---

## Decided
Three things could vanish holding a note with no one left to release it, and each now lets go itself (#328):
- A MIDI input that leaves the list (a USB controller pulled): the Session queues a note off for each key that source holds and a pedal up for each pedal it has down. The offs carry the source's own tag and channel -1 (any channel), so only that source's notes end; the route matches a note off by its source.
- A control client whose connection ends (the UI crashing with a key of its on-screen piano held): the connection remembers the notes it sent and releases them when the server drops it.
- The panel holder's connection ending with a pad or button pressed: the panel stream remembers the switches down and plays their releases before the reader attaches again.
Also, a full control-move queue now replaces a control's last queued move rather than dropping the new one, so a pedal's release is kept.

## Tried and ruled out
- An untagged note off for the keys of a vanished input: it reaches every zone but also lets go of the same key held on another keyboard, and it cannot clear that source's pedal, which the route keeps per source.
- Sending pedal ups on all 16 channels for a vanished input: on a graph without zones a pedal message goes on as it came and would lift a pedal another source holds. The Session's audio half now keeps each source's pedals down (a bit a channel) and only those are lifted.
- Panicking the input when a source vanishes: it cuts the notes held on the instrument's own keys.

## Watch out
- The analog controls (pedal, lever) are not let go when the panel holder reconnects: the map does not say where a control rests (#860).
- Every MIDI input is still closed and opened again when any port changes; a note off from another controller in that gap is lost (#863).
- The queued releases wait for the next audio block. If the note queue is full they turn into the input panic, which releases everything.

In the code: Session::release_sources and hold_keys (core/control/rust/src/session.rs), set_midi_inputs (session/controller_input.rs), JsonRpc::release_notes (rpc.rs) called from local_socket.rs's close path, PanelStream::release (devices/roland-fantom0/rust/src/panel_stream.rs), Moves::push (hosts/audio/rust/src/audio_host/readers.rs).

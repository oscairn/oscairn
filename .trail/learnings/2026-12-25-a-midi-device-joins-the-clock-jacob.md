---
title: "A MIDI device joins the clock at the next sixteenth, and a Continue waits for its clock, unlike the C++"
author: Jacob
date: 2026-12-25
branch: opus-67-external-sync
cost: { minutes: 4, tokens: 5969 }
id: l-debcd7ab
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/transport.rs
  - core/control/rust/src/session.rs
  - hosts/audio/rust/src/audio_host/callback.rs
---

## Decided
- Song Position counts sixteenths and a device's next clock lands on it. So a device started between two sixteenths gets the next one's Song Position at once and its Continue together with that sixteenth's clock. The C++ named the sixteenth before and sent Continue at once, which left the device up to five clocks behind for the rest of the song.
- A position less than one clock past a sixteenth starts there, its clock sent late. A followed clock is always read a block late, so without this a Start passed on went out as Song Position and Continue with its first clock missing.
- Following a clock, Start and Continue play from the next clock, not at once, and the time stopped is not counted as a clock's length: it pulled the tempo down for the next 24 clocks.
- The recorded transcript lines that held the C++'s behavior were restated, since the C++ is going.
## Tried and ruled out
- Holding the clock back from a device that waits for its Continue: every output shares one clock stream, and a stopped device ignores clocks or takes its tempo from them.
- Counting two clocks with the same time as two: an earlier test wants duplicates dropped, so it stays.
## Watch out
- Every input that is not ignored is followed. Two devices that both send clock are heard as one, too fast.
- Opening another Performance still stops following until the next Start or Continue, as the C++ did. Nobody has decided whether a live set wants that.
- Issue 67 itself, parts for external synths, is a different step and not started.
In the code: core/engine/rust/src/transport.rs (midi_clock, landing), core/control/rust/src/session.rs (clock, clock_waiting), hosts/audio/rust/src/audio_host/callback.rs.

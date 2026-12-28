---
title: "A loaded Performance routes an input by its saved wires, not by its part's input port; an unknown port routes nothing"
author: Jacob
date: 2026-12-28
branch: opus-438-usb-audio-route
cost: { minutes: 1, tokens: 1192 }
id: l-e7151a64
scope: repo
status: active
src: agent
touches:
  - hosts/audio/rust/tests/usb_audio.rs
  - core/control/rust/src/session/performance/load.rs
---

## Decided
- A Performance file that names an audio input port the layout lacks (2, 99, 4294967295) is opened, not refused: the wire from that port routes nothing, so the USB audio's direct path plays. This is the same rule that lets a file routing USB audio open on a device without USB. A value that is no port (negative, fractional, past 32 bits, not a number) is refused, and the Performance playing plays on.

## Tried and ruled out
- Making the test fail by breaking the part's input port (in `hears_input`, `channels_of`, or the part-route builder): the test still passed. Loading compiles the file's saved wires, so a part's `input.port` alone changes nothing. A part saying port 99 while its wire says port 1 still routes the USB audio.

## Watch out
- A part at level 1.0 with no effect gives the same output as the direct path, so a test can't tell routed from direct. Set the part to 0.5 (routed 0.5, direct 1.0). The first version of this test passed whatever the code did.

In the code: hosts/audio/rust/tests/usb_audio.rs (a_file_naming_an_input_port_there_is_not_...), core/control/rust/src/session/performance/load.rs (wire `fromPort` read, `integer` bounds). Proven by clamping `fromPort` with `.min(1)` and by removing the bounds check in `integer`; each made the test fail.

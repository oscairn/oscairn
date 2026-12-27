---
title: "USB audio to a computer sends the Performance's outputs, never the computer's own sound on its direct path, and a full line is skipped whole when the computer…"
author: Jacob
date: 2026-12-27
branch: opus-435-usb-audio-out
cost: { minutes: 46, tokens: 326160 }
id: l-478a6e7a
scope: repo
status: active
src: agent
touches:
  - hosts/audio/rust/src/audio_host/usb.rs
  - core/control/rust/src/session/performance.rs
---

## Decided
- What goes to a computer over USB (#435) is taken from the graph's outputs right after the Session's block and before the USB input's direct path is added. Sending the main outputs as the device plays them would echo the computer's own playback back into it (a DAW monitoring its input track would feed back). A Performance that routes the USB input sends what it makes of it.
- The choice of what goes is one pair of graph output channels (`settings.usbOutput`, `channel`), as the recorder's output tap takes them. The graph has one output port (all the device's outputs), so "buses" are pairs of it; per-part or per-node taps would need the Session's block to hand them out and are not done.
- The output side reuses the input's resampler: the engine's callback is the line's producer, the output's own thread its reader (`UsbAudio::reading`, `play_out`), so the engine's clock is the master.

## Tried and ruled out
- Starting a reader on a full line by skipping down to `wanted` frames, as the input did: when no computer takes the output the line fills and later blocks are dropped, so the last `wanted` frames are minutes old and were played, faded in, at the next start. A start with more than twice `wanted` waiting now skips it all.
- A part on a 4-channel graph output port did not route in the null-device test rig (the direct path kept playing), so the end-to-end test uses a stereo device; the pair choice across more outputs is covered by the unit test.

## Watch out
- The speed loop's time constant is about wanted / (0.002 × rate): with a 4096-frame output block it takes minutes to settle, so a tone test against a large block fails on pitch while the sound is continuous. Test with the gadget's own small blocks.

In the code: hosts/audio/rust/src/audio_host/usb.rs (Line::send, play_out, open_output, the starting skip), callback.rs (where send sits), core/control/rust/src/session/performance.rs (set_usb_output, usb-output-channel file).

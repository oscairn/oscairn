---
title: "USB audio from a computer is a second graph input port, played directly unless the Performance routes it (#438)"
author: Jacob
date: 2026-12-24
branch: opus-438-usb-audio
cost: { minutes: 33, tokens: 44545 }
id: l-4438e7e3
scope: repo
status: active
src: agent
touches:
  - hosts/audio/rust/src/audio_host/callback.rs
  - core/engine/rust/src/graph.rs
---

Decided: the direct path of a computer's USB audio is outside the graph, and stands aside when the plan playing routes the USB input port anywhere, muted or not. The plan records the routed input ports from the staged routes, because a route only fading out after an edit would otherwise count as heard. The host adds the direct sound after the block and fades it over 5 ms.

Ruled out: a wire from the USB port to the outputs in each Performance. It would be saved with the Performance, cut at every switch, and the direct path must not depend on a Performance.

Watch out: the engine starts and cuts an audio input's route at full level at a Performance switch, because what carries over a switch drops the graph input's routes. That is so for every device input; the USB code takes back the step on the main outputs itself, and only when the port changes hands. A resampler test proves nothing about clock drift if it tells the reader the drifted rate: the first one passed with the speed following switched off. The input must state its nominal rate and run at another.

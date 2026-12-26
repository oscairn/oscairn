---
title: "A controller with no profile is learned by the channel and number it sends, not by its port or a profile made for it"
author: Jacob
date: 2026-12-26
branch: opus-889-890-engine-ui
cost: { minutes: 1, tokens: 0 }
id: l-a79067a2
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/assignments.rs
  - core/control/rust/src/session/controller_input.rs
  - ui/src/play.rs
  - docs/rfcs/0011-performance-ui-and-editors.md
---

## Decided
- A control on a MIDI controller no profile describes is named by the channel and controller number it sends (#889). The port's name is left out on purpose: systems name the same port differently, and a Performance must play on another computer or keyboard. The cost: two such controllers sending the same number on the same channel are one control.
- Whether it is a knob or a button cannot be known from the messages, so what it plays decides: levels and parameters follow the position with pickup; a mute, a scene and Panic are switched once as the value passes the middle upward.
- Only an input with no profile at all has such controls. A profile's input sending a number its profile does not list still has none.
- In the code: `cc:CHANNEL:NUMBER`, `cc_name`, `handle_cc`, `AssignmentSource::ccs`.

## Tried and ruled out
- A generic profile built as the controls are moved: it is saved apart from the Performance, which would not play elsewhere without it, and its numbering depends on the order of the moves.
- Listing these controls from the Performance's assignments given to the resolver: the Panel screen pairs each control now with the same control among the defaults by place, and the defaults leave the Performance's assignments out, so the lists would differ in length. They are listed from the Session's own assignments for both.

## Watch out
- Endless encoders that send steps read as positions here; they need a profile. So do controls sending notes, pitch bend or pressure.
- The message still reaches the parts as well: learning CC 1 moves the target and the vibrato.
- The recorded transcripts' error texts were edited by hand for the new name; there is no C++ left to record them from.

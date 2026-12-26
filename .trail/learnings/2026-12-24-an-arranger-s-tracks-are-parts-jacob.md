---
title: "An arranger's tracks are parts that take their notes from its part, picked by note port or channel in the zones; its status is read-only parameters, with no ne…"
author: Jacob
date: 2026-12-24
branch: opus-848-arranger-host
cost: { minutes: 111, tokens: 211172 }
id: l-a2dda21b
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/route.rs
  - core/control/rust/src/session/parts.rs
  - core/control/rust/src/session/performance/sounds.rs
---

## Decided
- A part plays another part's plugins when its input names that part. Its zones pick the plugin's note ports (a 16-bit mask) and MIDI channels. Once a zone names ports, what passes plays on the instrument's first note port, so a one-port instrument can sit on any track.
- Several Sounds go into several parts in one request and one commit: every Sound is read first, then all parts change together, and a failure puts every part back. It is one undo step.
- What an arranger plays now (chord, section, the fill waiting) is read-only stepped parameters sent from process(). The host already passed those to clients through a fixed queue and params.changed, at most 60 times a second, with params.text for the words. Nothing was added for it but a guide and a test.
- A part removed leaves the parts that played from it with no input, never the keyboard: an accompaniment part must not start playing the right hand.

## Tried and ruled out
- A new Oscairn CLAP extension for multi-part output or for status text: standard note ports, channels and parameters carry all of it, and a third-party arranger then needs nothing of ours.
- A status string feed per plugin: values with value_to_text are already rate-limited and need no allocation on the audio thread. A picture of many numbers is a data feed instead.

## Watch out
- With port zones, each of a plugin's ports keeps its own sustain pedal in the route, or one track's pedal-up lets go of another's notes on the shared first port.
- A note or pedal let in from a port the instrument lacks must still be released after the zones change; the route remembers the source port for that.
- Removing the rollback in the group load is caught only by the test that fills the memory budget between two Sounds.
- The schema test of the guide's examples is skipped where Python has no jsonschema (a Mac without it); Linux CI has it.

In the code: core/engine/rust/src/route.rs (Zone::from_ports, keep_pedal, let_in), core/control/rust/src/session/parts.rs (PartInput::part, note_senders, drives), core/control/rust/src/session/performance/sounds.rs (load_sounds), core/control/rust/tests/arranger.rs, docs/developing/arrangers.md.

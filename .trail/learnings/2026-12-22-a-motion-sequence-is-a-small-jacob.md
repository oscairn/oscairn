---
title: "A motion sequence is a small plugin per lane, not a track in the arpeggiator; its rules as measured"
author: Jacob
date: 2026-12-22
branch: opus-564-motion-sequences
cost: { minutes: 73, tokens: 950421 }
id: l-b22bd580
scope: repo
status: active
src: agent
touches:
  - core/control/CMakeLists.txt
  - core/control/tests/motion.cpp
  - docs/plugin-porting.md
  - docs/rfcs/0002-param-target.md
  - docs/rfcs/0032-arpeggiator.md
  - docs/roadmap.md
  - hosts/standalone/CMakeLists.txt
  - plugins/CMakeLists.txt
  - plugins/README.md
  - plugins/motion-sequencer/.gitignore
---

## Decided
A motion sequence lane is one instance of its own plugin (Motion Sequencer), sending one SET lane. A sequence for several
parameters is that lane as a control's source; switches are controls on the lanes' Switch; other sequences are scenes.
The control tree, scenes and the free-running beat already did the rest, so the host needed only table curves below a
control a lane drives.
Rules measured offline at 120 BPM on the reference: Grid 60, 80, 120, 160, 240, 320, 480 ticks of 480 a beat; free speed is
8 x speed / 127 steps a second, whatever Grid and Multiply say; smoothness is a one-pole filter (time constant about 0.02 s
at 24, 0.058 at 48, 0.107 at 63, 0.159 at 80, 0.178 from 104 up); a start is not smoothed; delay and fade count steps with
sync on; a velocity outside the limits puts the lane at rest; Loop Start counts only after the first pass.

## Tried and ruled out
Lanes as value events in the arpeggiator's phrases (RFC 0032's first idea): 16 steps of a value and a curve need no phrases.

## Watch out
- A relative target adds its point less 0.5: "from 0 to 0.1 on top" is start 0.5, end 0.6. The first host test had 0 to 0.1
  and read half a range low.
- Part levels, mutes, sends and morphs under a lane follow only the knob (#812); aim at a gain in the part's chain.
- The beat event is fixed point: a wait for a beat and the test that it came must use the same tolerance, or a restart
  lands a sample late at some block sizes.
- Table curves on a control's target were refused under a lane before #564; both Sessions had the refusal.

In the code: plugins/motion-sequencer/src/lib.rs, core/control/tests/motion.cpp (control-motion), flattenControls in
core/control/src/parts.cpp.

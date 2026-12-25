---
title: "An envelope follower is an effect with a lane, its value is the level in decibels as measured, and it cannot move the sound it follows"
author: Jacob
date: 2026-12-25
branch: opus-16-motion-seq-env
cost: { minutes: 10, tokens: 5587 }
id: l-15aef88b
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/control_source.rs
---

## Decided
The delivery form for both missing control sources of #16 is the param-target lane that already existed (RFC 0002), so no new host
path and no new RFC: motion sequences came with #564, and the envelope follower is an effect that passes its sound unchanged and
sends one SET lane. An effect rather than a sink, so it can sit in a chain without a wire of its own.
Measured on the reference: the value is the level in decibels, 96 dB for the whole range, 0 at -76 dB; one pole on the rectified
sound with separate attack and release time constants; Gain only shifts it; the channels add; it is taken after the part's volume
and pan.

## Tried and ruled out
- A linear value (level 1 is 1): 24 dB of Gain moved the recorded value by a quarter of the range at every level.
- A peak hold smoothed by the attack: 3.7 dB off at the shortest Release, where the one pole is within 1 dB.
- Copying the reference's 10 ms steps and its 10 to 20 ms of delay: artifacts of its control rate, not of the sound.

## Watch out
- A follower whose lane moves its own part's instrument, which the reference allows, is a loop in one block and is refused. It needs a
  lane that is a fixed time late whatever the block size, not one block late.
- Ours is before the part's fader, the reference's after it: the converter must add the fader's decibels to Gain.
- Plain `cargo test` skips the host test: it needs the plugin fixtures ctest names.

In the code: plugins/envelope-follower/src/lib.rs, a_follower_moves_one_sound_with_another in core/control/rust/tests/control_source.rs.

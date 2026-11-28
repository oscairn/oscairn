---
title: "Fade out waited for the clock, not the audio: a late callback cut the held note at the instance take-over (issue 350)"
author: Jacob
date: 2026-11-28
branch: flaky-350
cost: { minutes: 240, tokens: 26220963 }
id: l-a391e1d4
scope: repo
status: active
src: agent
touches:
  - "core/control/src/performance.cpp#Session::fadeOut"
  - core/control/tests/performance_switch.cpp
---

Cause: Session::fadeOut set the release gain to 0 and then slept two blocks of wall time (2*maxFrames/sampleRate, 5.3 ms) before open() took the faded instances over. An audio callback held up longer than that (a loaded CI machine, 1 ms Live thread in the test) had rendered the fade only to some 5 % when the instances went, so the output stepped from the note's level times that gain to 0: control-performance-switch-steps, -workers and -hosts 'faded out, not cut: ~19000 samples between, a step of 0.0115' (the step is the last audible value, level times gain, not the note's waveform: the fixture's note is a constant). Reproduced by stalling the test's audio thread 30 ms once the output first fell under 0.0115: step 0.01033 at the first block after the stall, before the fix; with the fix the same stall passes. Natural rate: 1 in ~40 to 200 under 36 to 100 busy loops, 0 in 600 after. Decided: fadeOut waits until the audio thread has rendered two more blocks (framesProcessed_), bounded by the fade's length for a device whose audio has stopped; the tests are unchanged. Ruled out: widening the 0.0105 bound or the sleep (the sleep is wall time whatever its length); calling it the chord's own beating (the fixture's note is constant, the step is exactly the cut). Watch out: any other place that sleeps a few blocks of wall time to mean 'the audio has heard it' has the same gap.

---
title: "The cost per note weights each block by its notes against the most live lately, rather than fitting a separate cost for being awake"
author: Jacob
date: 2026-12-26
branch: opus-930-budget-tail-skew
cost: { minutes: 3, tokens: 72052 }
id: l-d13eeb29
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/budget.rs
---

## Decided
Activity::observe scales the per-note rise and fall rates by notes / notes_lately, where notes_lately is a peak that drops by 0.995 per active block. With a block of N notes counting N times, the estimate becomes the ratio of summed time above rest to summed notes, so a tail's last one to three voices cannot raise it on their own (#930). A plugin that only ever plays one note gets weight 1 and is measured exactly as before.

## Tried and ruled out
Fitting the cost for being awake and the marginal cost per voice as two separate parameters: with a mono synth the two cannot be told apart, the fit needs four running sums in Activity, and voice_limit would also need a new term.

## Watch out
Activity is held at 160 bytes with asserted offsets (lib.rs layouts test). notes_lately sits in the padding after over_limit, and that was the last free slot before the AtomicU64 fields.

In the code: core/engine/rust/src/budget.rs Activity::observe, NOTES_LATELY_KEPT; test budget::tests::a_tail_does_not_raise_the_cost_per_note.

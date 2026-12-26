---
title: "Loading a Sound into a part lets the old chain ring out again, replacing the October decision that it cuts"
author: Jacob
date: 2026-12-25
branch: opus-48-sound-chain
cost: { minutes: 19, tokens: 445724 }
id: l-02d33c74
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/sound_chain.rs
---

## Decided
Issue 48 asks for chain transitions between Sounds as well as Performances without manual setup. That replaces the decision of 2026-10-31 (commit eb7d80984) that loading a Sound cuts. A replaced chain now rings out the way a changed Performance's plugins do: held notes and tails go on, it takes nothing new, and it goes by itself.

The old chain is retired before the new one is wired, so routes and gains are frozen from the state that was playing, and a load that fails later has to put it back.

An instance that undo or an audition still holds is neither kept warm for another Performance nor has its shared sound retired when it has rung out. Undo puts back that same instance, so its sound must still be there.

## Tried and ruled out
Dropping the node from the budget at once: while it rings out it still uses memory, so its bytes stay counted until it goes.

## Watch out
Undo and redo of a Sound load still cut the chain they take away. A ringing chain keeps the fader level of the moment of the change. Without room for both chains, earlier tails fade first, then the old chain, with a notice.

In the code: `Graph::retire`, `Session::retire_chain`, `fit_ringing`, `ring_out`, `remembered`; tests in `core/control/rust/tests/sound_chain.rs`.

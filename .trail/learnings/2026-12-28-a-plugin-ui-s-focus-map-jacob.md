---
title: "A plugin UI's focus map is the shell's: the shell keeps the cursor, the module only draws the ring, and Back held is never the module's"
author: Jacob
date: 2026-12-28
branch: opus-396-input-contract
cost: { minutes: 17, tokens: 120105 }
id: l-fa0ef0d1
scope: repo
status: active
src: agent
touches:
  - ui/src/focus.rs
  - docs/plugin-porting.md
  - docs/rfcs/0048-plugin-sdk.md
---

## Decided
- The focus handling lives in the ui crate (the shell), not core/package: it is runtime protocol, not a manifest rule, and package's errors read "not a usable Oscairn package".
- The shell owns the cursor and sends focus/activate/adjust/blur; a module never sees navigation keys, so a stalled or hostile module cannot trap a hardware user. Back held returns Generated before the map is even looked at.
- A refused map keeps the last good one; a map without the focused target moves the cursor to the target now at its index (clamped), or blurs on an empty map.
- `section` was added to the RFC's target (id, kind, position hint) so page-prev/next have something to jump between; targets without one form one section of their own.
- The first move or OK with no cursor lands on the first target (the last when going back), whatever the step count.

## Watch out
- Not wired yet: the shell does not run plugin UI modules until step 7 (#397), and the elements' rings need step 5 (#395). `Input` is the module's own enum, not nav::Action, so the lib exposes it without a private type in a public API; step 7 maps nav::Action to it.

In the code: ui/src/focus.rs (FocusMap::parse, Focus::declare, Focus::input, Out::message), limits MAX_TARGETS 256, MAX_ID 64, MAX_MESSAGE 64 KiB, MAX_ADJUST 64.

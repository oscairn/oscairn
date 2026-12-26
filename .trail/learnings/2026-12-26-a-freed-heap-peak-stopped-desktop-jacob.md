---
title: "A freed heap peak stopped desktop apps on macOS because the system's malloc keeps large freed blocks; the cache is turned off when an app starts, and the limit…"
author: Jacob
date: 2026-12-26
branch: opus-36-792-852-867-core
cost: { minutes: 97, tokens: 346181 }
id: l-eec1cdc1
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/item_choice.rs
  - core/control/rust/src/session/library.rs
  - core/control/rust/src/session/performance.rs
  - core/control/rust/tests/packages_uninstall.rs
  - core/control/tests/transcripts/item-picker.txt
  - core/control/tests/vectors/answers.txt
  - docs/control-protocol.md
  - docs/rfcs/0052-models-as-library-items.md
  - docs/rfcs/0022-apps-and-requests.md
---

## Decided
An app's memory limit on macOS still reads the physical footprint. What changed is that apps are started with malloc's cache of large freed blocks turned off, so freed memory leaves the footprint at once. It works for programs signed with the hardened runtime too, and children inherit it.

In the code: `MallocLargeCache=0` set in `ui/src/apps/host.rs` (spawn); test `a_freed_heap_peak_does_not_stop_an_app` in `ui/src/tests/apps_host.rs`.

## Tried and ruled out
Waiting longer than 3 s before stopping an app: the cached blocks were still counted 4 s after the free, with no sign of falling. Asking malloc to give memory back (`malloc_zone_pressure_relief`): it freed nothing. Turning off the small-block zone (`MallocNanoZone=0`): no difference.

## Watch out
Measured on macOS 27.2 only; the variable is not in malloc's manual page. A runtime with a heap of its own (a JavaScript engine, for one) is not helped. Very small blocks still leave some of a peak behind. Large allocations cost about 40 us more per MB, which matters in no app process so far, but would on an audio thread.

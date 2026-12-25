---
title: "A soak test counts the bytes the allocator has given out, not resident memory, and lets earlier Performances ring out as a player's pauses do"
author: Jacob
date: 2026-12-24
branch: opus-stage-soak-leaks
cost: { minutes: 1, tokens: 2215 }
id: l-e0fcfebd
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/soak.rs
---

## Decided
The long-gig soak test (hundreds of Performance and scene switches, issue 328) bounds the bytes the C library's allocator has given out and not got back, for the test process with its plugins. Resident memory is used only for worker processes, which cannot be asked from outside, with a wide bound. Every tenth switch is followed by quiet until the Performances before have rung out.

## Tried and ruled out
- Bounding resident memory of the engine process: on macOS it rose from about 105 to 169 MiB over 900 switches while the allocated bytes stayed flat (2.4 to 6.3 MiB, by which Performance was open). Freed pages stay with the allocator. A bound tight enough to see a leak fails without one.
- Switching with only two blocks between switches: a few milliseconds of audio let nothing ring out, so every earlier Performance's plugins pile up (964 plugins and 1.4 GiB after 250 switches). That is the test's timing, not a fault: ring-out lets a plugin go after 3 s of silence, 30 s, or 2 min with a note held, and the budget cuts sooner on a device.
- Reading the Rust heap's slow rise (about 94 bytes a switch, in doubling steps) as a leak: it is the change history filling to its capacity.
- macOS heap, vmmap and leaks on the test process from an unattended session: they hung or ran past ten minutes. Calling the allocator's own statistics from the test answered in one run.

## Watch out
- Compare with the same Performance open before and after: the bytes held differ by megabytes between Performances.
- To prove such a test fails, a planted `std::mem::forget(vec![..])` is removed by the optimizer in a release build and the test passes all the same. `std::hint::black_box(Box::leak(..))` stays.
- Worker hosts' resident memory rose from 48 to 166 MiB over 1500 switches and slowed down. Whether that is the same allocator effect was not shown, and no device was measured (issue 876).

In the code: core/control/rust/tests/soak.rs (`in_use`: malloc_zone_statistics on macOS, mallinfo2 on Linux with glibc; `ring_out`; GROWTH, WORKERS_GROWTH).

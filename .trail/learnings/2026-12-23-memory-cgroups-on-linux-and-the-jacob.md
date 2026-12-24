---
title: "Memory cgroups on Linux and the memory floor test: parents' memory.min, two subtrees, QEMU"
author: Jacob
date: 2026-12-23
branch: opus-178-180-cgroups
cost: { minutes: 1, tokens: 5614 }
id: l-097a32d6
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker_host/mod.rs
  - core/control/src/budget.cpp
---

## Decided
- The image makes two cgroup subtrees, `oscairn-audio` and `oscairn`, not RFC 0025's one: an isolated cpuset partition holds every process below it, so the shell and apps cannot sit beside the engine.
- The PSI trigger is always on `/proc/pressure/memory`: the engine's own subtree would never show an app's stall.
- `memory.min` on the engine's cgroup is its resident memory only. Committed memory in workers is charged to their cgroups, and adding it would protect page cache of sample files instead.

## Tried and ruled out
- `memory.min` on an app's cgroup alone: with the parents left at 0 a reclaim took 48 of its 64 MiB; with them at `max`, none.
- Scaling the floor test to 4 GiB by adding plugins: 35 workers under QEMU's emulation missed deadlines for half a second and the save was refused, at 128 and 1024 frames. Seven larger ones pass.
- Reading the out-of-memory scores after the flood of file pages: in QEMU its pressure had already made the engine let the opportunistic workers go, as designed.

## Watch out
- One connection for a whole test that launches apps: the engine lets go of a closed connection's apps after 3 s.
- `virtio-blk-device` disks on `-M virt` are numbered from the last one declared: the root must be declared last to be `/dev/vda`.
- With `OSCAIRN_CGROUP` set, control-plugin-failures and control-worker-sound-memory fail on main too (c818b65c5), with the worker's connection closed or lost.

In the code: `order_memory` in core/engine/rust/src/worker_host/mod.rs, `Session::orderMemory` in core/control/src/budget.cpp, hosts/engine/tests/memory_floor.py.

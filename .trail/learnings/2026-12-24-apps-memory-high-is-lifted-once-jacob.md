---
title: "Apps' memory.high is lifted once it is passed; swap for apps means counting swap with their memory"
author: Jacob
date: 2026-12-24
branch: opus-178-zram-cgroups
cost: { minutes: 1, tokens: 3578 }
id: l-d6fe939b
scope: repo
status: active
src: agent
touches:
  - ui/src/apps/host.rs
  - core/control/rust/src/session/budget.rs
  - os/buildroot/board/common/session/usr/libexec/oscairn-session
  - os/scripts/boot-test.py
---

## Decided
- An app's memory.high starts at its reservation only to make the kernel count its first growth past it (`high` in memory.events, which the engine polls); the UI then sets it to max. Left there, the kernel stalls the app up to 2 s at a time while it uses what its maximum allows, and those stalls count as memory pressure, so the engine would let go of everything it prepared ahead.
- Once apps may swap, a resident set alone no longer shows an app past its maximum: the kernel moves the excess to swap instead. So the apps host counts VmSwap with VmRSS, as macOS's footprint counts compressed memory.
- The session puts itself in a cgroup without swap before it turns zram on, since cgroup v2 cannot forbid swap for processes in the root cgroup and the compositor stays where the session is.

## Tried and ruled out
- Polling the engine's own subtree for `high`: on an image the apps are in another subtree (the audio cores' partition holds the first), so the engine is told theirs in OSCAIRN_APPS_CGROUP.

## Watch out
- An app's reservation is its memory.min, which is never reclaimed when the system is short: zram then takes only what an app holds past its reservation, less than RFC 0025's "a background app costs less than its reservation" suggests.
- Docker Desktop's kernel has swap and memory cgroups but no zram: only a built image shows the session's part.
- A full Mac disk turns Docker's own file system read-only, for every container; look at the free space before copying an image build's volume (17 GB).

In the code: `tripped` and `cgroup` in ui/src/apps/host.rs, `poll_apps_growth` in core/control/rust/src/session/budget.rs, `compressed_swap` in oscairn-session.

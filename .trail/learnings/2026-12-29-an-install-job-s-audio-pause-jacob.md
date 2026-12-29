---
title: "An install job's audio pause is counted: the job and its thread each hold one, so a thread that ends, fails or panics lets the audio play without a poll"
author: Jacob
date: 2026-12-29
branch: opus-986-olib-install-modal
cost: { minutes: 10, tokens: 97776 }
id: l-6cded5c3
scope: repo
status: active
replaces: l-0582d039
src: agent
touches:
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/packages_install.rs
---

## Decided
- The install pause (#986) is a count on the session's shared state, not a flag: every block is silent while it is above zero. An install job holds one and its worker thread holds another, so the audio comes back when the thread ends or panics (its own drops) and the job's drops: on cancel, on the first `packages.job` after it ended, or at `service` once the thread is finished with nothing left to install (a panicked one is marked failed there).
- `packages.job` takes the job's pause into a local before it installs what was fetched, so a panic in the install still lets the audio go.
- A package that fails to go in is the step shown failed, so a failed install never shows 100%.
- The plan is still made from the repository indexes before anything is fetched; a fetch error before the plan fails the plan step.

## Tried and ruled out
- Reusing the reactivation pause (`PauseHold`): the install takes that pause while it swaps plugins, and its drop clears the flag mid-install.

## Watch out
- A thread that fetched everything (`unpacked`) but is never polled keeps the job's pause: only `packages.job` installs what it fetched, so a client that leaves then keeps the audio paused until the next job or the session ends.
- The control test repositories write no `requires.packages` in their index, so a test plan names only the archive's direct needs.

In the code: core/control/rust/src/session.rs (`InstallPause`, `install_pauses`), core/control/rust/src/session/packages_install.rs (`reap_package_work`, `package_job`, `cancel_package_job`).

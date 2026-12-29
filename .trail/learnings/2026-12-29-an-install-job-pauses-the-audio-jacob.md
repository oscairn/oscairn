---
title: "An install job pauses the audio with its own flag, not the reactivation pause, and its plan comes from the repository indexes before anything is fetched"
author: Jacob
date: 2026-12-29
branch: opus-986-olib-install-modal
cost: { minutes: 52, tokens: 355533 }
id: l-0582d039
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session.rs
  - ui/slint/install.slint
  - core/control/rust/src/session/packages_install.rs
  - ui/src/shell/library_glue.rs
  - ui/src/library/jobs.rs
---

## Decided
- A package install job (#986) holds the audio paused with its own flag in the session's shared state. Every block is silent while it is set; held notes are let go when it starts. It is dropped when `packages.job` first sees the job ended, when a cancel ends it, or when the job is replaced or the session ends.
- The plan (the steps the modal shows) is made from the repository indexes before any package is fetched. An archive's job now reads every enabled repository it may take a package from first, then plans, then fetches.
- A package that a fetched manifest names beyond its index entry joins the plan as it is fetched, after the last step begun. One planned but never fetched is dropped when fetching ends, and the plan's count follows both.

## Tried and ruled out
- Reusing the reactivation pause (`PauseHold`): the install itself takes that pause while it swaps plugins, and its drop clears the flag, so the audio would come back in the middle of the install.

## Watch out
- The control test repositories write no `requires.packages` in their index, so a test plan there names only the archive's direct needs. The rest are added as they are fetched. `a_plan_walks_the_index_in_fetch_order` tests the index walk on its own.
- In the UI's Library fake, `job_polls` holds every job running, the Catalog's listing included. Set it high only right before the install, or each listing polls that many times (one test took 120 s that way).
- The Settings app's Available page installs through the same job, so the audio pauses there too, but that page draws no modal.

In the code: core/control/rust/src/session.rs (`InstallPause`, `install_paused`), core/control/rust/src/session/packages_install.rs (`plan_begins`, `planned`, `step_begins`, `plan_needs`, `fetch_needs`), ui/src/shell/library_glue.rs (`show_install`, `install_act`), ui/slint/install.slint.

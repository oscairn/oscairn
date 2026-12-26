---
title: "Merging the branches of December 26: the plugin page's Morph and Assign share one menu, a cc control switches a bypass or the transport, and a follower may mov…"
author: Jacob
date: 2026-12-26
branch: batch-1225c
cost: { minutes: 111, tokens: 295414 }
id: l-92dd26f8
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/control_source.rs
  - docs/rfcs/0002-param-target.md
  - plugins/README.md
  - core/package/rust/tests/bundle.rs
  - ui/src/tests/settings_shell.rs
  - hosts/common/rust/tests/profile_cases.rs
  - ui/src/params.rs
  - core/control/rust/src/session/controller_input.rs
  - core/control/rust/src/session/audition.rs
---

## Decided
- The plugin page's bar has Morph (#497) and Assign (#64) side by side, and one menu slot serves both: `ready_menu` holds whichever was pressed last and `chosen` sends a choice to Assign while `assigning` names controls, else to the morph. Opening the Morph menu clears `assigning`. Two menu fields and two `take_menu`s would have needed the shell to know which one opened.
- A control change from a controller no profile describes (#889) switches a bypass and the transport as it switches a mute: on and off as the value passes the middle. Taken as a position, the transport would never play, since a position never reaches a button's target.
- A save during an audition that writes the open Performance's files (#888) also carries the graph saved for the edited marks (#531) past the stop, or the marks would compare with files that no longer hold it.
- The test from #16 that refused a follower moving the sound it follows was removed with the docs saying so: #890 allows that, 512 samples late, and tests it itself.

## Watch out
- A test written before a rename in another branch merges cleanly and fails: the update tool's JSON test (#219) still moved `data-folder`, which #220 renamed `userdata`. Only the ctest run showed it.
- Settings tests that open a page by its index shift whenever a page is added (Update, #219).
- `shared_costs` measured a ratio of 2.5 once while another worktree compiled, and passed on the next run.

In the code: `ui/src/params.rs` (`BarTool`, `chosen`, `assign`), `core/control/rust/src/session/controller_input.rs` (`handle_cc`), `core/control/rust/src/session/audition.rs` (`saved_in_audition`), `core/package/rust/tests/bundle.rs`, `ui/src/tests/settings_shell.rs`.

---
title: "Merging the branches of December 25: an assigned bypass has one kind, the tempo keeps its own popup, and a set of Sounds rings out after its one commit"
author: Jacob
date: 2026-12-25
branch: batch-1225b
cost: { minutes: 55, tokens: 611295 }
id: l-9f7ccea9
scope: repo
status: active
src: agent
touches:
  - core/CMakeLists.txt
  - core/control/CMakeLists.txt
  - core/control/rust/src/rpc.rs
  - core/control/rust/src/session.rs
  - core/control/rust/src/session/assignments.rs
  - core/control/rust/src/session/parts.rs
  - core/control/rust/src/session/performance.rs
  - core/control/rust/src/session/performance/import.rs
  - core/control/rust/src/session/performance/load.rs
  - core/control/rust/src/session/performance/sounds.rs
---

## Decided
- A control that switches a box off has one kind, `bypass`. Two branches made the same thing under two names (`bypass` for physical controls, `enabled` for footswitches on a group). `bypass` stayed because it already had Learn, the menu and the protocol text. So a panel lamp lit means bypassed, and a switch that does not latch bypasses while held.
- The tempo in the top bar opens the tempo popup, as on main; the clock and the meters open quick settings. Quick settings' tempo row opens the same popup instead of a text entry of its own. The bar's cursor stops at the tempo, then at quick settings, last. Up out of a list still lands on the last action.
- Several Sounds loaded together are one commit, and what no longer fits beside them fades after that commit, counted from the tails that rang before the first of them.
- A block that replaces one of a group takes its place in the group.

In the code: `AssignmentKind::Bypass`, `Shell::tempo_stop` and `bar_stops`, `Session::load_sounds_into` with `fit_ringing`, `blocks.rs` `place_block`, `chain/boxes.rs` `choose_switch`.

## Tried and ruled out
- Keeping both kinds and translating between them: each has the opposite sense, and every client would have to know both.
- Leaving the ring-out check inside the merge of one Sound: it was right while that merge committed itself, but with several Sounds in one commit it ran on an edit not yet playing. The merge had no text conflict there.
- Rewriting only the old kinds when a footswitch is moved: a footswitch that played a send or the transport lost it.

## Watch out
- The earlier learning on groups of plugins still says `enabled`; the kind is `bypass`.
- A tool that asks for the last stop of the bar's cursor now gets quick settings, not the tempo.
- A test that picks a row from a screen's model sees only the rows the view fits; the plugin's action menu is now 14 rows, so the walk uses a taller screen.
- A tempo changed by a control assigned to Play or Stop has to tell Ableton Link too (`tell_link`), as the transport request does.

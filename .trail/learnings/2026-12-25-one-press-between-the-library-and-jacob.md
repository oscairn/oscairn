---
title: "One press between the Library and the Performance is a device's button in its panel map, not an icon or a setting; MENU opens the open apps"
author: Jacob
date: 2026-12-25
branch: opus-275-269-274-ui-nav
cost: { minutes: 31, tokens: 350321 }
id: l-e849f166
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/controller_input.rs
  - docs/control-protocol.md
  - docs/fantom-0.md
  - docs/rust-ui.md
  - core/control/rust/tests/controller_input.rs
  - devices/roland-fantom0/panels/fantom-07.json
  - devices/roland-fantom0/rust/src/lib.rs
  - devices/roland-fantom0/rust/tests/map.rs
  - devices/roland-fantom0/rust/tests/panel.rs
  - devices/roland-fantom0/rust/tests/panel_holder.rs
---

## Decided
- The way between the Library and the Performance app is one toggling button: to the Library from any screen, and from it back to the screen the Performance app was left on. Which button is the device's, in its panel map; there is no setting for it.
- On the FANTOM that button is SINGLE TONE: its own job there is choosing a sound, and it did nothing in Oscairn. MENU opens the app switcher. Both were chosen by the agent so the work could be finished, not by the owner, who had been asked on the issues and had not answered: either is easy to move.
- MENU is counted by the engine as TEMPO is, because it is a key of the system and not on the panel's bus, so a panel map cannot give it an action.

## Tried and ruled out
- An icon of its own in the top bar: at the FANTOM's scale one more folds the Setlist's Play into More. By touch the switcher's icon and its first row do it in two taps.

## Watch out
- A finger put down in the few pixels between two rows did nothing in every dialog. A test that starts a drag from each pixel over one row and its gap finds this; tests that start from chosen rows do not.
- A dialog's panel is narrower than the screen at the keyboard's scale: a test that presses at a fixed place can land beside it and close it.
- The C++ panel map reader's recorded answers name only the actions it knew; the test puts the new name into its refusal.

In the code: `navigate` action `library` in docs/panel-map.schema.json, `switch_library` in ui/src/shell/switcher_glue.rs, `function_button` in core/control/rust/src/session/controller_input.rs, `DragGap` in ui/slint/part.slint, `dead_places` in ui/src/tests/scroll.rs.

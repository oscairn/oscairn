---
title: "Quick access opens a slot by its number in the bank, from numbered buttons or typed, and the slot numbers shown start again in each bank"
author: Jacob
date: 2026-12-23
branch: opus-21-bank-recall
cost: { minutes: 9, tokens: 28084 }
id: l-82b62b6f
scope: repo
status: active
src: agent
touches:
  - ui/src/shell.rs
  - ui/src/nav.rs
  - devices/roland-fantom0/panels/fantom-07.json
---

## Decided
- A Performance is called up by bank and number in the open setlist only. A device's numbered buttons open a slot of the bank shown at once; BANK makes the next number a bank's, which shows it and opens nothing. Without such buttons the number is typed and confirmed. This follows the suggested defaults of the quick access proposal; the owner had not picked a layer when it was built.
- The slot numbers on the Setlist start again in each bank. They used to count through the whole setlist, so button 1 would have opened a slot labeled 13.
- Away from the Setlist and Play the engine is asked for unsaved edits before a slot opens, because the UI's own edited mark can lag behind a parameter change and an accidental press would lose the edits.

## Tried and ruled out
- A Go to button in the Setlist's top bar: at the keyboard's scale the fourth button no longer fits and the bar collapses Play, Edit and Manage into the More menu. It is in Manage's Slots menu instead.

## Watch out
- Bank Select and Program Change were left out: the issue does not ask for them and RFC 0012 wants a mapping per setlist.
- Nothing tells the order of buttons pressed between two reads of the panel's totals; BANK is taken first.

In the code: `ui/src/setlist/recall.rs`, `App::recall` in `ui/src/shell.rs`, `Totals::take_recalls` in `ui/src/nav.rs`, `navigate` actions `number` and `bank` in `devices/roland-fantom0/panels/fantom-07.json`.

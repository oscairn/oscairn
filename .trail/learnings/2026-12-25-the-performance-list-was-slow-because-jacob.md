---
title: The Performance list was slow because every opening loaded every bundled plugin again; a waiting knob now counts as moved
author: Jacob
date: 2026-12-25
branch: opus-895-897-perf-list-takeover
cost: { minutes: 25, tokens: 30296 }
id: l-b2d4558b
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/session/controller_input.rs
  - core/control/rust/tests/controller_input.rs
  - core/control/tests/transcripts/controller_channels.txt
  - core/control/tests/transcripts/controllers.txt
  - docs/control-protocol.md
  - docs/rust-ui.md
  - ui/slint/popup.slint
  - ui/src/shell.rs
  - ui/src/tests/popup.rs
  - core/control/rust/src/session.rs
---

## Decided
Opening the list did two slow things for each item every time: it loaded every bundled plugin to read its IDs for each node whose plugin is not in the store, and it read and hashed the item's whole saved state to say whether it fits the device. What is read of an item is now kept in memory while the item's content hash, taken at the last rescan, is the same. A bundled plugin's IDs are kept until its file is written again.

A knob that has not reached its target's value yet counts in the engine's "control moved last" and move count, so the screen can show the popup from the knob's first move. It still counts as having played nothing, so list navigation with the dial is unchanged.

## Tried and ruled out
Keeping the finished answer ("does not fit") for each item: it depends on the measured costs, the budget and the recorder's memory, which change while playing. Only what comes from the files is kept.

Finding a knob's move in the UI from the waiting position alone: an entry also appears when a scene or a screen edit moves the value off a knob nobody touched, and the popup would come up by itself.

## Watch out
A file changed inside an item's folder is seen by the list only after a rescan. The first list after a start still hashes every item's state. The rescan itself also hashes every file of every item, on purpose, at each save.

In the code: SavedItem in session/budget.rs keeps only the document members named in its READ list; a new reader of a saved document there must add its member's name.

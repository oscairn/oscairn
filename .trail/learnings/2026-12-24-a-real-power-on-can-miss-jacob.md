---
title: "A real power-on can miss the panel's start word, so a cold start sends it again on a fixed schedule; a cold value of 0 is still cold"
author: Jacob
date: 2026-12-24
branch: opus-841-cold-panel
cost: { minutes: 10, tokens: 147043 }
id: l-9b4bb770
scope: repo
status: active
src: agent
touches:
  - devices/roland-fantom0/rust/src/lib.rs
  - devices/roland-fantom0/rust/src/link_reader.rs
  - devices/roland-fantom0/rust/tests/reader.rs
  - devices/roland-fantom0/src/BmcLink.cpp
  - devices/roland-fantom0/src/BmcLink.h
  - devices/roland-fantom0/tests/bmc_link_reader_oracle.cpp
  - devices/roland-fantom0/tests/bmc_link_test.cpp
  - docs/fantom-0.md
---

## Decided
After a real power-on the panel may still be starting when the engine opens the link, and misses the one start word sent there; a soft reboot keeps the panel powered, so it never showed the fault. A cold start now sends the word again a few times on a fixed schedule from the reader's own loop. Only an unset cold variable means a warm start: its value is a word from the unit's own adjustment file, and 0 is a possible word.

In the code: bmcPanelStartWaits (BmcLink.h) and PANEL_START_WAITS (rust/src/lib.rs), 1, 3 and 6 s after the open; OSCAIRN_BMC_COLD, set by oscairn-fantom-start --cold from KY019.ADJ.

## Watch out
Not yet tried on the instrument across a power-on (issue 841): whether 6 s is long enough, and whether the repeated word resets lamps already lit, are not known. A soft reboot does not test this.

A test that sends the link reader one key and nothing after it hears nothing: the parser takes its place only once it sees the next frame's header. Send a status frame after the key.

---
title: "README pictures of the app come from the Rust UI's own tests, not from screen captures"
author: Jacob
date: 2026-12-22
branch: opus-readme-docs
cost: { minutes: 20, tokens: 380692 }
id: l-ff515b7b
scope: repo
status: active
src: agent
touches:
  - README.md
  - docs/README.md
  - docs/control-protocol.md
  - docs/design-language.md
  - docs/fantom-0.md
  - docs/getting-started.md
  - docs/images/desktop/home.png
  - docs/images/desktop/mixer.png
---

## Decided
The public README's pictures of the app are the ones the Rust UI's tests render headless from example data, and the README says so. They can be made again after any UI change without opening a window, an audio device or anyone's real library.

In the code: `cd ui && cargo test --locked -- pictures` writes `ui/target/screens/`; the README uses `chrome-desktop-dark-{home,mixer,routing}.png`, re-encoded with `sips -s format png` (the tests write them uncompressed, 2.7 MB each) into `docs/images/desktop/`.

## Tried and ruled out
- The Play and Parts pictures: their example data shows another maker's controller name ("KeyLab"), against the owner's naming rule (#40).
- The Library pictures: their rows hold deliberately overlong test names and descriptions, which read badly in public.

## Watch out
- The CPU and RAM meters are empty in these pictures, as the fake engine reports none.
- The published SSH installer for the FANTOM takes Roland 1.08 only until RolandRevEng#3 merges; do not write that 1.50 is supported before then.

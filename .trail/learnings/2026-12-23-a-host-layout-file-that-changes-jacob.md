---
title: "A host layout file that changes is kept as it was for the recorded layout vectors, not re-recorded"
author: Jacob
date: 2026-12-23
branch: batch-1222f
cost: { minutes: 1, tokens: 1748 }
id: l-a0231637
scope: repo
status: active
src: agent
touches:
  - core/control/tests/vectors/part-layout.json
  - core/control/tests/files_vectors.cpp
  - core/control/rust/tests/files_vectors.rs
  - core/control/rust/tests/layout_check.rs
  - core/control/tests/layout_check.cpp
  - ui/layouts/part.json
---

## Decided
The recorded layout cases read a frozen copy of the PART page's layout file, from when the drawings were recorded, because the UI reader that made the drawings was deleted and a changed file can never be drawn by it again. The live file is checked by the layout check instead, in both control layers.

## Tried and ruled out
- Recording the C++ answers again for the changed file: the case count and the old drawings no longer line up, and the comparison with the old reader is lost.

## Watch out
- A new field on the layout model makes hundreds of cases "draw otherwise" until its empty form is stripped before comparing.
- A UI change to the layout format can pass every UI test while the control layer's tests fail: run both.
- The Rust layout check lists the PART page's parameter IDs by hand, as the C++ one does. New IDs go into both.

In the code: core/control/tests/vectors/part-layout.json, core/control/tests/files_vectors.cpp, core/control/rust/tests/files_vectors.rs (layouts_drawn), core/control/rust/tests/layout_check.rs, core/control/tests/layout_check.cpp, ui/layouts/part.json. Run: ctest -R 'control-files-vectors|control-rust'.

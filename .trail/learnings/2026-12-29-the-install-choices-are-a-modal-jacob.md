---
title: "The install choices are a modal the Library holds beside its page, not a page of their own, so the list stays drawn under them"
author: Jacob
date: 2026-12-29
branch: opus-990-preinstall-screen
cost: { minutes: 35, tokens: 363468 }
id: l-4517bd69
scope: repo
status: active
src: agent
touches:
  - ui/LIBRARY-APP.md
  - ui/slint/install.slint
  - ui/slint/shell.slint
  - ui/src/library/install.rs
  - ui/src/library/libraries.rs
  - ui/src/library/mod.rs
  - ui/src/shell.rs
  - ui/src/tests/library.rs
  - ui/src/tests/library_install.rs
  - ui/src/tests/library_shell.rs
---

## Decided
The choices before an archive installs (#990) are held in a field of the Library screen next to its page mode, not as a page mode. A page mode replaces the list, so the list could not be drawn behind the modal. With the choices in a field, the mode goes back to the list as soon as the file is chosen. While the field is set, the Library's own act() sends every dial, key and knob action to the modal, so tests that drive the screen directly get the same routing as the shell.

## Tried and ruled out
Keeping the choices as a page mode and drawing the modal over it: the layer behind the modal showed the old rows of choices, not the list.

## Watch out
Cancel must still return to the screen that opened the Library (the Setlist's Import...). That return now happens in the modal's Cancel path (for_asker), not in back().
Fixture names in Library tests must be on the invented-names list, or a guard test fails.

In the code: ui/src/library/mod.rs `preinstall`, `preinstall_act`, `preinstall_did`; ui/src/tests/library.rs `INVENTED`, `stops`, `press_choice`.

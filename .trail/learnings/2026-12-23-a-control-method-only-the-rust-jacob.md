---
title: A control method only the Rust engine has stays out of hello but goes in both grant tables; a missing plugin is offered only on proof
author: Jacob
date: 2026-12-23
branch: opus-55-89-pkg-ux
cost: { minutes: 83, tokens: 1232082 }
id: l-37af4467
scope: repo
status: active
src: agent
touches:
  - docs/rfcs/0031-package-repository-and-distribution.md
  - docs/rust-ui.md
  - ui/LIBRARY-APP.md
  - ui/src/library/actions.rs
  - ui/src/library/catalog_flow.rs
  - ui/src/library/missing.rs
  - ui/src/library/mod.rs
  - ui/src/parts.rs
  - ui/src/settings_available.rs
  - ui/src/shell.rs
---

## Decided
packages.lookup (#89) and library.install's choice of plugins (#55) were built in the Rust engine only, as the C++ one is to be deleted. A method the C++ engine lacks is not listed in hello's capabilities, because recorded transcripts compare that reply between the two engines. Its permission does go in both engines' grant tables: two tests, one in the engine and one in the UI, compare those entry for entry, and the C++ engine still answers "Method not found". The UI shows that answer as a plain line.

A missing plugin is offered only when its publisher signed a copy already installed here, or when the Performance's lock holds a digest for this platform, which the install then checks before any part is downloaded. Anything else with the same ID is named but not offered, because a plugin ID proves nothing about who made it.

In the code: core/control/rust/src/session/packages_lookup.rs, packages_install.rs `check_locked`, rpc.rs GRANTS and HELLO, core/control/src/json_rpc.cpp appGrants, ui/src/library/missing.rs.

## Tried and ruled out
Exempting the method in the Rust grants test: the UI has a second copy of the same comparison, so each would need its own exception.

## Watch out
In the UI's shell tests, a notification sent to the shell without a pump after it leaves every later reply one behind, and the last one is never read: the screen looks stuck on its first request. On the Parts screen the shell asks for meters without end, so a helper that serves until the shell is quiet never returns unless it leaves those out.
In the code: ui/src/tests/library_shell.rs `Shelf::serve`, ui/src/tests/library_missing.rs.

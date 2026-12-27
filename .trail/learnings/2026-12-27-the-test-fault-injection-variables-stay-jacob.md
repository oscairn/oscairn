---
title: "The test fault-injection variables stay in release builds, because CTest drives the shipped binary with them"
author: Jacob
date: 2026-12-27
branch: opus-971a-core-p2
cost: { minutes: 14, tokens: 180559 }
id: l-5c6eba97
scope: repo
status: active
src: agent
touches:
  - core/control/CMakeLists.txt
  - core/control/tests/app_install.py
---

## Decided
OSCAIRN_INSTALL_FAULT, OSCAIRN_MOVE_CRASH_AT, OSCAIRN_MOVE_PAUSE_AT and OSCAIRN_EXPORT_DELAY_MS are not gated behind a cfg or a Cargo feature (#971). Whoever sets a process's environment can already run code in it, so gating gains little.

## Tried and ruled out
Gating with #[cfg(test)]: the integration tests in core/control/rust/tests build the library without cfg(test), so they would lose these variables. Gating with a test-only Cargo feature: CTest's Python tests (control-app-install, control-package-parts) drive the release oscairn-json-rpc that the oscairn_control_rust CMake target builds, which is the same target the Buildroot device build uses. Turning the feature on for CTest would ship it to devices too.

## Watch out
Gating these for real needs a separate test build of oscairn-json-rpc for CTest, so the device binary is built without them.

In the code: core/control/CMakeLists.txt (oscairn_control_rust, json_rpc_rust), core/control/tests/app_install.py, package_parts.py.

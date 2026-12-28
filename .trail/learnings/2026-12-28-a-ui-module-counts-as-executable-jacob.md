---
title: "A UI module counts as executable by its file header, because packages keep no file modes, and its build signature does not cover it yet"
author: Jacob
date: 2026-12-28
branch: opus-399-ui-module-pkg
cost: { minutes: 24, tokens: 253474 }
id: l-45caa27f
scope: repo
status: active
src: agent
touches:
  - core/control/rust/src/bin/oscairn-plugin-check.rs
  - core/control/rust/tests/plugin_check.rs
  - core/package/rust/src/bin/oscairn-sign.rs
  - core/package/rust/src/listing.rs
  - core/package/rust/src/manifest.rs
  - core/package/rust/src/read.rs
  - core/package/rust/src/tests.rs
  - core/package/rust/src/ui.rs
  - core/package/rust/tests/sign_tool.rs
  - docs/package.schema.json
---

## Decided
A plugin's UI module (RFC 0048) travels inside the build part of its platform, under ui/<platform>/, the way Layouts/ does, so the bundle digest and the build signatures stay as they are. "Executable" means the file header says it is a program (ELF ET_EXEC or ET_DYN, Mach-O MH_EXECUTE, a fat file judged by its first slice, or a Windows PE). Format 4 packages keep no file modes, so a staged module never has its exec bit, and a mode check would fail every good package.

## Watch out
The build signature (oscairn-sign build) covers the bundle only. Only the part listing and the package signature cover the UI module. RFC 0048 §6 wants it "signed with the build, covered by the same digest". Doing that changes the build digest, and installers recompute that digest from the installed bundle alone, so it is left for later. The install keeps the bundle and Layouts/ only and leaves ui/ behind; step 7 (#397) has to keep it and set the exec bit.

In the code: core/package/rust/src/ui.rs module_problems and program; listing.rs bundle_digest skips ui/; read.rs check_part refuses a build part without its declared module.

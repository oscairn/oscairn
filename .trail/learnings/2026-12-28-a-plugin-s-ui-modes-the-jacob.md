---
title: "A plugin's UI modes: the generated editor is the default unless the manifest says prefer custom, and the first listed mode that fits wins"
author: Jacob
date: 2026-12-28
branch: opus-393-ui-modes
cost: { minutes: 10, tokens: 157285 }
id: l-9d143b56
scope: repo
status: active
src: agent
touches:
  - core/package/rust/src/bin/oscairn-sign.rs
  - core/package/rust/src/lib.rs
  - core/package/rust/src/manifest.rs
  - core/package/rust/src/tests.rs
  - core/package/rust/src/ui.rs
  - core/package/rust/src/write.rs
  - docs/package.schema.json
  - docs/plugin-porting.md
  - docs/rfcs/0048-plugin-sdk.md
  - docs/rfcs/0050-packages-with-multiple-part-types.md
---

## Decided
- `prefer` absent means the generated editor opens first: RFC 0048 says the generated editor is never removed and a plugin "may prefer" its own UI, so preferring it is opt-in.
- The pick follows the manifest's order of modes, not their size (RFC: "the first mode whose min fits"); authors list the larger mode first.
- The view toggle turns the plugin's preference around rather than meaning "show generated": with prefer generated, the toggle opens the custom UI under the same size rule.
- Modes and modules come together or not at all; a plugin with neither has only the generated editor (Why::NoUi), so old manifests read unchanged.
- The pick is a pure function in the package crate, not in control: control never knows the surface size, the shell does.

## Watch out
- Step 3 is only half built: the install does not yet keep the `ui` block beside the build, the plugins RPC does not report it, and the shell does not call the pick. oscairn-sign writes `ui: None`; declaring UI modules in packaging is #399.

In the code: core/package/rust/src/ui.rs (Ui::parse, Ui::pick, Why::line), manifest.rs plugin(), write.rs ui_json.

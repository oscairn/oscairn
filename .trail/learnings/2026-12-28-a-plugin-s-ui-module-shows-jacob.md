---
title: "A plugin's UI module shows in another host as a floating child process over a line wire, not Slint inside the plugin"
author: Jacob
date: 2026-12-28
branch: opus-400-elements-gui
cost: { minutes: 34, tokens: 321011 }
id: l-5b961627
scope: repo
status: active
src: agent
touches:
  - sdk/rust/oscairn-plugin/tests/module.rs
  - sdk/rust/oscairn-plugin/src/gui.rs
  - sdk/elements/src/link.rs
---

## Decided
In an exported plugin (DAW, clap-wrapper standalone) the SDK's editor for an elements UI module runs the module's own program with --stdio as a separate process, floating only, and talks a small line wire over its stdin/stdout. That keeps the SDK free of Slint and its license and of new dependencies (no serde_json), avoids Slint's one-platform-per-process and AppKit's main-thread rules inside a DAW, and reuses the runner the device shell starts. Editor edits reach the host as the plugin's own CLAP gesture and value events, drained from per-parameter atomic flags at each block start and at flush.

## Tried and ruled out
Coalescing gestures to only "held now": a quick click (begin, set, end between two blocks) then reached the host with no gesture at all; a sticky "began" flag fixed it (the module test caught it).

## Watch out
Writing to a pipe whose reader died raises SIGPIPE in the DAW's process (its disposition is the DAW's, not Rust's). The editor keeps its own read end of the module's stdin pipe open so a write never signals, and the threads that touch the pipes touch nothing of the plugin, because a hostile module's children can keep pipes open forever.
Running `cargo fmt --all` in sdk/rust or sdk/elements also rewrites path dependencies (core, the vendored clap-sys) and unrelated code in the touched files: the tree is not rustfmt-clean with this toolchain. Do not run it.
Not done: embedding the module's window in the host's, UI channels and the theme over the wire, a real DAW run, clap-wrapper's standalone with a floating-only editor.

In the code: sdk/rust/oscairn-plugin/src/gui.rs (Edits, Controls, Module, respond), ffi.rs (process/params_flush call Edits::tell; on_main_thread reports a closed window), tests/module.rs (harness = false; the test binary is the fake module); sdk/elements/src/link.rs (Link::lines, read_lines) and lib.rs (--stdio).

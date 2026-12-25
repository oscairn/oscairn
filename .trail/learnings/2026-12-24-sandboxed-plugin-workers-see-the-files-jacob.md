---
title: "Sandboxed plugin workers see the files that were there when they started, and close the hidden part of the home folder"
author: Jacob
date: 2026-12-24
branch: opus-648-worker-sandbox
cost: { minutes: 95, tokens: 514419 }
id: l-fab62805
scope: repo
status: active
src: agent
touches:
  - core/clap-host/rust/src/isolated.rs
  - core/clap-host/rust/src/sandbox.rs
  - core/engine/rust/src/worker_host/node.rs
  - core/engine/rust/src/worker_host/transcript.rs
  - core/engine/tests/worker_transcripts.py
  - docs/developer-guide.md
  - core/clap-host/README.md
  - core/clap-host/rust/src/lib.rs
  - core/control/rust/tests/sleep_common/mod.rs
  - core/control/rust/tests/worker_rest_diff.rs
---

## Decided
- A plugin worker and the scan helper limit themselves on Linux, before any plugin code runs and while they have one thread: Landlock applies to the calling thread and the ones it starts later, so a limit set after the plugin loads would miss threads.
- The view is an allow list of reading nearly everything a normal user can, with the engine's data, other workers' folders and the hidden entries of the home folder closed. Writing is limited to the worker's own folder.
- A kernel without Landlock or the filter gets a line on standard error and runs without that part; any other failure refuses the worker. The FANTOM's kernel is one without Landlock, so there the separate user is what protects.
- The engine lends a plugin its state by copying it into a folder of the worker's, on every Linux engine, not only a root one.

- A plugin that a worker already running cannot open is tried once more in a new worker: a shared worker cannot see a plugin in a folder made since it started.

## Tried and ruled out
- Opening only the plugin's own bundle: plugins read content folders, fonts, graphics drivers and system libraries in places no list of ours would cover.
- Hiding a folder under one that is open: Landlock only adds rights, so everything around a closed folder must be opened entry by entry. An entry made in such a folder after the start is therefore closed to a running worker.
- A test probe that uses PTRACE_TRACEME to see the call refused: where it is allowed, the traced thread never goes away and the test hangs. The filter program is run by a small interpreter in the test instead.

## Watch out
- A test fixture that writes a log or a counter outside the worker's folder now fails quietly: the file just does not appear. Name its folder in the variable below.
- A refusal test can pass because the container or Landlock refused, not the filter. Break each rule on purpose and see its test fail.
- Copying a changed tree over a built one with the files' own times leaves old test programs in place, and they look like the new code's results. Copy by content and set the time to now.
- Recorded worker transcripts name the folder the engine asked for, not the lent copy, or every run would differ.

In the code: core/clap-host/rust/src/sandbox.rs, `sandbox` and `sandbox_helper` in isolated.rs, `lending` in the worker host, OSCAIRN_PLUGIN_WRITES (`:` between folders).

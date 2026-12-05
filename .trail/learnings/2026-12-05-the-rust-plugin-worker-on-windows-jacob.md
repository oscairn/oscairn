---
title: "The Rust plugin worker on Windows, and the hostile test workers in Rust (#23 stage 2, second part)"
author: Jacob
date: 2026-12-05
branch: rust-worker-windows
cost: { minutes: 7464, tokens: 44547745 }
id: l-25766a11
scope: repo
status: active
src: agent
touches:
  - core/engine/rust/src/worker/sys_windows.rs
  - core/engine/rust/src/worker/hostile.rs
  - core/CMakeLists.txt
---

Decided: Windows gets its own file, worker/sys_windows.rs, picked by #[path] in worker/mod.rs, with the same function names as sys.rs; sys.rs gained only what Windows needs passed through (an Event argument on wait_shared and wake, receive_event and close_event, on_crash, prepare, engine_socket), which are no-ops or trivial on POSIX. Splitting sys.rs into common and POSIX parts was dropped: a much bigger diff for a few shared lines. The hostile test workers (size-hostile, hostile report, stalling) are a const generic parameter H on audio() and render() with one exported entry each (oscairn_size_hostile_worker_main and so on), and rust_worker_main.c built with OSCAIRN_WORKER_ENTRY. Ruled out: cargo features (the staticlib is one LTO object; building it four times costs minutes per build) and a runtime flag (the shipped worker would carry the test code and a branch on the audio path). Unreferenced entries are dropped by -dead_strip, --gc-sections and MSVC's /OPT:REF. Watch out: (1) the transcript block in core/CMakeLists.txt is now a function, oscairn_worker_transcripts(), called both where a build without OSCAIRN_POSIX_HOST returns (Windows) and at the end; only worker-host and worker-service exist on Windows, so recorded tests are filtered with if(TEST). (2) steady_ns on Windows must be MSVC's steady_clock (QPC: count/freq*1e9 + count%freq*1e9/freq), since the engine compares wokeAt and doneAt with its own clock. (3) Signal numbers are MSVC's (SIGABRT 22), since the engine reads the crashed word with its own headers. (4) The size-hostile test (worker-host) passes with the plain worker too, so it proves only that the engine survives the lies; voice-extension-hostile and worker-miss do fail with the plain worker, so they really exercise the hostile behavior. (5) The replay's state paths are made relative with Path::components (a Windows path's drive), as the recorder's relative_path does.

---
title: "The plugin worker in Rust and its transcript replay (#23 stage 2, first part)"
author: Jacob
date: 2026-12-05
branch: worktree-agent-aa5e19cd01938478a
cost: { minutes: 7408, tokens: 44555004 }
id: l-bf5cba06
scope: repo
status: active
src: agent
touches:
  - core/plugin-host/src/WorkerHost.cpp
  - core/CMakeLists.txt
---

Decided: the worker process is Rust in core/engine/rust/src/worker (mod.rs: control loop, audio thread, render, mix, guard, crash handler; sys.rs: the OS calls declared by hand, no libc crate vendored; wire.rs: framing, op codes taken from the worker_shared.h bindings). It lives in the engine-core crate because that crate already has the bindgen layout of oscairn_worker_shared (atomics as AtomicU32/U64), and the Rust WorkerHost will sit beside it. It calls the Rust CLAP host directly through oscairn_clap_host::Instance (clap-host/rust/src/instance.rs: ClapHost's behavior, C++ exceptions as Failure kinds; save/loadSnapshot ported from PluginHost, %.17g as precise()). Only main is C (plugin-host/src/rust_worker_main.c): the staticlib is one LTO object, so a Rust main would clash with every other program's. OSCAIRN_RUST_WORKER=ON makes it oscairn-plugin-worker (the C++ one becomes -cpp). Differential: OSCAIRN_WORKER_TRANSCRIPT=ON compiles a recorder into WorkerHost.cpp (never in a normal build: it locks and writes on the audio thread) and worker-replay (cargo test worker::replay) replays every transcript against both workers in lockstep. Watch out: (1) transcripts must mark answers apart from requests ('A' vs 'S'): a worker that asks less than the recorded one (a LoadState whose folder is gone) otherwise takes the next answer, whose first byte 1 is also Op::Init, and hangs in receiveDescriptor. (2) Folders loaded from are copied beside the transcript (FILE.d) at record time; tests delete them. (3) The recorder must use the engine's own sizes (inChannels_, capacity_): the size-hostile worker overwrites the block's, and reading through them was a SIGBUS in the test process. (4) Rust's thread::Builder ignores pthread_setattr_default_np, so the audio thread's 512 KiB stack (threadStack) is set explicitly. (5) Structs a reply carries whole (effect resources, sound context info) have tail padding that is whatever the stack held: macOS CI showed the C++ and Rust bytes differing there, so the Rust worker zeroes it and the replay ignores it. (6) Blocks both workers leave undone compare equal. A ramp off by one in mix() was caught by the replay (2 transcripts differed), so the comparison is not blind.

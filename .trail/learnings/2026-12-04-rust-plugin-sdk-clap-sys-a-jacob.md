---
title: "Rust plugin SDK: clap-sys, a const table, and a non-blocking lock"
author: Jacob
date: 2026-12-04
branch: worktree-agent-a36a8683709e9c5cb
cost: { minutes: 6403, tokens: 42677135 }
id: l-952d1040
scope: repo
status: active
src: agent
---

decided: sdk/rust's oscairn-plugin binds CLAP through the clap-sys 0.5.0 and oscairn-clap-sys the Rust host vendors (core/clap-host/rust/vendor), in its own cargo workspace and lock, so the build stays offline with no new crate; the parameter table is a const [Param] with const builder fns instead of RFC 0048's derive macro, because a proc-macro needs syn/quote/proc-macro2, none of which are vendored for core. clack was not evaluated. The plugin object sits behind an AtomicBool in ffi.rs's Instance: the audio thread only try_locks (a block that finds it held is output as silence), the main thread spins with yield_now, so state save/load during a DAW's processing is sound without the audio thread ever waiting; Oscairn's host never contends. watch out: oscairn-plugin-check's 'changes the signal' fails an effect whose defaults pass the input unchanged, so the example gain defaults to -6 dB, not 0. Layouts/ is checked per build folder against every plugin in it, so each example is its own cdylib in its own folder rather than two plugins in one binary. ruled out: testing through the host crate from cargo alone: oscairn-clap-host calls C++ kick_clap_* symbols (Bridge.cpp) that only the CMake link provides, so the host-level test is oscairn-plugin-check in ctest.

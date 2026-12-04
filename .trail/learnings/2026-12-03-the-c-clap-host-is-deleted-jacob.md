---
title: The C++ CLAP host is deleted; what remains and how to change the host now
author: Jacob
date: 2026-12-03
branch: cpp-host-delete
cost: { minutes: 400, tokens: 2536832 }
id: l-12dbad76
scope: repo
status: active
replaces: l-83a7d2a4
src: agent
touches:
  - core/clap-host/rust/src/lib.rs
  - core/plugin-host/src/kick_clap.cpp
  - core/plugin-host/include/kick_clap/Host.h
  - core/engine/tests/clap_host_rust.cpp
---

## Decided
kick::clap::Host (Host.cpp), Internal.h, clap_host_cpp.cpp, clap-host-c, the live clap-host-rust comparisons, OSCAIRN_CLAP_HOST and the cpp-reference CI jobs are gone (owner approved 2026-12-03, #23 stage 1). Discovery, the event types' code, the process's hardware and activation observer are the Rust host's (discovery.rs, isolated.rs, event.rs, services.rs); C++ callers use kick_clap/Host.h and Discovery.h, now in core/plugin-host/include, over rust_clap_* (plugin-host/src/kick_clap.cpp, built as kick_clap_host: a C++ face, no host of its own). The tests that built kick::clap::Host (kick-clap-host, host-policy, sequencer-*, midi-clock, delay-glide, hardware-plugin, handoff-bench, kick-clap-bench) load through oscairn::loadPlugin. kick-clap-scan and kick-clap-bench stay thin C++ CLIs (tools/clap-host) over the Rust host: discovery, isolation and the plugin all run in Rust, and their CLI, output and the crash/hang tests are unchanged. A change to the host is a change to host.rs alone. clap-host-rust-replay and clap-host-rust-null-importance-replay hold it to the C++ host's recordings (Darwin-arm64 recorded here, Linux-x86_64 and Linux-aarch64 by a one-off CI job, all from the C++ host at 8b39eeea's code); a deliberate change records the Rust host's (clap-host-vectors) and the diff is reviewed.

## Watch out
A target with no vectors (Windows, Intel macOS) skips the replay (exit 77). The plugin editor windows and a worker's window event loop (runWindowEvents) are Rust (window.rs: Cocoa through the Objective-C runtime's C calls, objc_msgSend cast per signature; NSRect returns need objc_msgSend_stret on x86_64), so no vendored objc crate was added; a staticlib does not carry #[link], so CMake links AppKit and -lobjc on macOS. Linux and Windows have no embedded windows (as before): plugins float their own. isolated.rs's runs are POSIX only; on Windows run_isolated says so (NoLaunch), as Discovery.cpp did. Only the test fixtures are C++ in core/clap-host. The 62 rust_clap_* host exports all serve ClapHost (plugin_host.cpp); they go when the worker and WorkerHost are Rust (#23 stage 2).

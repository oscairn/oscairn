---
title: The step sequencer is Rust on the CLAP bindings and held to recorded answers of the C++ it replaced
author: Jacob
date: 2026-12-24
branch: opus-441-rust-stepseq
cost: { minutes: 1, tokens: 3890 }
id: l-3f7f62c8
scope: repo
status: active
src: agent
touches:
  - plugins/CMakeLists.txt
  - core/engine/tests/sequencer_ids.h
---

## Decided
- The step sequencer stays in this repository (the owner's decision) and is Rust on every system the app builds for, the device and Windows included. It is the first built-in plugin whose C++ is gone; the others still have both.
- It uses the SDK's CLAP bindings, not the SDK's plugin trait. The trait applies every event of a block whatever the host refuses, and always offers saved state; the C++ ended a block at a refused note and tried again in the next, and saved nothing but its parameters. Offering state would change every saved Performance and its transcripts.
- The C++ is kept as recorded answers: everything the plugin says of itself as text, and 600 seeded runs as hashes of every output byte.
- The version stays 0.2.0 although the binary changed, because the control transcripts name it and were to pass unchanged. Moving it means recording them again.
## Tried and ruled out
- Recording from the C++ as the Mac's compiler builds it by default: it fuses a multiply and an add, Rust does not, and two of 600 runs with bar lengths that are not whole binary fractions (4/3, 5/6) differed. The recording is of a build without fusing; with ordinary time signatures both builds agree.
- Random runs alone did not notice a missing rounding allowance in the bar launch: a request exactly at a bar's start whose fixed-point beat is just past it had to be made on purpose.
## Watch out
- Events are written into zeroed memory field by field, so their padding is zero as the C++ left it: a host copies whole events to workers and transcripts.
- Under a machine load of 75 the engine pump test's 25 ms limit fails now and then with either plugin; it loads no plugin at all.
In the code: plugins/step-sequencer/rust (src/params.rs, src/lib.rs, tests/vectors.rs, tests/vectors.txt), plugins/CMakeLists.txt, core/engine/tests/sequencer_ids.h. OSCAIRN_SEQUENCER_RECORD=<plugin.clap> cargo test --release --test vectors records.

---
title: "A UI channel's latest value is a triple buffer, not a seqlock, because a busy writer starved the seqlock's reader"
author: Jacob
date: 2026-12-28
branch: opus-394-ui-channel
cost: { minutes: 47, tokens: 475592 }
id: l-e3e18f48
scope: repo
status: active
src: agent
touches:
  - core/clap-ext/include/oscairn-clap/ui-channel.h
  - core/clap-host/rust/src/ui_channel.rs
  - core/control/rust/tests/ui_channel.rs
  - core/clap-host/rust/vendor/README.md
---

## Decided
- oscairn.ui-channel's `latest` channels (meters, scopes) are a triple buffer: the audio thread fills its own slot and swaps it with the published one; the reader swaps the published one for its own. Neither side waits, retries or locks, and no message is torn. It costs 3 times the channel's max_size, which the header's room limit counts.
- A plugin in a worker is read over the worker's control socket with the 50 ms wait widget feeds use, not through the audio shared memory: the reader is the worker's control thread, never its audio thread, so a slow or flooding UI cannot reach a block.
- Messages to the plugin always go to its main thread (`receive`), never as events in a block.

## Tried and ruled out
- A seqlock with 8 immediate retries for the latest slot. Under a writer that never pauses (a test thread writing 4 KiB frames in a loop), the reader got 0 frames of 6,580 in 300 ms: every copy overlapped a write. An audio thread pauses between blocks, but small blocks with big frames come close, and the triple buffer has no such case.

## Watch out
- Pacing the test writer with a sleep hid a removed seqlock check: tearing needs overlap. The flood test writes without a pause and fails 3 of 3 when the writer stops taking back the published slot.
- The bindings for ui-channel.h were generated with oscairn-clap's build script in Docker against this repository's headers and spliced in; oscairn-clap itself does not have the header yet.

In the code: core/clap-host/rust/src/ui_channel.rs (Channels::write, Channels::read, a_flooded_latest_channel_is_never_torn), core/control/rust/tests/ui_channel.rs, core/clap-host/rust/vendor/README.md.

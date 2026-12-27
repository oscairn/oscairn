---
title: "Widget data feeds in the Rust SDK go through the main-thread object, and the plugin check asks the plugin for each named feed"
author: Jacob
date: 2026-12-27
branch: opus-626-widget-data-sdk
cost: { minutes: 13, tokens: 169593 }
id: l-40b6418d
scope: repo
status: active
src: agent
touches:
  - sdk/rust/oscairn-plugin/tests/widget_data.rs
  - sdk/rust/oscairn-plugin/src/ffi.rs
  - core/control/rust/src/bin/oscairn-plugin-check.rs
  - core/control/rust/tests/plugin_check.rs
---

## Decided
The Rust SDK's feeds are a static list on the plugin (`FEEDS`), and reads are answered by the `MainThread` object, not `&mut self`: the host may read a feed beside a block, and a `&mut self` read would have to wait for the block. The crate cuts the slice to the host's buffer and the feed's length, and clamps what the plugin says it wrote, so a plugin that over-reports cannot make the host read past its buffer. A name longer than 63 bytes is left out, not cut, since a cut name could equal another feed's.

The plugin check asks the loaded plugin for each named feed with the existing `widget_feed(name, None)` instead of a new "list the feed names" call: the engine's plugin type dispatches to CLAP and LV2 alike, and a new accessor would need an LV2 twin.

## Tried and ruled out
Wiring live positions (the `Along` part of step 6): the UI channel of RFC 0048 (#394) does not exist anywhere yet, no header and no host code, so there is nothing to carry them.

## Watch out
The plugin check test for feeds skips itself unless OSCAIRN_TEST_MEMORY points at the built C++ stepped fixture (kick-clap-fixture-normal); build that target before trusting a pass.

In the code: sdk/rust/oscairn-plugin/src/ffi.rs (feed_count, feed_info, feed_read), sdk/rust/oscairn-plugin/tests/widget_data.rs, core/control/rust/src/bin/oscairn-plugin-check.rs (collect_feeds, layout_check), core/control/rust/tests/plugin_check.rs (the "feed" case).

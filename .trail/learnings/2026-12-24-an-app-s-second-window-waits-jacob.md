---
title: "An app's second window waits behind the UI, and frame requests past a limit are answered, not dropped"
author: Jacob
date: 2026-12-24
branch: opus-856-857-ui-fixes
cost: { minutes: 34, tokens: 496984 }
id: l-4e98c4ad
scope: repo
status: active
src: agent
touches:
  - devices/roland-fantom0/panels/fantom-07.json
  - devices/roland-fantom0/rust/tests/map.rs
  - devices/roland-fantom0/rust/tests/panel_reader.rs
  - devices/roland-fantom0/rust/tests/recorded/fantom-07.json
  - docs/fantom-0.md
  - docs/panel-map.schema.json
  - docs/rust-ui.md
  - ui/src/compositor.rs
  - ui/src/tests.rs
  - ui/src/tests/compositor.rs
---

## Decided
An app comes to the front by itself only with its first window's first picture, or over a window of its own. Later ones wait as a tile on Home, because an app that closed and opened its window again could otherwise take the screen from the UI whenever it liked.
Requests for a next frame past the limit are answered at once, oldest first.

## Tried and ruled out
Letting go of the extra requests without an answer: each keeps its protocol object in the compositor's memory until the client leaves, so the limit would bound nothing.

## Watch out
A surface that is no window (a pointer picture, say) is never drawn, so its requests pile up as well and need the same limit.
The compositor cannot tell an app that connects again from a new one, nor that the person asked for an app to open; both need the UI to say which app it opened.
In the code: ui/compositor/src/server.rs (may_come, over). The compositor builds and tests on Linux only; from a Mac, in a container.

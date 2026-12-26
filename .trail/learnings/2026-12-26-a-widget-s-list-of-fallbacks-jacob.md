---
title: "A widget's list of fallbacks does not take the widget's place, and a drawn widget hides them whatever another tab shows"
author: Jacob
date: 2026-12-26
branch: opus-914-widget-fallback-list
cost: { minutes: 29, tokens: 178666 }
id: l-35782a31
scope: repo
status: active
src: agent
touches:
  - core/layout/rust/src/lib.rs
  - ui/src/params.rs
  - ui/Cargo.toml
---

## Decided
A widget's fallback may be a list. A single fallback without a place still takes the widget's place; an element of a list does not, because at one place they would cover each other. It is flowed like any element without a place, so authors give each one a place.
A heading inside the list ends with the list: the page's own heading goes on after the widget.
The check of what a drawn widget hides now looks at the shown tab alone. A parameter that another tab also shows used to keep its fallback control over the live widget, which is just what a page with a console tab and a plain controls tab has.

## Tried and ruled out
A better message for an empty list: the recorded layout vectors hold the old checker's words for an empty list, and those answers are not re-recorded.

## Watch out
Running the UI library tests with the filter "widgets" and no features does not run the widget runtime's tests: the runtime is behind a cargo feature, and its test module's name does not match that filter.
The docs test checks the schema only where the JSON Schema validator is installed; without it, it says so and passes.

In the code: `Drawn::leaf` and `Walk::widget` in core/layout/rust/src/lib.rs, `split_placed` in ui/src/params.rs. Runtime tests: `cargo test --manifest-path ui/Cargo.toml --lib --features widgets widget`.

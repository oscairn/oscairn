---
title: "Play's view and labels are saved without announcing a change, so a fake engine must not announce one either"
author: Jacob
date: 2026-12-23
branch: opus-359-513-ui-screens
cost: { minutes: 159, tokens: 1187607 }
id: l-b879b276
scope: repo
status: active
src: agent
touches:
  - docs/rfcs/0011-performance-ui-and-editors.md
  - docs/rfcs/0022-apps-and-requests.md
  - docs/rust-ui.md
  - ui/slint/play.slint
  - ui/src/apps/icon.rs
  - ui/src/apps/mod.rs
  - ui/src/knobs.rs
  - ui/src/main.rs
  - ui/src/panel.rs
  - ui/src/play.rs
---

## Decided
Setting what Play shows follows the convention of assignments: nothing is compiled, so no change notice is sent, and whoever made the edit reads it again. Another client sees it at the next commit.
In the code: `play.set` sends no `graph.changed`; `Request::Show` in `ui/src/play.rs` asks `play.get` once accepted.

## Tried and ruled out
A fake engine in the panel's tests that sent the notice after each edit. It hid a real fault: a change back to the strips made by touch left their meters asleep. Only a test against the real engine showed the assumption was wrong.

## Watch out
Tests against the real engine pass silently when its variable is not set (`OSCAIRN_ENGINE`): run with `--nocapture` and look for "skipped" before calling one passed.
Mutation runs: sessions share `/tmp`, so a script with a common name there can be another session's, and running it edits that session's worktree. Use a folder of the session's own. Files copied back with their old times leave a stale Slint build: touch them.

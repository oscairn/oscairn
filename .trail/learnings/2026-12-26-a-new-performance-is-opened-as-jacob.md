---
title: "A new Performance is opened as a fresh load of a document that is in no folder, and the Library asks its question whatever screen shows"
author: Jacob
date: 2026-12-26
branch: opus-921-new-performance-ui
cost: { minutes: 40, tokens: 517336 }
id: l-9d61156c
scope: repo
status: active
src: agent
touches:
  - ui/src/library/mod.rs
  - core/control/rust/src/rpc.rs
  - ui/src/library/open.rs
  - ui/src/library/actions.rs
---

## Decided
"New Performance" (#921), empty or from a Sound, goes through the same load as a saved Performance, so a failure changes nothing and what sounds rings out. Only the document differs: it is made in memory. It has no ID and no saved files, the next start opens the last saved one, and Reload fresh is refused.
It loads fresh: a Sound's folder says nothing of when it was written, so no open instance can be known to still hold its state. The learning against reading a Sound as a fresh load is about a part added to the open Performance, which may join a shared engine; here the whole Performance is replaced.
The question about unsaved changes belongs to the Library's opening chain, also when asked from Play, so there is one chain, one wait and one busy retry. Going to another screen counts as Cancel.
In the code: `new_performance` and `open_new` in sounds.rs, `State::new` in performance.rs, `Session::document` in load.rs, `not_answered` in ui/src/library/mod.rs.

## Tried and ruled out
Restoring the part's wires from the document, as a saved Performance's load does: a Sound has none to the input and the outputs, so the new part was silent. They come from building the parts.
Taking tempo, key, pads and master from the open Performance, as a Sound added as a part does: a new one starts at the defaults.

## Watch out
A question dropped by a change of screen must tell the screen that asked, or its opening stays pending and every later one only says it "opens next".
In UI tests with the panel's keys, sending empty totals makes the next press replay all earlier ones; use `Keys::serve`.

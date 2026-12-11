---
title: "JSON-RPC envelope: a key twice anywhere and a non-integer ID are Invalid Requests, in both control layers (#23)"
author: Jacob
date: 2026-12-11
branch: envelope-strict-ids
cost: { minutes: 9407, tokens: 52361574 }
id: l-a2c527d9
scope: repo
status: active
src: agent
touches:
  - core/control/src/json_rpc.cpp
  - core/control/rust/src/rpc.rs
  - docs/control-protocol.md
---

## Decided
Owner, 2026-12-11. A key given twice in any object of a request, at any depth and params included, makes that request invalid: -32600 with a null ID. In a batch, that element's answer is the error. Before, only the top-level envelope refused duplicates; params gave -32602 "Unknown or duplicate parameter field", and nested objects took the first key.

An ID is a string or an integer in signed 64 bits, echoed as written. A fraction, an exponent, an out-of-range value or null is -32600. Before, an ID of null, 1.5 or 30 digits was answered.

## Interpreted
-0 is accepted as an integer ID and echoed as "-0", since nothing is ever rewritten. An explicit "id": null is now Invalid Request; a notification omits id.

## Watch out
The leading-zero check in the ID rule was unreachable, because the parser refuses 01 first (a planted removal changed nothing), so it was deleted from both layers. json_protocol.txt's ID and duplicate-tempo cases were re-blessed to the new answers.

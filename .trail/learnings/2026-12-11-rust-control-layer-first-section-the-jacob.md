---
title: "Rust control layer, first section: the JSON-RPC envelope and its own JSON reader (RFC 0049 step 4, #23)"
author: Jacob
date: 2026-12-11
branch: control-rust-envelope
cost: { minutes: 9216, tokens: 52142865 }
id: l-551fda95
scope: repo
status: active
src: agent
touches:
  - core/control/CMakeLists.txt
---

Decided: the Rust control layer reads JSON with its own small parser (core/control/rust/src/json.rs), not serde_json as RFC 0049's Replacements section planned. The C++ keeps an object's members in order with duplicates and takes the first (detail::member), and echoes a request ID's number as written (1.50, -0, 1E400); serde_json's Value keeps the last duplicate and rewrites numbers. The parser mirrors jsonPreflight then sheredom's strict json_parse, quirk for quirk: a "-" at the very end of the text is a number (a message "-" is -32600 Invalid Request, not -32700), a high surrogate must be followed at once by \u and a low one.
OSCAIRN_CONTROL (cpp|rust, core/control/CMakeLists.txt) picks which driver control-replay runs: rust replays oscairn-replay-rust over control_rust_transcripts only, the list that grows with each section. Every build also runs control-replay-rust (C++ then Rust over that list, so the Rust is compared with the C++ too) and control-envelope-fuzz (20,000 mutated messages to both). The crate is excluded from engine-core-cargo and its tests compiled at build time, as oscairn-package's are.
Watch out: the first replay caught settings.keepTempo missing from the Rust grants table (the C++ table's last line had been cut off when copied). Planted mutations: the transcript caught 8 of 12; the 4 missed were equivalent (raw CR/LF in strings, which jsonPreflight refuses first; the explicit lone-low-surrogate check, which char::from_u32 makes; the number terminator check and the \u length check, which the container or the end fail anyway), so those checks were deleted. The fuzz alone misses the limits (batch 64, depth 32, 65,536 bytes, the lone "-"): the transcript holds those. A permitted method the Rust lacks answers -32601 where the C++ runs it, so transcripts for the Rust must only call methods the Rust has.

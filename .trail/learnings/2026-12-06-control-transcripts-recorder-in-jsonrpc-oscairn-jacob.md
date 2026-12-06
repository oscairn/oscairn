---
title: "Control transcripts: recorder in JsonRpc, oscairn-replay, replay.py compares (RFC 0049 step 3, #23)"
author: Jacob
date: 2026-12-06
branch: control-replay-harness
cost: { minutes: 8586, tokens: 45495641 }
id: l-f2949bc4
scope: repo
status: active
src: agent
touches:
  - core/control/src/json_rpc.cpp
  - core/control/tests/replay.cpp
  - core/control/tests/replay.py
  - core/control/tests/transcripts/protocol_basics.txt
---

Decided: the recorder lives in JsonRpc (OSCAIRN_TRANSCRIPT, opened at first use, one locked flushed line per event: 'N> request', 'N< response' or bare 'N<' for none, 'N! poll NOW' with the list on the next 'N<', 'N! restrict BITS'; client 1's N left out, numbers given in first-line order). Host lines (! fixture KEY PATH, ! session, ! startup, ! render BLOCKS FRAMES with '< {silent,hash}') are written by the host through transcript::mark, so the replay driver's output is made by the same recorder it is checked against. The comparison is one Python script (core/control/tests/replay.py), independent of both control layers, as worker_transcripts.py is for the worker host: the Rust control layer later needs only a driver that reads the same lines. Compared: event order, client and tag; requests and host lines as bytes; answers as parsed JSON (keys sorted, duplicates kept, numbers as Decimal so 1 == 1.0 and big IDs exact, true never 1); error.message dropped only on objects holding 'jsonrpc' (owner 2026-12-06: codes compared, wording may differ). Normalized: fixture paths (each as written, realpath'd, slashes both ways, JSON-escaped backslashes; longest first, or /var would eat /private/var); parameterRevision is clock-seeded (docs/control-protocol.md) so it is RENAMED, numbered by first appearance, keeping which revisions are equal; MASKED is empty until a field is shown to vary. Audio hashes only with two runs of one build (run's second --driver). Watch out: (1) transcripts are marked -text in .gitattributes, Windows runners check out CRLF otherwise and the driver no longer strips CR (a request's CR is input). (2) A planted -32001 to -32002 in json_rpc.cpp made control-replay fail at '$.error.code'; a reworded tempo message passed, as it must. (3) Live engine recordings carry no host lines yet: replaying those needs the engine to mark ticks, blocks and its data folder, and the injectable clock (step 3 item 2).

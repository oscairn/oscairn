---
title: "Protocol tests moved onto control transcripts: how a test is converted (RFC 0049 step 3, #23)"
author: Jacob
date: 2026-12-06
branch: control-transcripts-protocol
cost: { minutes: 8815, tokens: 45691513 }
id: l-5d981590
scope: repo
status: active
src: agent
touches:
  - core/control/tests/replay.py
  - core/control/tests/replay.cpp
  - core/control/tests/json_rpc.cpp
---

Decided: a test moves onto transcripts by running its own assertions against oscairn-replay - (live mode) with OSCAIRN_TRANSCRIPT set, then the transcript's input (requests and host lines, floods inside '! repeat N' ... '! end') is blessed and must compare equal to that live recording. json_rpc.py went this way (its 5,000 coalescing sets are '! repeat 50' over 100 lines, the 4,095 gestures and 128 note-offs one line each; 222 KB instead of 1.9 MB). json_rpc.cpp's pads, bigBudget, assignmentControls and rolandNextBoot were written as requests (controllers.set, parts.add, parts.insert, graph.commit in place of the Session calls; '! env'/'! unenv' for OSCAIRN_ROLAND_NEXT_BOOT, whose answers say whether the file is there) and their blessed answers read against the old assertions. bless now fills answers into the transcript as written (comments and repeats kept), refuses a repeat whose answers differ between rounds, and keeps an old answer equal but for a RENAMED (clock) value, so reblessing gives no churn. Watch out: (1) clients are numbered by their first line, so a transcript must use them in that order (pads.txt: client 1 is the restricted play|edit app because its '! restrict' comes first). (2) An empty request is recorded '>' with no space; '> ' differs as bytes. (3) A planted change can be invisible by design: letting harmony.set's root parse up to 12 still gave -32602, from the Session's own check with another message, and messages are not compared. Each moved case was shown to fail on a planted change in json_rpc.cpp: batch limit -32006 to -32600 (json_protocol), bytes() held to 32 bits (budget), pads.set allowed to play (pads), stack-with-part check removed (assignments), set:false not removing the file (roland_next_boot).

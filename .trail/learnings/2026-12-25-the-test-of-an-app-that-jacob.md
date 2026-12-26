---
title: The test of an app that floods the engine asks for a refused cheap request only when the app really sent more than its budget
author: Jacob
date: 2026-12-25
branch: batch-1225a
cost: { minutes: 16, tokens: 43929 }
id: l-53a73ea0
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/local_stream.rs
  - core/control/rust/src/local_socket.rs
---

## Decided
The budget refills in real time, 500 requests a second, so whether a cheap request is refused depends on how fast the machine sends them. Under ThreadSanitizer a round took so long that the app stayed within the budget, and the test failed though nothing was wrong. It now works out whether the app went over, and asks for a refusal only then. Refused saves, the disconnection and the calm app's answers are asked for on every machine.

In the code: `over` in `a_flooding_app_costs_only_itself`, core/control/rust/tests/local_stream.rs (#33). The refusal itself is tested without regard to speed in the budget unit test in core/control/rust/src/local_socket.rs.

## Tried and ruled out
Both by reading the code, not by running them:
- A clock that only the test moves: the server adds the real time since its last poll, so its clock would step back at the next one, and the flood's times are subtracted unsigned.
- Sending cheap requests in arrays, to be over the budget on any machine: the test's client sends single requests only.

## Watch out
- A pause of 2 ms before each request gives the slow runner's result on a fast Mac: 12 rounds, no cheap request refused. The changed test was not run under ThreadSanitizer here.

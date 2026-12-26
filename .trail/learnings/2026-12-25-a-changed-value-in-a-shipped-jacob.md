---
title: "A changed value in a shipped device profile fails tests in four places, also in a crate that never reads that value"
author: Jacob
date: 2026-12-25
branch: batch-1225a
cost: { minutes: 40, tokens: 223523 }
id: l-09a80104
scope: repo
status: active
src: agent
touches:
  - hosts/common/profiles/fantom-07.json
  - core/hardware/rust/tests/capabilities.rs
  - hosts/common/rust/tests/profile_differential.rs
  - hosts/engine/tests/profile_budget.py
  - ui/src/tests.rs
---

## Decided
A test that compares with the answers recorded from the deleted C++ keeps its records when a value in a shipped device profile changes: the test puts the old value back in the text before it asks. The records cannot be made again, as the C++ is gone.

In the code: `availableMemory` of `hosts/common/profiles/fantom-07.json` went from 200 to 100 (#901). Three tests in two crates read the shipped profiles against records: `built_in_profiles_match_cpp` and `the_session_is_set_up_as_in_cpp` in `hosts/common/rust/tests/profile_differential.rs`, and `the_shipped_profiles_match` in `core/hardware/rust/tests/capabilities.rs`. `ui/src/tests.rs` states the value too. The engine script test `hosts/engine/tests/profile_budget.py` has a `--record` mode, so its record follows the profile instead.

## Tried and ruled out
Running only the cargo tests of the crates that use the value: the script test runs in ctest alone, and the third test is in the hardware crate, whose reader does not even look at memory, but its records are found by the profile's whole text, so any change to the file fails it with "holds no answer to this question".

## Watch out
The hardware crate's tests run twice in ctest (hardware-capabilities-rust and engine-core-cargo), so one cause shows as two failures.

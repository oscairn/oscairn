---
title: "A sanitizer CI shard builds only what its tests start, and a missing test plugin makes tests skip silently"
author: Jacob
date: 2026-12-25
branch: opus-910-ci-shard-sanitizers
cost: { minutes: 19, tokens: 5963 }
id: l-ac28ee8c
scope: repo
status: active
src: agent
touches:
  - core/control/CMakeLists.txt
  - core/CMakeLists.txt
  - ".github/workflows/ci.yml"
  - tools/ci-ctest-shard.sh
---

## Decided
Each sanitizer shard builds for itself, but only the replay driver, the worker and the test plugins; the test programs are compiled by the test that runs them. In a four-core Linux container that build took 146 s, the whole build 426 s. Handing one build to all shards would put that build before every shard, and the cache has no room for more entries (9.8 of 10 GB used), so shards share one entry that one of them saves.

The engine core's tests get the same release variable as the control layer's: they share a target folder with a sanitizer, and the difference made cargo compile the plugin host, the engine core and the control layer again for the next test (about 100 s in the container).

In the code: oscairn_sanitizer_tests and control_rust_groups in core/control/CMakeLists.txt; OSCAIRN_RELEASE on engine-core-cargo in core/CMakeLists.txt.

## Tried and ruled out
Naming only the fixtures the tests' environment lists: two plugins are looked for beside another one, and a test that does not find them says so on captured output and passes. The existing dependency list did not cover them, as its check for the target runs before the target is defined.

Running the Windows tests from bash: its PATH has a link.exe before MSVC's. The script only plans there.

## Watch out
Run the control tests in a container as an ordinary user with unzip installed; as root several fail for that reason alone. RUST_TEST_NOCAPTURE=1 shows the skip messages of tests that pass.
ctest -N marks a disabled test after its name, which broke the shard check on the Windows list.
The shard times had not been seen on GitHub when this was saved.

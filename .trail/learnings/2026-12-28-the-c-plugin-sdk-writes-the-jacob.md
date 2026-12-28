---
title: "The C++ plugin SDK writes the Rust SDK's state bytes and needs nothing but headers the repository has"
author: Jacob
date: 2026-12-28
branch: opus-392-cpp-sdk
cost: { minutes: 27, tokens: 261023 }
id: l-e55e0cfa
scope: repo
status: active
src: agent
touches:
  - sdk/cpp/include/oscairn-sdk/plugin.hpp
  - sdk/cpp/examples/sine/sine.cpp
  - sdk/cpp/tests/sdk_test.cpp
  - sdk/cpp/README.md
---

## Decided
The C++ SDK (RFC 0048 step 2) is one header-only library on the CLAP headers and Oscairn's own extension headers. It does not use clap-helpers. That keeps it offline and adds no dependency, and it was never compared with clap-helpers. Its saved state is the Rust SDK's format byte for byte ("OSCS", format 1, version, values by id, body), so a plugin can move from one SDK to the other and keep its users' sounds. Voice budget, preset discovery and the voice order reuse the existing voice-budget-plugin.hpp and preset-discovery-plugin.hpp. Nothing was rewritten.

## Watch out
- An example effect whose default leaves the sound unchanged (a gain at 0 dB) fails oscairn-plugin-check's "changes the signal": the check renders the effect at its defaults against the dry input. The Rust gain example defaults to -6 dB for this reason, and the C++ README example does too.
- The guard that refuses a state whose value count is larger than its bytes could hold cannot be seen failing from outside. Without it the read still fails later, as damaged. The guard only stops the large up-front reserve.
- The SDK holds the plugin object behind one flag. The audio thread only tries it, so a block that arrives during a state or preset load comes out silent. This is the plugin's own lock. Loading does not move to another thread.

In the code: sdk/cpp/include/oscairn-sdk/plugin.hpp, sdk/cpp/tests/sdk_test.cpp, ctest sdk-cpp and control-plugin-check-cpp-instrument.

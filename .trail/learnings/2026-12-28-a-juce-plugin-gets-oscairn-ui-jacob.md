---
title: "A JUCE plugin gets oscairn.ui by wrapping clap-juce-extensions' entry, because the wrapper has no hook for extra plugin extensions"
author: Jacob
date: 2026-12-28
branch: opus-404-juce-adapter
cost: { minutes: 10, tokens: 163336 }
id: l-724ace44
scope: repo
status: active
src: agent
touches:
  - sdk/juce/include/oscairn-juce/oscairn-juce.h
  - sdk/juce/src/entry.cpp
  - sdk/juce/tests/juce_stubs.h
  - sdk/juce/tests/test.cpp
  - sdk/juce/oscairn-juce.cmake
---

## Decided
oscairn-juce renames the wrapper's `clap_entry` (a compile definition on clap-juce-wrapper.cpp only) and exports its own entry, whose factory patches each new plugin's `get_extension`, `activate` and `destroy` in place. The JUCE parameters are reached through each param info's cookie, which clap-juce-extensions documents as its `JUCEParameterVariant`. So the plugin's code stays unchanged; one CMake call is added.

## Tried and ruled out
- `clap_juce_audio_processor_capabilities::extensionGet`: it is the HOST's get_extension, not a way to add a plugin extension.
- Overriding `clap::helpers::Plugin::extension`: `ClapJuceWrapper` lives in the wrapper's .cpp and does not route unknown ids to the processor.
- A list widget for every discrete JUCE parameter: with the wrapper's default `CLAP_USE_JUCE_PARAMETER_RANGES OFF` choices are 0..1 in CLAP, so a list is only given when the CLAP range is the choices' indexes; ints are never lists.

## Watch out
- Draft 3 of oscairn.ui has a shorter hint struct: answering it with the draft 6 table would write past the host's struct.
- The adapter is tested only against stand-ins for JUCE (sdk/juce/tests/juce_stubs.h); no build against real JUCE yet.

In the code: sdk/juce/include/oscairn-juce/oscairn-juce.h (`attach`, `read`), sdk/juce/src/entry.cpp, sdk/juce/oscairn-juce.cmake (`oscairn_juce_clap`).

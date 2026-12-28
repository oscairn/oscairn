---
title: "The clap-wrapper standalone is tested with backends of the test's own, and Linux without PipeWire or JACK headers cannot build it"
author: Jacob
date: 2026-12-28
branch: opus-407-clap-standalone
cost: { minutes: 15, tokens: 262993 }
id: l-ce64530c
scope: repo
status: active
src: agent
touches:
  - sdk/cmake/standalone-licenses.cmake
  - sdk/cmake/standalone.cmake
  - sdk/rust/tests/standalone_smoke.cpp
  - sdk/rust/CMakeLists.txt
---

## Decided
- The permissive standalone (RFC 0048 step 11a) is smoke-tested through clap-wrapper's real standalone host, not the app: the test defines the wrapper's backend factories itself (a fake audio device that calls process() from a thread, a fake MIDI port), so the linker takes none of the library's backends and no real device is opened. Running the app would open CoreAudio/CoreMIDI, which this Mac must never do, and CI runners have no devices.
- Linux without PipeWire's or JACK's headers: the SDK's function refuses at configure with the packages to install; the repository's own build only skips the example's app with a warning, so a formats build that worked before still configures.

## Tried and ruled out
- Letting the wrapper fall back to RtAudio on such a Linux: it does not download it unless CLAP_WRAPPER_DOWNLOAD_DEPENDENCIES or RTAUDIO_SDK_ROOT is set, and fails the configure.

## Watch out
- A `cmake -P` script has no policies unless it calls cmake_minimum_required: IN_LIST worked on the Mac's CMake 4 and failed on Debian's 3.31.
- On macOS the host library still needs two functions from the app's Objective-C frontend (getStandaloneSettingsPath, supportedScreenAppearances); the test defines them.
- #401's sdk/cmake/daw-formats.cmake (in progress beside this) fetches clap-wrapper too; standalone.cmake fetches it only when no wrapper is loaded, and the sine static-library target is defined only when #401's is not.

In the code: sdk/cmake/standalone.cmake, sdk/cmake/standalone-licenses.cmake, sdk/rust/tests/standalone_smoke.cpp, sdk/rust/CMakeLists.txt.

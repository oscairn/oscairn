---
title: "Windows: the control library and local_socket suite under MSVC, what bit"
author: Jacob
date: 2026-12-04
branch: windows-control-worker
cost: { minutes: 6817, tokens: 43279039 }
id: l-101413a6
scope: repo
status: active
src: agent
touches:
  - core/control/CMakeLists.txt
  - core/control/tests/local_socket.cpp
  - core/control/tests/win32/unistd.h
  - core/control/src/signing.cpp
---

Decided: on Windows (RFC 0041 step 4, #257) the control library builds and its tests that need no worker run; those that need the worker or POSIX processes sit behind OSCAIRN_POSIX_HOST, and those that build but fail are DISABLED in core/control/CMakeLists.txt with their causes named. The tests get setenv/unsetenv/popen from tests/win32/unistd.h, found for <unistd.h> and force-included (/FI) per source file. Watch out: (1) /FI as a target compile option also reaches the std module CMake synthesizes for import std (@cmake_cxx_std@ targets), which then fails to find unistd.h: set it on the sources, not the target. (2) std::filesystem::exists on an AF_UNIX socket file throws on Windows ('cannot be accessed by the system'): read it with symlink_status. (3) Paths from temp_directory_path have backslashes, which break JSON strings built by concatenation (Parse error, id null; seen as 'Unexpected RPC response ID' in LocalClient): use generic_string. (4) In an elevated session (CI) a new file's owner is Administrators, not the user, so local::privateFile refuses the socket endpoint even with its DACL; the signing key is made with O:user explicitly and passes. (5) MSVC's stat copies the owner's mode bits to group and other, so 'mode & 077' always fails: a key's privacy is its DACL there (local::privateFile).

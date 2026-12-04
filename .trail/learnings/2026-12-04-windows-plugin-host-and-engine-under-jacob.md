---
title: "Windows: plugin host and engine under MSVC, what bit"
author: Jacob
date: 2026-12-04
branch: windows-plugin-host
cost: { minutes: 6697, tokens: 43135303 }
id: l-9b6a8050
scope: repo
status: active
src: agent
touches:
  - core/CMakeLists.txt
  - core/plugin-host/src/posix_win32.h
  - core/plugin-host/src/Worker.cpp
  - core/clap-host/rust/src/library.rs
  - core/engine/rust/src/lib.rs
---

Decided: on Windows (RFC 0041 step 3, #257) the plugin host and engine build with every plugin in the engine's process; WorkerHost.cpp and worker_main are not built there and no_workers.cpp refuses a worker. posix_win32.h maps the plugin host's one-for-one POSIX file calls (open on wide paths, fsync=_commit, ftruncate, pread/pwrite through OVERLAPPED, flock=LockFileEx, sysconf page size); mmap, lstat and mkdtemp got explicit Windows branches. O_CLOEXEC there means _O_NOINHERIT|_O_BINARY, so every open is binary mode. Watch out: (1) Rust's staticlib on windows-msvc needs kernel32 advapi32 ntdll userenv ws2_32 dbghelp on its consumers (CMake INTERFACE_LINK_LIBRARIES), as the AppKit frameworks on macOS. (2) The runner checks out with CRLF: the header hashes in the Rust tests (clap_host_h_unchanged, extension_headers_unchanged, engine_core_h_unchanged) skip carriage returns. (3) note-routing segfaulted on Windows from the 1 MiB main stack (NoteRoute arrays on main's stack): MSVC executables in core link /STACK:8388608, Linux's 8 MiB. (4) HOME is unset on Windows, so rustup's home for the cargo tests comes from USERPROFILE. (5) WaitOnAddress works within one process only: the worker's cross-process wait on Windows (step 7) needs events, not WaitOnAddress as the plan's table says. (6) fs::create_symlink to a folder makes a file link on Windows; use create_directory_symlink. The engine-*-diff harness is GNU C (compound literals, __VERSION__, its own exp/pow clash with MSVC intrinsics) and is skipped under MSVC.

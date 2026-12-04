---
title: "Windows: the desktop app supervising the engine, what it took"
author: Jacob
date: 2026-12-04
branch: windows-desktop
cost: { minutes: 5854, tokens: 42437730 }
id: l-4ed80305
scope: repo
status: active
src: agent
touches:
  - ui/src/desktop.rs
  - hosts/engine/main.cpp
  - hosts/standalone/tests/desktop_rust_ui.py
  - hosts/audio/CpalBackend.cpp
---

Decided (RFC 0041 step 6, #257/#165/#167): on Windows oscairn-ui asks a process to stop through a named manual-reset event, Local\oscairn-stop-PID, which each process makes for itself (hosts/engine/main.cpp for the engine, desktop::windows::StopEvent for oscairn-ui --no-window); ask_to_stop sets it, TerminateProcess after GRACE. The engine is NOT put in a KILL_ON_JOB_CLOSE Job Object, unlike the plan's table: on macOS an engine whose UI crashed plays on, and the second launch connects to it; a job would kill it with the UI. The runtime folder is %LOCALAPPDATA%\Oscairn\run, made by the UI with SDDL O:user D:P(user, SYSTEM; OICI). Watch out: (1) the owner must be named (O:): in an elevated session (CI) the default owner is Administrators and the engine's listen refuses the folder. So desktop_rust_ui.py on Windows gives a runtime path that does not exist yet and lets the program make it. (2) oscairn-ui is windows_subsystem=windows, so the engine is spawned CREATE_NO_WINDOW (else a console window opens) and console Ctrl-C events cannot reach either; that is why the stop is an event, not GenerateConsoleCtrlEvent. (3) os.kill(pid, 0) on Windows Python is TerminateProcess, not a liveness check: the test uses OpenProcess+WaitForSingleObject. (4) CPython has no AF_UNIX on Windows: the test speaks Winsock AF_UNIX through ctypes. (5) cargo names the cdylib oscairn_audio_device.dll (no lib prefix). (6) -Wall -Wextra on MSVC: /Wall plus D8021 'invalid numeric argument /Wextra' at dependency scanning; use the MSVC genex. Not done: WebTransport on Windows (stub; WinHTTP), --managed (the lease is flock's), the real_engine UI tests (cfg(unix)).

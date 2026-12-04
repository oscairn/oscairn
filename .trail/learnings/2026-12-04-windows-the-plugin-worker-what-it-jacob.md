---
title: "Windows: the plugin worker, what it took"
author: Jacob
date: 2026-12-04
branch: windows-worker
cost: { minutes: 6853, tokens: 44034707 }
id: l-b9c6918f
scope: repo
status: active
src: agent
touches:
  - core/plugin-host/src/WorkerHost.cpp
  - core/plugin-host/src/Worker.cpp
  - core/plugin-host/src/worker_main.cpp
  - core/control/src/local_transport.cpp
---

Decided (RFC 0041 step 7, #257/#167): the worker's socket is not inherited; the engine listens at a temporary AF_UNIX path (local::listenForChild), starts the worker suspended in a KILL_ON_JOB_CLOSE Job Object with only its std handles inherited (PROC_THREAD_ATTRIBUTE_HANDLE_LIST), and acceptChild takes only the connection whose SIO_AF_UNIX_GETPEERPID is the child. Handles (the page-file mapping, one auto-reset event per cross-process word: the doorbell's ring, each node's done) cross as values; the worker DuplicateHandles them out of the engine (its socket's peer). waitShared/wakeShared are the futex on POSIX, the event on Windows. waitpid/kill/WIFSIGNALED in WorkerHost.cpp go through the child's handle; a crash is the exception status (the worker's crash handler TerminateProcesses with it, since a CRT signal at SIG_DFL exits 3), a kill is 128+9. Ruled out: inheriting the socket handle (AF_UNIX inheritance not documented) and WaitOnAddress across processes (one process only). Watch out: GetThreadTimes and GetProcessTimes move only at the 15.6 ms tick, so worker CPU time is QueryThreadCycleTime/QueryProcessCycleTime times a TSC rate measured once (secondsPerCycle). The 15.6 ms timer broke the slow and deadline tests until the worker (and worker-deadline's pacing) called timeBeginPeriod(1); the engine's own timer resolution is still step 8. MSVC has no __attribute__((vector_size)) or __builtin_add_overflow.

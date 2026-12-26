---
title: "Control tests on Windows: the engine lists its own workers, and what a type check from a Mac cannot see"
author: Jacob
date: 2026-12-26
branch: opus-884-win-control-tests
cost: { minutes: 199, tokens: 321186 }
id: l-7f007071
scope: repo
status: active
src: agent
touches:
  - core/control/rust/tests/archives.rs
  - core/control/rust/tests/common/open_folder.rs
  - core/control/rust/tests/local_stream.rs
  - core/control/rust/tests/packages_install.rs
  - core/control/rust/tests/worker_host.rs
  - core/control/rust/tests/worker_hostile.rs
  - core/control/rust/tests/admission.rs
  - core/control/rust/tests/common/mod.rs
  - core/control/rust/tests/extra_block_paced.rs
  - core/control/rust/tests/extractors.rs
---

## Decided
The tests find and end a process's plugin workers through the engine (worker_pids, kill_worker), not pgrep and kill -9, so the same tests run on Windows. The list is the engine's unreaped children, which on Windows are the processes whose handles it holds.
Tests that can run on Windows lose their cfg(unix); each one kept says why on the line (symlinks, file modes, inodes, a FIFO, dlopen, SIGSTOP, waitid, dup2, a shell-script worker, apps.connect's handover).

## Tried and ruled out
Trusting the MSVC type check with stub C compilers: it passed, then the Windows link failed, because worker_hostile declares mkfifo in its own extern block and only the linker looks for it. A crate's libc calls are cfg'd by libc itself; a hand-written extern is not.

## Watch out
Windows refuses to move a file over a plugin it has loaded (Access is denied): a test that rebuilds a loaded plugin in place stays POSIX.
File::open cannot set a folder's time on Windows; open it with write access and FILE_FLAG_BACKUP_SEMANTICS (tests/common/open_folder.rs).
apps.connect refuses on Windows until connection handover comes with app hosting (#167): nine local_stream tests wait for it.
A fixture that writes a text file writes CRLF on Windows, and the engine joins paths with backslashes there: compare with what the engine builds, not a literal with slashes.
The windows-latest runner has no unzip; tar (bsdtar) lists a zip.
A passing CTest prints nothing, so a Windows run shows which programs ran only when control-rust fails; many lifted programs pass there by skipping, their fixtures being built only with OSCAIRN_POSIX_HOST.

In the code: worker_pids in core/engine/rust/src/worker_host/face.rs, child_pids in os.rs and os_windows.rs; workers and kill_workers in core/control/rust/tests/common/mod.rs; bench::steady_ns and bench::make_realtime in core/engine/rust/src/bench.rs. Issue 884.

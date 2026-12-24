---
title: "A test in the control crate must not start a program: the child holds the other tests' sockets for a moment and they fail now and then"
author: Jacob
date: 2026-12-24
branch: opus-328-deep-review
cost: { minutes: 50, tokens: 681880 }
id: l-1b12d382
scope: repo
status: active
src: agent
touches:
  - ui/src/shell.rs
  - ui/src/shell/library_glue.rs
  - ui/src/tests/bar.rs
  - ui/src/tests/part_edit.rs
  - ui/src/browser.rs
  - ui/src/controls.rs
  - ui/src/tests/recorder.rs
  - ui/src/params.rs
  - ui/src/tests/plugin_layout.rs
  - core/control/rust/src/files/repository.rs
---

## Decided
The deep review (#328) test that needs a pipe in a repository's folder makes it with the system call, not by running the mkfifo program. With the program, the control crate's socket tests failed in 5 of 8 whole runs (a client that hung up was still counted, a busy server's answers came late); without it 12 of 12 runs passed, as the base commit did.

## Tried and ruled out
- Taking it for load on the machine: the base commit ran 12 clean rounds under the same load.
- Running the failing test alone: it always passed, since nothing else was starting a program then.

## Watch out
A socket's other end sees a hang-up only when every copy is closed, and a child has copies of all of them until it has become the other program. Any new test that starts a program can do this to tests in the same binary; run the whole library suite several times, not only the new test.

In the code: `a_repositorys_file_that_is_no_file_is_refused` in `core/control/rust/src/files/repository.rs`; the failures showed in `local_socket::tests::framing`, `pressure` and `engine_lifetime_and_timing`.

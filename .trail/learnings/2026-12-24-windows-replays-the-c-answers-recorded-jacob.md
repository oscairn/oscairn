---
title: Windows replays the C++ answers recorded on macOS and Linux
author: Jacob
date: 2026-12-24
branch: opus-23-win-shell
cost: { minutes: 1, tokens: 4341 }
id: l-fe14342c
scope: repo
status: active
replaces: l-16bc03af
src: agent
touches:
  - core/test-support/recorded.rs
  - core/control/tests/vectors/answers.txt
---

## Decided
The tests that compare Rust with the C++ replay recorded C++ answers, one per question, on Windows too. One record serves every system: where Windows writes a path differently, the test turns it into the recorded form before comparing, so a real difference still fails. That replaces the earlier plan of separate Windows records, which only a real Windows machine could have made and which would have accepted whatever Windows did.
While the C++ exists, macOS and Linux can still ask it, and it must equal the record. The control transcripts are the exception: Windows needs its own answers there, recorded on a real Windows machine.
In the code: core/test-support/recorded.rs (`slashes`), files in each crate's tests/recorded, core/control/tests/vectors/answers.txt; OSCAIRN_ORACLE=live asks the C++, OSCAIRN_ORACLE=record rewrites.
## Tried and ruled out
One digest for a whole test: it says only that something changed, not which question.
One record from one computer unmasked: core count, memory, folders and platform names got in, so tests mask them. JSON numbers need one record per processor type, because each turns a too big number into a different int.
Skipping these tests on Windows because it has no C++ compiler in CI: it hid two faults, an app manifest that could name a program outside its folder and a memory query through PowerShell that gives 0 when it fails.
## Watch out
The Rust engine shell did not compile for Windows for a reason its own notes did not name: the plugins' sound file store was POSIX only. A type check for the MSVC target works from a Mac when the C compiler is a stub, and finds such gaps in seconds; a MinGW build run under Wine then runs the tests. Wine has no AF_UNIX sockets, so the control transport needs real Windows.
Search a new record for home folders and names before committing it, in hex too. Fuzz messages may hold a carriage return, so split the record on newlines only.

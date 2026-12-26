---
title: "What CI runs on Linux alone, and why the tests of the code the engine and the app share were rewritten instead of deleted"
author: Jacob
date: 2026-12-26
branch: opus-919-ci-trim-under-20m
cost: { minutes: 1, tokens: 15727 }
id: l-6e4ff7d2
scope: repo
status: active
src: agent
touches:
  - ".github/workflows/ci.yml"
  - ".github/actions/cache-build/action.yml"
  - hosts/engine/CMakeLists.txt
  - hosts/common/rust/tests/session_setup.rs
---

## Decided
The placement sweeps, the timed tests and the cost budget run on Linux alone in CI, but stay registered on every system, because developers run them on their Macs. CI leaves them out by name when it deals out the shards.

The test that replayed the deleted C++'s answers for the profiles, the session setup and the app manifests was asked to go if ordinary tests covered that code. They did not: the crate had one unit test. So the recordings went and direct tests took their place. They run with the engine's own tests, which already compile that code, on Linux.

Each runner has a compiler cache folder of its own. A saved cache is found again only under the exact path it was saved from, and a self-hosted runner's temporary folder has its own path, so the key carries the runner's name. Without it, runners would miss each other's entry and delete it when they saved.

## Tried and ruled out
Taking the tests out of the build on macOS and Windows: they could then not be run there by hand either.

Trusting that the job which now runs the moved tests starts for a change to that code: its path filter did not name the folder, so it had to be added.

## Watch out
A hosted runner deletes older entries by the start of the key, so the runner's name stands before the last part of it, or the hosted runner would delete the self-hosted ones'.

The direct tests cover less than the recordings, which had over 10,000 changed profiles compared field by field, with the exact refusal texts.

In the code: LINUX_ONLY_TESTS in ci.yml, engine-shell-rust, hosts/common/rust/tests (full.json has every profile field), decide_core in tools/ci-skippable.sh. Issue 919, replacing part of 913's leftover.

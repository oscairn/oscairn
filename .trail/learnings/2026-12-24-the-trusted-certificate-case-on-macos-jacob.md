---
title: "The trusted certificate case on macOS runs on a GitHub-hosted runner only, whose keychain is thrown away"
author: Jacob
date: 2026-12-24
branch: opus-832-839-842-843-fixes
cost: { minutes: 123, tokens: 247269 }
id: l-cf14917d
scope: repo
status: active
src: agent
touches:
  - ".github/workflows/ci.yml"
  - core/control/tests/repository.py
  - hosts/audio/rust/src/web_transport/tests.rs
---

## Decided
macOS checks certificates against the keychain, so a job of its own adds the test authority to the system keychain, always on a hosted runner, and stops if the runner is not one. It does not take the runner the other macOS jobs choose, which may be the Mac mini.

The tests make their certificates with `openssl ca`, which takes any dates.

## Tried and ruled out
- `openssl x509 -days -1` for the expired certificate: it works in Ubuntu 24.04, but macOS's LibreSSL 3.3 and OpenSSL 4.1 refuse it, so the trusted case had never been able to run on a Mac.

## Watch out
- When this was written the job had not run yet; the changed tests had passed on Linux in a container that trusts the authority.

In the code: the `https-macos` job in .github/workflows/ci.yml, `serve` in core/control/tests/repository.py, `a_trusted_certificate_is_accepted_for_its_name_and_dates_alone` in hosts/audio/rust/src/web_transport/tests.rs (#842).

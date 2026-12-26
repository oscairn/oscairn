---
title: "The macOS HTTPS job failed for three reasons in a row, each hidden by the one before"
author: Jacob
date: 2026-12-25
branch: batch-1225a
cost: { minutes: 106, tokens: 129667 }
id: l-d8c74b70
scope: repo
status: active
src: agent
touches:
  - core/control/tests/repository.py
  - ".github/workflows/ci.yml"
  - core/CMakeLists.txt
  - core/control/rust/tests/packages_install.rs
---

## Decided
The test authority goes into the hosted runner's system keychain for the engine, and is also given by file to the Python script that copies a repository, because the two do not share a trust store: the engine uses the system's HTTPS, Homebrew's Python uses OpenSSL's own list.
An authority certificate gets its basicConstraints from openssl's own settings, never a second time on the command line.

In the code: `SSL_CERT_FILE` for `mirror.py` in `core/control/tests/repository.py`; the `https-macos` job in `.github/workflows/ci.yml` (#842).

## Tried and ruled out
- Dropping the password for trust changes with `security authorizationdb write`: macOS 15 refuses it (-60005). `sudo security add-trusted-cert` works on the hosted runner without it.
- Reading the engine's refusal as a trust problem: the authority was trusted, but its certificate held basicConstraints twice, which macOS reports as "Unknown critical cert extension".

## Watch out
- The runner's `openssl` is 1.1.1w, which writes `-addext basicConstraints` as a second copy. A Mac with a newer OpenSSL may not show the fault. To check, make the certificates in the `buildpack-deps:bullseye` container, which has 1.1.1w.
- Python 3.15 refuses the doubled certificate too, but says "unable to get local issuer certificate", as if the authority were missing.
- Certificates from Apple's own LibreSSL fail in Python 3.15 with "Empty Authority Key Identifier".
- Never add the authority to a developer's own keychain.

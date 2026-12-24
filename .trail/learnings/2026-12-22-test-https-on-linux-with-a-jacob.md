---
title: "Test HTTPS on Linux with a test authority the system trusts; a download that breaks midway is judged in the control layer, not the transport"
author: Jacob
date: 2026-12-22
branch: opus-151-linux-https
cost: { minutes: 23, tokens: 310298 }
id: l-2d6bfb14
scope: repo
status: active
src: agent
touches:
  - core/control/src/repository.cpp
  - core/control/rust/src/files/repository.rs
  - core/control/tests/repository.py
  - hosts/audio/rust/src/web_transport/tests.rs
  - ".github/workflows/ci.yml"
---

## Decided
A connection lost in the middle of a package file is handled where the file is written, in both control layers: once bytes have arrived, an error from the transport means "cut short, installing again resumes it". The transports keep their platform difference (libcurl gives an error, NSURLSession a status), because on Linux that error is also what makes a cut-off index fall over to the next mirror.

The booted image is tested through its own engine and control socket, with the test server and the certificates outside the guest, so the image needs no Python. An accepted certificate is shown by the request reaching the server (which answers 404); a refused one by no request reaching it.

## Tried and ruled out
- Giving the FANTOM bundle the system's DNS settings: its resolv.conf points at a file that does not exist in the chroot, which looks like a bug, but names resolve there, presumably because the C library then asks 127.0.0.1 and the instrument's system answers. An HTTPS fetch from inside the bundle worked on 2026-12-22.

## Watch out
- Before 2026-12-22 no CI job ran the web repository test on Linux: the main job does not build the audio host, and the job that does filtered its tests. The cut-short message had been wrong on Linux for that reason.
- A trusted certificate is tested by adding the authority to the system's CA bundle (a container, a CI runner or the guest), never on the Mac.

In the code: core/control/src/repository.cpp and core/control/rust/src/files/repository.rs (fetch), os/scripts/https-test.py, OSCAIRN_TEST_CA in core/control/tests/repository.py and hosts/audio/rust/src/web_transport/tests.rs, the control-rust job in .github/workflows/ci.yml.

---
title: "X.org is out of every image; the keymaps the UI reads now come with the UI's own option, and the image check refuses X anywhere"
author: Jacob
date: 2026-12-24
branch: fable-871-870-864-os-cleanup
cost: { minutes: 43, tokens: 297208 }
id: l-d86755f2
scope: repo
status: active
src: agent
touches:
  - ".github/workflows/ci.yml"
  - core/control/rust/src/rpc/recording.rs
  - core/control/rust/tests/control_flow.rs
  - core/control/rust/tests/recording.rs
  - core/package/rust/src/backup/jobs.rs
  - core/package/rust/src/backup/mod.rs
  - core/package/rust/src/backup/restore.rs
  - core/package/rust/src/backup/tests.rs
  - docs/control-protocol.md
  - docs/developer-guide.md
---

## Decided
No image configuration builds X.org any more: the server, its two drivers and the FANTOM bundle's three X tools are gone, with the bundle's X configuration file and the stop script's X server step. The Rust UI's option now selects the keymap data package itself, because that data used to arrive only as a side effect of X. The image check fails any image, with a screen or without, that sets X.org or holds an X server or libX11, and fails an image with a screen that lacks the keymaps.

## Tried and ruled out
Dropping the desktop app option together with X: the image check and the kernel's display drivers hang on it, so it stays and only lost its X dependency and X libraries.
Measuring the image sizes before and after from other lanes' build volumes: the QEMU one had been built with another TLS library, so it was no fair "before".

## Watch out
- Buildroot still builds X libraries for the build machine (libX11, libxkbfile, xkbcomp): the keymap package needs them as build tools. They are not in the image.
- The engine and worker open libxcb at run time for a plugin's own window; with no X in the image that fails quietly, as it does on any device without a display server.
- When this was saved the QEMU image had built every package without X but stopped at linking the UI because the Mac's disk was full and Docker's storage went read-only. The boot test, the FANTOM bundle build, the sizes and the vulnerability report after the change were not run.

In the code: BR2_PACKAGE_XKEYBOARD_CONFIG in os/buildroot/package/oscairn/Config.in (BR2_PACKAGE_OSCAIRN_UI), X_OPTIONS, X_FILES and KEYMAPS in os/scripts/check-image-profile.py, os/scripts/test_image_profile.py, XKB_CONFIG_ROOT=/usr/share/X11/xkb in the session, dlopen of libxcb.so.1 in core/clap-host/rust/src/window/x11.rs.

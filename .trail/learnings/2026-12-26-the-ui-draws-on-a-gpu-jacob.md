---
title: "The UI draws on a GPU straight on the display, without the compositor, and the session script is what falls back to software"
author: Jacob
date: 2026-12-26
branch: opus-911-drm-gles-gpu
cost: { minutes: 1, tokens: 18837 }
id: l-670965ea
scope: repo
status: active
src: agent
touches:
  - ".github/workflows/ci.yml"
  - CMakeLists.txt
  - docs/profile.schema.json
  - docs/rfcs/0024-device-profiles.md
  - docs/rust-ui.md
  - hosts/common/rust/src/profile.rs
  - hosts/common/rust/tests/profile_differential.rs
  - os/buildroot/board/common/session/usr/libexec/oscairn-session
  - os/buildroot/package/oscairn-ui-crates/crates.inc
  - os/buildroot/package/oscairn-ui-crates/oscairn-ui-crates.hash
---

## Decided
On a device whose profile has a GPU, the UI draws on it straight on the display, and the compositor does not run (#911). The fallback is the session script's: any end of the UI but a clean one sends it back to the compositor and software drawing until the session starts again. A driver can also crash or hang, which no fallback inside the program catches, and going back to the compositor keeps the apps' windows, which a software fallback inside the program would lose.
An OpenGL that Mesa draws on the CPU is refused, because Mesa offers it silently where a display has no GPU driver.
In the code: os/buildroot/board/common/session/usr/libexec/oscairn-session, ui/vendor/gpu-only.patch, docs/rust-ui.md ("On the GPU").

## Tried and ruled out
Keeping the compositor and letting the UI draw on the GPU under it: it takes pictures in shared memory only. Taking a GPU's buffers means either reading them back with the CPU, slow on these boards, or putting them on the display directly, and there was no board here to test that on.
Trusting the backend's own chain of renderers to fall back: after OpenGL failed, the software renderer got "Permission denied" on its first frame. EGL keeps the display's device open after a failure and with it the only right to set a mode, so the backend now gives that right up itself.

## Watch out
Building and unit tests showed none of that; a virtual machine with a virtual display did, in seconds. The image's kernel from an earlier build, an Ubuntu root file system with Mesa and the program are enough. The virtual display has no GPU driver, so OpenGL is refused there; to see it draw, take the refusal out of a scratch copy.
In the code: QEMU's virtio-gpu-pci, SLINT_BACKEND=linuxkms and linuxkms-femtovg.

---
title: "A kernel point release needs its own hash in our tree, for the kernel and for its headers; Buildroot only carries the one its QEMU board uses"
author: Jacob
date: 2026-12-24
branch: fable-872-874-os-images
cost: { minutes: 6, tokens: 146460 }
id: l-918f62c4
scope: repo
status: active
src: agent
touches:
  - core/package/rust/src/libraries.rs
  - docs/plugin-porting.md
  - docs/releasing.md
  - docs/rfcs/0035-system-base.md
  - os/README.md
  - os/scripts/container-build.sh
  - os/buildroot/board/common/patches/linux-headers/linux-headers.hash
  - os/buildroot/board/common/patches/linux/linux.hash
  - os/buildroot/configs/oscairn_imx8mm_evk_defconfig
  - os/buildroot/configs/oscairn_qemu_aarch64_defconfig
---

## Decided
The EVK and QEMU images take their kernel's download hash from a folder in our external tree, not from Buildroot's QEMU board folder. Buildroot's folder holds the hash of the one point release its own QEMU configurations pin (6.18.7 in both 2026.08.1 and 2026.11), so it only worked while we happened to use that same release. Downloads are hash-checked, so any other point release fails the build without a hash of our own.

## Tried and ruled out
One hash file with a symlink for the headers, as Buildroot does it: the repository has no symlinks and is checked out on Windows too. Two identical two-line files instead; if one is forgotten, the test and the build both fail loudly.

## Watch out
The kernel headers are a package of their own and are looked up under their own name, so the same tarball needs its hash twice. Using the kernel's sources for the headers does not skip the check.
The Bluetooth experiment configurations still use Buildroot's folder and 6.18.7; they break the day Buildroot moves its QEMU kernel.
A Buildroot version bump alone does nothing on an existing build volume unless the volume handling from the 2026.08.3 change (#821) is merged: the old clone stays.

In the code:
- os/buildroot/board/common/patches/linux/linux.hash and linux-headers/linux-headers.hash, from https://www.kernel.org/pub/linux/kernel/v6.x/sha256sums.asc
- BR2_GLOBAL_PATCH_DIR in os/buildroot/configs/oscairn_{qemu_aarch64,qemu_aarch64_rt,imx8mm_evk}_defconfig
- os/scripts/test_image_profile.py (ctest image-profile-consistency) checks each defconfig's version against both files
- Buildroot: pkg-patch-hash-dirs in package/pkg-utils.mk; BR_NO_CHECK_HASH_FOR in package/linux-headers/linux-headers.mk covers only the "version", tarball and git choices

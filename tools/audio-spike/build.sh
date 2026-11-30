#!/bin/sh
# Cross-builds the spike programs for the FANTOM-0 (aarch64, glibc) in the oscairn-os-builder image, with the
# bundle build's Buildroot toolchain and sysroot (volume oscairn-os-w15). Output: tools/audio-spike/out/.
#   tools/audio-spike/build.sh
# Needs network for crates.io and miniaudio.h (v0.11.26 from github.com/mackron/miniaudio).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$here/out"; [ -f "$here/c/miniaudio.h" ] || curl -sSL -o "$here/c/miniaudio.h" https://raw.githubusercontent.com/mackron/miniaudio/master/miniaudio.h
docker run --rm -v oscairn-os-w15:/work:ro -v "$here":/spike -e HOME=/tmp oscairn-os-builder sh -c '
set -eu
O=/work/output/oscairn_fantom_bundle_defconfig
export PATH=$O/host/bin:/opt/rust/cargo/bin:$PATH
export RUSTUP_HOME=/opt/rust/rustup CARGO_HOME=/tmp/cargo
CC=$O/host/bin/aarch64-buildroot-linux-gnu-gcc
SYSROOT=$O/staging
mkdir -p /tmp/b && cd /tmp/b
cp -r /spike/rust /tmp/b/rust
[ -f /spike/c/miniaudio.h ]
$CC -O2 -I/spike/c -o /spike/out/audio-c /spike/c/audio.c -lm -ldl -lpthread
cd /tmp/b/rust
export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_SYSROOT_DIR=$SYSROOT PKG_CONFIG_PATH=$SYSROOT/usr/lib/pkgconfig PKG_CONFIG_LIBDIR=$SYSROOT/usr/lib/pkgconfig
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=$CC
export RUSTFLAGS="-C target-cpu=cortex-a53"
cargo build --release --bins --target aarch64-unknown-linux-gnu
cp target/aarch64-unknown-linux-gnu/release/audio /spike/out/audio-rust
cp target/aarch64-unknown-linux-gnu/release/midi /spike/out/midi-rust
cargo build --release --bins --features realtime --target aarch64-unknown-linux-gnu --target-dir target-rt
cp target-rt/aarch64-unknown-linux-gnu/release/audio /spike/out/audio-rust-rt
'
ls -l "$here/out"

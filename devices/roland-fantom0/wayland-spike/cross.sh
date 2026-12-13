#!/bin/sh
# Spike #263: cross-builds libffi + libwayland (client) and the Rust binaries for the FANTOM against the
# Buildroot output in oscairn-os-w15 (read-only at /work). Output in /wl/out. Run in oscairn-os-builder.
# Steps: deps | ui | wl (default all).
set -eu
O=/work/output/oscairn_fantom_bundle_defconfig
H=$O/host
SYS=$H/aarch64-buildroot-linux-gnu/sysroot
X=/wl/extra            # our extra sysroot (DESTDIR prefix /usr)
T=aarch64-buildroot-linux-gnu
export PATH=$H/bin:$PATH
mkdir -p /wl/out /wl/src
deps() {
  apt-get update -qq >/dev/null && apt-get install -y -qq libwayland-dev libwayland-bin >/dev/null
  cd /wl/src
  [ -d libffi-3.8.0 ] || tar xzf /work/dl/libffi/libffi-3.8.0.tar.gz
  cd libffi-3.8.0
  rm -rf $X; ./configure --host=$T --prefix=/usr --libdir=/usr/lib --disable-static --disable-docs CC=$T-gcc >/wl/out/libffi-configure.log 2>&1
  make -j8 >/wl/out/libffi-make.log 2>&1 && make install DESTDIR=$X >/dev/null
  cd /wl/src
  [ -d wayland-1.23.1 ] || tar xJf /dl/wayland-1.23.1.tar.xz
  cat > /wl/cross.txt <<C
[binaries]
c = '$H/bin/$T-gcc'
ar = '$H/bin/$T-ar'
strip = '$H/bin/$T-strip'
pkg-config = '/wl/pkgconf-target'
[host_machine]
system = 'linux'
cpu_family = 'aarch64'
cpu = 'cortex-a53'
endian = 'little'
C
  cat > /wl/pkgconf-target <<P
#!/bin/sh
PKG_CONFIG_SYSROOT_DIR=/ PKG_CONFIG_LIBDIR=$X/usr/lib/pkgconfig:$SYS/usr/lib/pkgconfig:$SYS/usr/share/pkgconfig exec /usr/bin/pkg-config "\$@"
P
  chmod +x /wl/pkgconf-target
  printf "[binaries]\npkg-config = '/usr/bin/pkg-config'\n" > /wl/native.txt
  # libffi's .pc names /usr: point it at our tree
  if [ -d $X/usr/lib64 ]; then mv $X/usr/lib64/* $X/usr/lib/; rmdir $X/usr/lib64; fi
  sed -i -e "s#^prefix=.*#prefix=$X/usr#" -e 's#^exec_prefix=.*#exec_prefix=${prefix}#' -e 's#^libdir=.*#libdir=${prefix}/lib#' -e 's#^toolexeclibdir=.*#toolexeclibdir=${prefix}/lib#' $X/usr/lib/pkgconfig/libffi.pc
  cat $X/usr/lib/pkgconfig/libffi.pc
  rm -rf /wl/src/wl-build
  meson setup /wl/src/wl-build wayland-1.23.1 --cross-file /wl/cross.txt --native-file /wl/native.txt --prefix=/usr -Dscanner=false -Dtests=false \
    -Ddocumentation=false -Ddtd_validation=false -Dlibraries=true >/wl/out/wayland-meson.log 2>&1
  ninja -C /wl/src/wl-build >/wl/out/wayland-ninja.log 2>&1
  DESTDIR=$X ninja -C /wl/src/wl-build install >/dev/null
  sed -i "s#^prefix=/usr#prefix=$X/usr#" $X/usr/lib/pkgconfig/wayland-*.pc
  ls -la $X/usr/lib/
}
cargoenv() {
  export RUSTUP_HOME=/opt/rust/rustup CARGO_HOME=/wl/cargo RUSTUP_AUTO_INSTALL=0 RUSTUP_TOOLCHAIN=1.95.0 PATH=/opt/rust/cargo/bin:$PATH
  export CARGO_ENCODED_RUSTFLAGS="-Clinker=$H/bin/$T-gcc"
  export PKG_CONFIG_ALLOW_CROSS=1 PKG_CONFIG_SYSROOT_DIR=$SYS PKG_CONFIG_LIBDIR=$SYS/usr/lib/pkgconfig:$SYS/usr/share/pkgconfig
  export PKG_CONFIG_PATH=
  export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS=
}
ui() {
  cargoenv
  cd /src/ui
  /opt/rust/cargo/bin/cargo build --release --target aarch64-unknown-linux-gnu --no-default-features --features kms,wayland --target-dir /wl/ui-target >/wl/out/ui-cargo.log 2>&1
  cp /wl/ui-target/aarch64-unknown-linux-gnu/release/oscairn-ui /wl/out/oscairn-ui-wl
  $T-strip /wl/out/oscairn-ui-wl
}
wl() {
  cargoenv
  cd /src/devices/roland-fantom0/wayland-spike
  /opt/rust/cargo/bin/cargo build --release --target aarch64-unknown-linux-gnu --target-dir /wl/wl-target >/wl/out/wl-cargo.log 2>&1
  cp /wl/wl-target/aarch64-unknown-linux-gnu/release/oscairn-wl-spike /wl/out/
  $T-strip /wl/out/oscairn-wl-spike
}
for s in ${*:-deps ui wl}; do echo "== $s"; $s; done
ls -la /wl/out

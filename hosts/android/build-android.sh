#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Builds liboscairn_android.so (hosts/android/rust) for arm64 into app/src/main/jniLibs/arm64-v8a, where Gradle packs
# it (docs/devices/android.md, #964). The NDK's clang links it directly; cargo-ndk is not needed.
#   build-android.sh           the release library (app/build.gradle.kts runs this before every APK build)
#   build-android.sh --check   check the toolchain and the paths, build nothing, no device needed
#   build-android.sh --apk     the debug APK: Gradle, which runs this script itself
# Reads ANDROID_HOME (or ANDROID_SDK_ROOT), ANDROID_NDK_HOME (else the newest NDK in the SDK) and JAVA_HOME (else javac
# on PATH: Slint's Android backend compiles a Java helper as it builds).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
target=aarch64-linux-android
api=29 # the app's minSdk (app/build.gradle.kts)
library=liboscairn_android.so
out="$here/app/src/main/jniLibs/arm64-v8a"

mode=build
case "${1:-}" in
    "") ;;
    --check) mode=check ;;
    --apk) mode=apk ;;
    *) echo "usage: $0 [--check | --apk]" >&2; exit 2 ;;
esac

if [ "$mode" = apk ]; then
    command -v gradle >/dev/null || { echo "gradle is not on PATH (docs/devices/android.md)" >&2; exit 1; }
    cd "$here" && exec gradle assembleDebug
fi

sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}
ndk=${ANDROID_NDK_HOME:-}
if [ -z "$ndk" ] && [ -n "$sdk" ] && [ -d "$sdk/ndk" ]; then
    ndk=$(ls -d "$sdk"/ndk/*/ 2>/dev/null | sort -V | tail -n 1)
    ndk=${ndk%/}
fi
case "$(uname -s)" in
    Darwin) tag=darwin-x86_64 ;; # the NDK's macOS build is universal
    Linux) tag=linux-x86_64 ;;
    *) echo "build on macOS or Linux" >&2; exit 1 ;;
esac
bin="$ndk/toolchains/llvm/prebuilt/$tag/bin"
javac=${JAVA_HOME:+$JAVA_HOME/bin/javac}
javac=${javac:-$(command -v javac || true)}

missing=0
need() { # need WHAT TEST...: says whether it is there; --check lists every one before failing
    what=$1; shift
    if "$@" >/dev/null 2>&1; then echo "ok       $what"; else echo "missing  $what" >&2; missing=1; fi
}
need "Android SDK (ANDROID_HOME): ${sdk:-unset}" test -d "$sdk/platforms"
need "an SDK platform (android.jar)" sh -c 'ls "$1"/platforms/*/android.jar' _ "$sdk"
need "NDK (ANDROID_NDK_HOME or \$ANDROID_HOME/ndk): ${ndk:-none}" test -d "$ndk"
need "the NDK's clang for API $api" test -x "$bin/$target$api-clang"
need "the NDK's llvm-ar" test -x "$bin/llvm-ar"
need "javac (JAVA_HOME or PATH): ${javac:-none}" "${javac:-false}" -version
need "the Rust target $target (rustup target add $target)" sh -c 'cd "$1" && rustup target list --installed | grep -qx "$2"' _ "$here/rust" "$target"
need "the crate's lock (hosts/android/rust/Cargo.lock)" test -f "$here/rust/Cargo.lock"
if [ "$missing" -ne 0 ]; then
    echo "not ready to build (docs/devices/android.md)" >&2
    exit 1
fi
if [ "$mode" = check ]; then
    echo "ready: cargo build --release --target $target -> $out/$library"
    exit 0
fi

export ANDROID_HOME="$sdk"
[ -n "${JAVA_HOME:-}" ] || JAVA_HOME=$(cd "$(dirname "$javac")/.." && pwd)
export JAVA_HOME
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$bin/$target$api-clang"
export CC_aarch64_linux_android="$bin/$target$api-clang"
export CXX_aarch64_linux_android="$bin/$target$api-clang++"
export AR_aarch64_linux_android="$bin/llvm-ar"
cargo build --manifest-path "$here/rust/Cargo.toml" --locked --release --target "$target"
mkdir -p "$out"
cp "$here/rust/target/$target/release/$library" "$out/$library"
echo "$out/$library"

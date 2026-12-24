#!/bin/sh
# The core workspace's Rust tests (its engine core, control layer, CLAP host) under ThreadSanitizer, with the plugin fixtures and
# workers of an ordinary Release build, on Linux: what the C++ thread-sanitizer build does for the C++'s threads.
#
#   tools/rust-tsan.sh BUILD_DIR -p oscairn-control --tests
#
# The pinned release builds it, std included, with its unstable options opened (RUSTC_BOOTSTRAP); rustup needs its rust-src
# component. The target folder is BUILD_DIR/rust-tsan, or CARGO_TARGET_DIR.
set -eu
here=$(cd "$(dirname "$0")/.." && pwd)
build=$(cd "$1" && pwd); shift
command -v python3 > /dev/null || { echo "rust-tsan: no python3" >&2; exit 1; }
# The variables ctest gives control-rust: the fixtures' paths.
fixtures=$(ctest --test-dir "$build" --show-only=json-v1 -R '^control-rust$' | python3 -c '
import json, re, shlex, sys
test = next(t for t in json.load(sys.stdin)["tests"] if t["name"] == "control-rust")
print("\n".join("export " + k + "=" + shlex.quote(v) for k, v in (a.split("=", 1) for a in test["command"] if re.match(r"OSCAIRN_\w*=", a))))')
eval "$fixtures"
RUSTUP_TOOLCHAIN=$(sed -n 's/^set(OSCAIRN_RUST_VERSION \([0-9.]*\))$/\1/p' "$here/CMakeLists.txt")
export RUSTUP_TOOLCHAIN RUSTC_BOOTSTRAP=1 RUSTFLAGS="-Zsanitizer=thread -Cunsafe-allow-abi-mismatch=sanitizer"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$build/rust-tsan}" CARGO_PROFILE_DEV_PANIC=unwind CARGO_PROFILE_DEV_OPT_LEVEL=2
export TSAN_OPTIONS="suppressions=$here/tools/rust-tsan.supp ${TSAN_OPTIONS:-}"
cd "$here/core/control/rust"
# Left out: doc tests, whose rustdoc takes no such build, and the locked-memory tests: it makes page faults, and its mlockall locks nothing.
exec cargo test -Zbuild-std --target "$(rustc -vV | sed -n 's/^host: //p')" --locked --no-fail-fast "$@" -- --skip no_page_fault_on_the_audio_path --skip a_file_read_after_the_lock_is_locked

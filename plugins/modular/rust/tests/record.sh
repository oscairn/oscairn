#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Records tests/vectors/<os>-<arch>.txt from the C++ Modular (vectors.rs says what they hold).
#   tests/record.sh          this system (macOS)
#   tests/record.sh linux    Linux x86_64 in Docker, the system CI's Linux jobs run (Ubuntu 24.04)
# JUCE 9.0.4 is cloned into build/ref/juce at the top of the repository; the C++ builds in build/ref/<system>.
set -eu
crate=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$crate/../../.." && pwd)
juce="$root/build/ref/juce"
[ -d "$juce" ] || git clone --quiet --depth 1 --branch 9.0.4 https://github.com/juce-framework/JUCE.git "$juce"
if [ "${1:-}" = linux ]; then
    exec docker run --rm --platform linux/amd64 -v "$root:$root" -w "$crate" ubuntu:24.04 sh -c "
        apt-get update -qq && apt-get install -y -qq g++ cmake ninja-build curl ca-certificates pkg-config libfreetype-dev libfontconfig1-dev >/dev/null &&
        curl -sSf https://sh.rustup.rs | sh -s -- -y -q --profile minimal --default-toolchain none >/dev/null &&
        . \$HOME/.cargo/env && CARGO_TARGET_DIR=/tmp/target exec tests/record.sh here linux"
fi
out="$root/build/ref/${2:-$(uname -s | tr A-Z a-z)}"
cmake -S "$crate/tests/reference" -B "$out" -G Ninja -DCMAKE_BUILD_TYPE=Release -DJUCE_DIR="$juce" \
    -DMODULAR_DIR="$root/plugins/modular" -DCLAP_DIR="$root/core/clap-host/third_party/clap/include" >/dev/null
cmake --build "$out"
cd "$crate"
OSCAIRN_MODULAR_RECORD="$out/oscairn-modular-cpp.clap" cargo test --release --locked --test vectors answers_as_the_cpp_plugin_did
cargo test --release --locked --test vectors

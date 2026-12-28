#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Builds the iOS app's Rust as an aarch64-apple-ios static library, then the Swift shell against it (docs/ios.md, #965).
# Needs Xcode and `rustup target add aarch64-apple-ios`. Not signed: an unsigned executable, not an installable app.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
cargo rustc --manifest-path "$here/rust/Cargo.toml" --release --locked --offline --target aarch64-apple-ios --crate-type staticlib
cd "$here"
xcodebuild -scheme OscairnIOS -destination generic/platform=iOS -derivedDataPath "$here/.build/xcode" \
    CODE_SIGNING_ALLOWED=NO build

// swift-tools-version:5.9
// SPDX-License-Identifier: AGPL-3.0-or-later
// The iOS app's Swift shell (docs/ios.md, #965): the header the Rust and Swift share, and the Swift, linked against the
// Rust static library build-ios.sh makes. iOS only: build it with build-ios.sh (xcodebuild), not a bare `swift build`.
import PackageDescription

let rust = Context.packageDirectory + "/../../core/target/aarch64-apple-ios/release"

let package = Package(
    name: "OscairnIOS",
    platforms: [.iOS(.v17)],
    targets: [
        .systemLibrary(name: "COscairnIOS", path: "include"),
        .executableTarget(
            name: "OscairnIOS",
            dependencies: ["COscairnIOS"],
            path: "Sources",
            linkerSettings: [.unsafeFlags(["-L", rust]), .linkedFramework("AVFoundation"), .linkedFramework("CoreMIDI")]
        ),
    ]
)

#!/bin/sh
# Builds Oscairn and its DAW plugin in Release from a clean checkout, for the machine's own CPU (x86_64 or arm64), and
# packs it, with its licenses, into build-release/oscairn-<version>-linux-<arch>.tar.gz
# (docs/releasing.md). The version is the CMake project version and OSCAIRN_PRERELEASE in
# CMakeLists.txt.
#
#   tools/release-linux.sh
#
# OSCAIRN_BUILD_JOBS limits the build's parallel jobs (default: Ninja's own choice).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/.." && pwd)
build=$repo/build-release

fail() { echo "release-linux: $*" >&2; exit 1; }

cd "$repo"
[ -z "$(git status --porcelain)" ] || fail "the tree has changes; a release is built from a commit"
case $(uname -m) in
	x86_64) arch=x86_64 ;;
	aarch64) arch=arm64 ;;
	*) fail "no release for $(uname -m)" ;;
esac
version=$(sed -n 's/^project(oscairn VERSION \([0-9.]*\).*/\1/p' CMakeLists.txt)
label=$(sed -n 's/^set(OSCAIRN_PRERELEASE "\(.*\)")$/\1/p' CMakeLists.txt)
[ -n "$version" ] || fail "no project version in CMakeLists.txt"
version=$version${label:+-$label}
commit=$(git rev-parse HEAD)
folder=oscairn-$version-linux-$arch
echo "Oscairn $version ($commit)"

# OSCAIRN_KEEP_CARGO=1 (the release workflow's cache) keeps the cargo target folders (ui-cargo and the like) of the
# last build; cargo itself decides what in them is stale. Without it everything is deleted.
if [ -n "${OSCAIRN_KEEP_CARGO:-}" ] && [ -d "$build" ]; then
	find "$build" -mindepth 1 -maxdepth 1 ! -name '*-cargo' -exec rm -rf {} +
else
	rm -rf "$build"
fi
cmake -S . -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DOSCAIRN_STANDALONE=ON \
	-DOSCAIRN_UI=ON -DOSCAIRN_DAW_FORMATS=ON -DOSCAIRN_SOURCE_COMMIT="$commit"
cmake --build "$build" --target oscairn_standalone oscairn_ui oscairn_package_sign \
	oscairn_clap oscairn_vst3 oscairn_vst3_validator ${OSCAIRN_BUILD_JOBS:+-j "$OSCAIRN_BUILD_JOBS"}
ctest --test-dir "$build" -R '^plugin-vst3$' --no-tests=error --output-on-failure # Steinberg's validator, on the VST3 that ships

# The build leaves oscairn-ui, the app, with everything it starts or looks for beside it (the engine, the worker
# and scan helpers, plugins/, themes/): that folder is bin/, and the app finds the rest from there.
stage=$build/stage
root=$stage/$folder
mkdir -p "$root/bin"
# The Rust UI is the app's interface (docs/rust-ui.md), the Rust CLAP host is linked into the engine and
# the worker (core/CMakeLists.txt): a tarball without oscairn-ui is not the product.
[ -x "$build/hosts/standalone/app/oscairn-ui" ] || fail "the build left no oscairn-ui"
[ -x "$build/hosts/standalone/app/oscairn-engine" ] || fail "the build left no oscairn-engine"
cp -R "$build/hosts/standalone/app/." "$root/bin/"
find "$root/bin" -type f | while read -r file; do
	file -b "$file" | grep -q '^ELF' || continue
	strip "$file"
	# Only the system's libraries, found by the loader, and no path into the build tree.
	ldd "$file" | grep -q 'not found' && fail "$file needs a library that is not there"
	readelf -d "$file" | grep -E 'RPATH|RUNPATH' | grep -q "$repo" && fail "$file has a path into the build tree"
	true
done

"$here/release-daw-plugins.sh" "$build" "$root/daw-plugins"

licenses=$root/Licenses
mkdir -p "$licenses"
. "$here/release-licenses.sh"
copy_licenses "$licenses" "$build/_deps"
cp LICENSE "$root/LICENSE"
cat > "$licenses/SOURCE.txt" << EOF
Oscairn $version is free software: you can redistribute it and/or modify it under the terms of
the GNU Affero General Public License, version 3 or later (Oscairn-AGPL-3.0.txt). It comes with
NO WARRANTY.

Its complete source code, and the script that built this folder (tools/release-linux.sh), are at
https://github.com/oscairn/oscairn/tree/$commit
EOF

# The packages that come with the release (RFC 0031, docs/releasing.md), beside the programs where the
# engine looks (hosts/audio/rust/src/preinstalled_folder.rs): the official repository's signed root and index, and
# the archives tools/preinstalled.txt lists, each checked here and again by the engine when it installs
# them at its first start; their licenses beside the others.
python3 -I "$here/preinstall-fetch.py" --oscairn-sign "$build/package-cargo/release/oscairn-sign" --platform linux-$arch \
	--out "$root/bin/Preinstalled" --licenses "$licenses/Packages" || fail "a package to preinstall did not verify"
cat >> "$licenses/SOURCE.txt" << EOF

The packages that come with it, in bin/Preinstalled, are each under their own license:
Packages/<package ID>/ holds each one's license texts and notices, and PACKAGE.txt there names
its license and where its source is.
EOF

mkdir -p "$root/share/applications" "$root/share/icons/hicolor/1024x1024/apps"
cp tools/linux/oscairn.desktop "$root/share/applications/oscairn.desktop"
cp branding/app-icon-1024.png "$root/share/icons/hicolor/1024x1024/apps/oscairn.png"
cp tools/linux/README.txt "$root/README.txt"
cp tools/installer/linux.sh "$root/install.sh"

tar -C "$stage" --owner=0 --group=0 --numeric-owner -czf "$build/$folder.tar.gz" "$folder"
echo "$build/$folder.tar.gz ($(du -h "$build/$folder.tar.gz" | cut -f1))"

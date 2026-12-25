#!/bin/sh
# Builds Oscairn.app and the DAW plugin in Release from a clean checkout and packs them, with their licenses, into
# build-release/Oscairn-<version>-macos-arm64.dmg (docs/releasing.md). The version is the CMake
# project version and OSCAIRN_PRERELEASE in CMakeLists.txt.
#
#   tools/release-macos.sh
#
# Signed ad hoc unless OSCAIRN_SIGN_IDENTITY names a Developer ID Application identity in the
# keychain; then with the hardened runtime, and with OSCAIRN_NOTARY_PROFILE (a profile saved with
# xcrun notarytool store-credentials) the dmg is notarized and stapled too.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/.." && pwd)
build=$repo/build-release
identity=${OSCAIRN_SIGN_IDENTITY:--}

fail() { echo "release-macos: $*" >&2; exit 1; }

cd "$repo"
[ -z "$(git status --porcelain)" ] || fail "the tree has changes; a release is built from a commit"
version=$(sed -n 's/^project(oscairn VERSION \([0-9.]*\).*/\1/p' CMakeLists.txt)
label=$(sed -n 's/^set(OSCAIRN_PRERELEASE "\(.*\)")$/\1/p' CMakeLists.txt)
[ -n "$version" ] || fail "no project version in CMakeLists.txt"
version=$version${label:+-$label}
commit=$(git rev-parse HEAD)
dmg=$build/Oscairn-$version-macos-arm64.dmg
echo "Oscairn $version ($commit)"

# OSCAIRN_KEEP_CARGO=1 (the release workflow's cache) keeps the cargo target folders (ui-cargo and the like) of the
# last build; cargo itself decides what in them is stale. Without it everything is deleted.
if [ -n "${OSCAIRN_KEEP_CARGO:-}" ] && [ -d "$build" ]; then
	find "$build" -mindepth 1 -maxdepth 1 ! -name '*-cargo' -exec rm -rf {} +
else
	rm -rf "$build"
fi
cmake -S . -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DOSCAIRN_STANDALONE=ON \
	-DOSCAIRN_UI=ON -DOSCAIRN_DAW_FORMATS=ON -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET=13.3 -DOSCAIRN_SOURCE_COMMIT="$commit"
cmake --build "$build" --target oscairn_standalone oscairn_ui oscairn_package_sign \
	oscairn_clap oscairn_vst3 oscairn_auv2 oscairn_vst3_validator
ctest --test-dir "$build" -R '^plugin-vst3$' --no-tests=error --output-on-failure # Steinberg's validator, on the VST3 that ships

# The Rust UI is the app (docs/rust-ui.md): the bundle's main executable, which starts the engine beside it in
# Contents/MacOS (hosts/standalone/CMakeLists.txt). A bundle without both is not the product.
built=$build/hosts/standalone/app/Oscairn.app
[ -x "$built/Contents/MacOS/oscairn-ui" ] || fail "the build left no oscairn-ui in the app"
[ -x "$built/Contents/MacOS/oscairn-engine" ] || fail "the build left no oscairn-engine in the app"
[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$built/Contents/Info.plist")" = oscairn-ui ] || fail "the app's main executable is not oscairn-ui"

stage=$build/dmg
app=$stage/Oscairn.app
mkdir -p "$stage"
ditto "$built" "$app"
# codesign takes only code in Contents/MacOS: the themes, and the built-in apps with their manifests, go to Resources,
# found where the app looks for them through a link.
# shortcut: links, until the app looks in Contents/Resources itself.
for folder in themes Apps; do
	mv "$app/Contents/MacOS/$folder" "$app/Contents/Resources/$folder"
	ln -s "../Resources/$folder" "$app/Contents/MacOS/$folder"
done

# Licenses: Oscairn's, and the notices of what is built into it (CREDITS.md says what and where).
licenses=$app/Contents/Resources/Licenses
mkdir -p "$licenses"
. "$here/release-licenses.sh"
copy_licenses "$licenses" "$build/_deps"
cat > "$licenses/SOURCE.txt" << EOF
Oscairn $version is free software: you can redistribute it and/or modify it under the terms of
the GNU Affero General Public License, version 3 or later (Oscairn-AGPL-3.0.txt). It comes with
NO WARRANTY.

Its complete source code, and the script that built this app (tools/release-macos.sh), are at
https://github.com/oscairn/oscairn/tree/$commit

The packages that come with it, in Oscairn.app/Contents/Resources/Preinstalled, are each under
their own license: Packages/<package ID>/ holds each one's license texts and notices, and
PACKAGE.txt there names its license and where its source is.
EOF

# The packages that come with the release (RFC 0031, docs/releasing.md): the official repository's
# signed root and index, and the archives tools/preinstalled.txt lists, each checked here and again
# by the engine when it installs them at its first start; their licenses beside the others.
python3 -I "$here/preinstall-fetch.py" --oscairn-sign "$build/package-cargo/release/oscairn-sign" --platform macos-arm64 \
	--out "$app/Contents/Resources/Preinstalled" --licenses "$licenses/Packages" || fail "a package to preinstall did not verify"

# Nothing may come from the build tree or Homebrew: only the system's libraries, and no rpaths.
find "$app" -type f | while read -r file; do
	file -b "$file" | grep -q '^Mach-O' || continue
	# otool -L lists a library's own name first: not a link.
	foreign=$(otool -L "$file" | tail -n +2 | awk '{print $1}' | grep -vxF "$(otool -D "$file" | tail -n +2)" | grep -vE '^/(usr/lib|System/Library)/' || true)
	rpaths=$(otool -l "$file" | awk '$1 == "cmd" && $2 == "LC_RPATH" {getline; getline; print $2}')
	[ -z "$foreign$rpaths" ] || fail "$file links outside the system: $foreign $rpaths"
done

# Inside out: every program and plugin, then Oscairn.app.
sign() {
	if [ "$identity" = - ]; then codesign --force --sign - "$@"
	else codesign --force --sign "$identity" --options runtime --timestamp --entitlements "$here/release-macos.entitlements" "$@"
	fi
}
find "$app/Contents/MacOS" "$app/Contents/Resources/Apps" -type f -perm -u+x | while read -r file; do
	if file -b "$file" | grep -q '^Mach-O'; then sign "$file"; fi
done
sign "$app"
codesign --verify --deep --strict "$app"

OSCAIRN_SIGN_IDENTITY=$identity "$here/release-daw-plugins.sh" "$build" "$stage/DAW Plugins"

cp -R "$licenses" "$stage/Licenses"
ln -s /Applications "$stage/Applications"
hdiutil create -volname "Oscairn $version" -srcfolder "$stage" -format UDZO -ov "$dmg"

if [ -n "${OSCAIRN_NOTARY_PROFILE:-}" ]; then
	[ "$identity" != - ] || fail "notarizing needs OSCAIRN_SIGN_IDENTITY"
	codesign --force --sign "$identity" --timestamp "$dmg"
	xcrun notarytool submit "$dmg" --keychain-profile "$OSCAIRN_NOTARY_PROFILE" --wait
	xcrun stapler staple "$dmg"
fi
echo "$dmg ($(du -h "$dmg" | cut -f1))"

# The installer, from the same files (docs/desktop-installer.md).
"$here/installer/macos.sh" "$stage" "${dmg%.dmg}.pkg"

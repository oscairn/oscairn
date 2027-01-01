#!/bin/sh
# Puts the DAW plugin (RFC 0047 step 14) into OUT as it ships: every format BUILD holds for this system, a build with
# OSCAIRN_DAW_FORMATS=ON, each checked, and signed on macOS as release-macos.sh signs the app; with a README that says
# where they go. The release scripts call it, and CI (ci.yml, daw-formats).
#
#   tools/release-daw-plugins.sh BUILD OUT
#
# OSCAIRN_SIGN_IDENTITY as for release-macos.sh: unset, the bundles are signed ad hoc.
set -eu
here=$(cd "$(dirname "$0")" && pwd)

fail() { echo "release-daw-plugins: $*" >&2; exit 1; }

[ $# = 2 ] || fail "usage: tools/release-daw-plugins.sh BUILD OUT"
build=$1 out=$2
version=$(sed -n 's/^project(oscairn VERSION \([0-9.]*\).*/\1/p' "$here/../CMakeLists.txt")
[ -n "$version" ] || fail "no project version in CMakeLists.txt"

# A host finds a plugin by these alone, and a link can lose one without an error.
entries() { # FORMAT, on this system
	case $1-$system in
		clap-*) echo clap_entry ;;
		vst3-Darwin) echo clap_entry GetPluginFactory bundleEntry bundleExit ;;
		vst3-Linux) echo clap_entry GetPluginFactory ModuleEntry ModuleExit ;;
		component-Darwin) echo clap_entry wrapAsAUV2_inst0Factory ;;
	esac
}

check_macos() { # BUNDLE FORMAT
	binary=$1/Contents/MacOS/Oscairn
	plist=$1/Contents/Info.plist
	[ -f "$binary" ] || fail "$1 has no Contents/MacOS/Oscairn"
	found=$(plutil -extract CFBundleShortVersionString raw -o - "$plist") || fail "$plist has no version"
	[ "$found" = "$version" ] || fail "$1 says it is $found, not $version"
	if [ "$2" = component ]; then # what the system registers the Audio Unit by; CMake's own plist has none
		unit=$(for key in type subtype manufacturer; do plutil -extract "AudioComponents.0.$key" raw -o - "$plist" || true; done | tr '\n' ' ')
		[ "$unit" = "aumu Oscr Oscn " ] || fail "$plist does not name the Audio Unit (aumu Oscr Oscn): $unit"
	fi
	foreign=$(otool -L "$binary" | tail -n +2 | awk '{print $1}' | grep -vE '^/(usr/lib|System/Library)/' || true)
	rpaths=$(otool -l "$binary" | awk '$1 == "cmd" && $2 == "LC_RPATH" {getline; getline; print $2}')
	[ -z "$foreign$rpaths" ] || fail "$binary links outside the system: $foreign $rpaths"
	exported=$(nm -gU "$binary" | awk '{sub(/^_/, "", $NF); print $NF}')
}

check_linux() { # BINARY
	missing=$(ldd "$1" | grep 'not found' || true)
	[ -z "$missing" ] || fail "$1 needs a library that is not there: $missing"
	paths=$(readelf -d "$1" | grep -E 'RPATH|RUNPATH' || true)
	[ -z "$paths" ] || fail "$1 has a library path: $paths"
	exported=$(nm -D --defined-only "$1" | awk '{print $NF}')
}

sign() { # FILE... on macOS, ad hoc without an identity
	if [ "${OSCAIRN_SIGN_IDENTITY:--}" = - ]; then codesign --force --sign - "$@"
	else codesign --force --sign "$OSCAIRN_SIGN_IDENTITY" --options runtime --timestamp "$@"
	fi
}

system=$(uname -s)
worker=$build/core/oscairn-plugin-worker
[ -x "$worker" ] || fail "the build left no $worker"
checker=$build/hosts/plugin-clap/oscairn-widget-check # beside Oscairn.clap's binary (hosts/plugin-clap/CMakeLists.txt)
[ "$system" = Darwin ] && checker=$build/hosts/plugin-clap/Oscairn.clap/Contents/MacOS/oscairn-widget-check
[ -x "$checker" ] || fail "the build left no $checker"
scanner=$build/core/oscairn-plugin-scan
[ -x "$scanner" ] || fail "the build left no $scanner"
bundled_plugins=$build/hosts/standalone/app/plugins
[ "$system" = Darwin ] && bundled_plugins=$build/hosts/standalone/app/Oscairn.app/Contents/MacOS/plugins
[ ! -e "$out" ] || fail "$out is already there"
mkdir -p "$out"
case $system in
	Darwin) formats="clap vst3 component" ;;
	Linux) formats="clap vst3" ;;
	*) fail "no DAW plugin for $system yet (RFC 0041)" ;;
esac
for format in $formats; do
	built=$build/hosts/plugin-clap/Oscairn.$format
	[ "$system-$format" = Linux-vst3 ] && built=$build/Release/Oscairn.vst3 # where clap-wrapper puts it
	[ -e "$built" ] || fail "the build left no $built"
	plugin=$out/Oscairn.$format
	cp -R "$built" "$plugin"
	if [ "$system" = Darwin ]; then
		check_macos "$plugin" "$format"
		# The worker its plugins run in, out of the DAW's process: the shell looks beside its own binary (#303). It loads
		# other developers' plugins, so it has the app's entitlements.
		cp "$worker" "$plugin/Contents/MacOS/"
		sign --entitlements "$here/release-macos.entitlements" "$plugin/Contents/MacOS/oscairn-plugin-worker"
		# The editor's widget checker, beside the binary too (ui/src/embed.rs); it loads no plugin.
		cp "$checker" "$plugin/Contents/MacOS/"
		sign "$plugin/Contents/MacOS/oscairn-widget-check"
		# The plugin scanner, for the editor's + Add (ui/src/scan.rs); it loads other developers' plugins, as the worker.
		cp "$scanner" "$plugin/Contents/MacOS/"
		sign --entitlements "$here/release-macos.entitlements" "$plugin/Contents/MacOS/oscairn-plugin-scan"
		# Bundled plugins (Motion Sequencer, LFO, etc.) beside the DAW binary (#1028), when built.
		if [ -d "$bundled_plugins" ]; then
			mkdir -p "$plugin/Contents/MacOS/plugins"
			for clap in "$bundled_plugins"/*.clap; do
				[ -e "$clap" ] || continue
				cp -R "$clap" "$plugin/Contents/MacOS/plugins/"
				sign "$plugin/Contents/MacOS/plugins/$(basename "$clap")"
			done
		fi
		sign "$plugin"
		codesign --verify --strict "$plugin"
	else
		binary=$plugin
		[ "$format" = vst3 ] && binary=$plugin/Contents/$(uname -m)-linux/Oscairn.so
		[ -f "$binary" ] || fail "$plugin has no $binary"
		strip "$binary"
		check_linux "$binary"
		beside=$(dirname "$binary")/oscairn-plugin-worker # as above; Oscairn.clap is a file, so it ships beside it
		cp "$worker" "$beside"
		strip "$beside"
		missing=$(ldd "$beside" | grep 'not found' || true)
		[ -z "$missing" ] || fail "$beside needs a library that is not there: $missing"
		beside=$(dirname "$binary")/oscairn-widget-check
		cp "$checker" "$beside"
		strip "$beside"
		missing=$(ldd "$beside" | grep 'not found' || true)
		[ -z "$missing" ] || fail "$beside needs a library that is not there: $missing"
		beside=$(dirname "$binary")/oscairn-plugin-scan
		cp "$scanner" "$beside"
		strip "$beside"
		missing=$(ldd "$beside" | grep 'not found' || true)
		[ -z "$missing" ] || fail "$beside needs a library that is not there: $missing"
		# On Linux, Oscairn.clap is a bare .so in ~/.clap/ (scanned recursively by DAWs), so only bundle
		# plugins/ inside the Oscairn.vst3 bundle; Oscairn.clap falls back to ~/.local/opt/oscairn/bin/plugins (#1028).
		if [ "$format" = vst3 ] && [ -d "$bundled_plugins" ]; then
			mkdir -p "$(dirname "$binary")/plugins"
			for clap in "$bundled_plugins"/*.clap; do
				[ -e "$clap" ] || continue
				dest="$(dirname "$binary")/plugins/$(basename "$clap")"
				cp -R "$clap" "$dest"
				strip "$dest"
				missing=$(ldd "$dest" | grep 'not found' || true)
				[ -z "$missing" ] || fail "$dest needs a library that is not there: $missing"
			done
		fi
	fi
	for entry in $(entries "$format"); do
		echo "$exported" | grep -qx "$entry" || fail "$plugin does not export $entry"
	done
	echo "$plugin ($(du -sh "$plugin" | cut -f1))"
done
cp "$here/daw-plugins-README.txt" "$out/README.txt"

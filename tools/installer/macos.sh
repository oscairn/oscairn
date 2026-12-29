#!/bin/sh
# Makes the macOS installer (docs/desktop-installer.md) from what release-macos.sh put into its disk image: Oscairn.app,
# always installed, and each format in "DAW Plugins", a choice that starts selected.
#
#   tools/installer/macos.sh STAGE OUT.pkg
#
# Unsigned unless OSCAIRN_INSTALLER_SIGN_IDENTITY names a Developer ID Installer identity in the keychain (another
# certificate than the app's); then OSCAIRN_NOTARY_PROFILE, as for release-macos.sh, notarizes and staples it too.
set -eu
here=$(cd "$(dirname "$0")" && pwd)

fail() { echo "installer/macos: $*" >&2; exit 1; }

[ $# = 2 ] || fail "usage: tools/installer/macos.sh STAGE OUT.pkg"
stage=$1 out=$2
[ -d "$stage/Oscairn.app" ] || fail "$stage has no Oscairn.app"
version=$(plutil -extract CFBundleShortVersionString raw -o - "$stage/Oscairn.app/Contents/Info.plist") || fail "Oscairn.app has no version"
bundle_id=$(plutil -extract CFBundleIdentifier raw -o - "$stage/Oscairn.app/Contents/Info.plist") || fail "Oscairn.app has no CFBundleIdentifier"
case "$bundle_id" in ""|*[!A-Za-z0-9._-]*) fail "invalid CFBundleIdentifier: $bundle_id" ;; esac
work=$(mktemp -d)
trap 'rm -rf "${work:?}"' EXIT
mkdir "$work/packages" "$work/resources"

package() { # NAME FILE FOLDER [pkgbuild's options]: FILE, installed into FOLDER
	name=$1 file=$2 folder=$3
	shift 3
	mkdir "$work/$name"
	ditto "$file" "$work/$name/$(basename "$file")"
	pkgbuild --quiet --analyze --root "$work/$name" "$work/$name.plist"
	# Always whole and always in FOLDER: by default the Installer updates a copy it finds elsewhere (a build tree's) in
	# place of installing, and skips a bundle whose version is not newer.
	i=0
	while plutil -extract $i xml1 -o /dev/null "$work/$name.plist" > /dev/null 2>&1; do
		plutil -replace $i.BundleIsRelocatable -bool NO "$work/$name.plist"
		plutil -replace $i.BundleIsVersionChecked -bool NO "$work/$name.plist"
		i=$((i + 1))
	done
	pkgbuild --quiet --root "$work/$name" --component-plist "$work/$name.plist" --identifier "org.oscairn.installer.$name" \
		--version "$version" --install-location "$folder" "$@" "$work/packages/$name.pkg"
}

lines= choices= refs=
choice() { # NAME TITLE DESCRIPTION ATTRIBUTES PACKAGE...
	lines="$lines<line choice=\"$1\"/>"
	choices="$choices<choice id=\"$1\" title=\"$2\" description=\"$3\" start_selected=\"true\" $4>"
	shift 4
	for name; do
		choices="$choices<pkg-ref id=\"org.oscairn.installer.$name\"/>"
		refs="$refs<pkg-ref id=\"org.oscairn.installer.$name\">$name.pkg</pkg-ref>"
	done
	choices="$choices</choice>"
}

mkdir "$work/app-scripts"
cat > "$work/app-scripts/preinstall" << 'EOF'
#!/bin/sh
# Only touch running processes when installing onto the boot volume.
[ "${3:-/}" = "/" ] || exit 0
# Stop oscairn-ui first (prevents supervisor respawn on headless `installer -pkg`),
# then any leftover engine/worker helpers executing from /Applications/Oscairn.app.
for prog in oscairn-ui oscairn-engine oscairn-plugin-worker; do
	pkill -TERM -f "^/Applications/Oscairn\.app/Contents/MacOS/$prog([[:space:]]|$)" 2> /dev/null || true
done
exit 0
EOF
chmod +x "$work/app-scripts/preinstall"
package app "$stage/Oscairn.app" /Applications --scripts "$work/app-scripts"
package uninstaller "$here/Uninstall Oscairn.command" "/Library/Application Support/Oscairn"
choice app "Oscairn" "The Oscairn app, in Applications. Always installed." 'start_enabled="false"' app uninstaller

plugins="$stage/DAW Plugins"
if [ -e "$plugins/Oscairn.clap" ]; then
	package clap "$plugins/Oscairn.clap" /Library/Audio/Plug-Ins/CLAP
	choice clap "CLAP plugin" "Oscairn in DAWs that load CLAP plugins." "" clap
fi
if [ -e "$plugins/Oscairn.vst3" ]; then
	package vst3 "$plugins/Oscairn.vst3" /Library/Audio/Plug-Ins/VST3
	choice vst3 "VST3 plugin" "Oscairn in DAWs that load VST3 plugins." "" vst3
fi
if [ -e "$plugins/Oscairn.component" ]; then
	# The system lists a new Audio Unit once its registrar starts again.
	mkdir "$work/scripts"
	printf '#!/bin/sh\nkillall -9 AudioComponentRegistrar 2> /dev/null || true\n' > "$work/scripts/postinstall"
	chmod +x "$work/scripts/postinstall"
	package au "$plugins/Oscairn.component" /Library/Audio/Plug-Ins/Components --scripts "$work/scripts"
	choice au "Audio Unit" "Oscairn in Logic Pro, GarageBand and other DAWs that load Audio Units." "" au
fi

cat > "$work/resources/conclusion.txt" << EOF
Oscairn is in your Applications folder. A DAW finds the plugins you chose when it next scans for plugins.

To add a plugin format later, run this installer again. To remove one, or everything, open
/Library/Application Support/Oscairn/Uninstall Oscairn.command
EOF
cat > "$work/distribution.xml" << EOF
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
	<title>Oscairn</title>
	<options customize="always" require-scripts="false" hostArchitectures="arm64"/>
	<domains enable_localSystem="true"/>
	<volume-check><allowed-os-versions><os-version min="13.3"/></allowed-os-versions></volume-check>
	<conclusion file="conclusion.txt"/>
	<choices-outline>$lines</choices-outline>
	$choices
	$refs
	<pkg-ref id="org.oscairn.installer.app"><must-close><app id="$bundle_id"/></must-close></pkg-ref>
</installer-gui-script>
EOF

identity=${OSCAIRN_INSTALLER_SIGN_IDENTITY:-}
productbuild --quiet --distribution "$work/distribution.xml" --package-path "$work/packages" --resources "$work/resources" \
	${identity:+--sign "$identity" --timestamp} "$out"
if [ -n "$identity" ] && [ -n "${OSCAIRN_NOTARY_PROFILE:-}" ]; then
	xcrun notarytool submit "$out" --keychain-profile "$OSCAIRN_NOTARY_PROFILE" --wait
	xcrun stapler staple "$out"
fi
echo "$out ($(du -h "$out" | cut -f1)$([ -n "$identity" ] || echo ', unsigned'))"

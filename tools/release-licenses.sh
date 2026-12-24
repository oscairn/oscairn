# Sourced by tools/release-macos.sh and tools/release-linux.sh, from the repository's root:
# copy_licenses DIR DEPS puts Oscairn's license and the notices of what is built into the
# app (CREDITS.md says what and where) in DIR; DEPS is the build's _deps folder, where the
# fetched sources are (samplepack, and what carries the DAW plugin's formats).
copy_licenses() {
	licenses=$1 deps=$2
	cp LICENSE "$licenses/Oscairn-AGPL-3.0.txt"
	cp CREDITS.md "$licenses/CREDITS.md"
	cp core/clap-host/third_party/clap/LICENSE "$licenses/CLAP-MIT.txt"
	cp core/clap-ext/LICENSE "$licenses/oscairn-clap-MIT.txt"
	cp core/control/third_party/miniz/LICENSE "$licenses/miniz-MIT.txt"
	cp core/control/third_party/monocypher/LICENCE.md "$licenses/Monocypher-BSD-2-Clause-or-CC0.md"
	cp hosts/standalone/icons/LICENSE "$licenses/Lucide-ISC.txt"
	cp hosts/common/themes/oscairn-dark/fonts/OFL.txt "$licenses/Inter-OFL-1.1.txt"
	cp "$deps/samplepack-src/LICENSE" "$licenses/samplepack-MIT.txt"
	# The DAW plugin's VST3 and, on macOS, AU (OSCAIRN_DAW_FORMATS).
	if [ -d "$deps/clap_wrapper-src" ]; then
		cp "$deps/clap_wrapper-src/LICENSE" "$licenses/clap-wrapper-MIT.txt"
		cp "$deps/vst3sdk-src/LICENSE.txt" "$licenses/VST3-SDK-MIT.txt"
	fi
	if [ -d "$deps/audiounitsdk-src" ]; then cp "$deps/audiounitsdk-src/LICENSE.txt" "$licenses/AudioUnitSDK-Apache-2.0.txt"; fi
}

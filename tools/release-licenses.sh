# Sourced by tools/release-macos.sh, tools/release-linux.sh and CI's Windows package, from the
# repository's root: copy_licenses DIR BUILD puts Oscairn's license and the notices of what is
# built into the app (CREDITS.md says what and where) in DIR; BUILD is the build folder, whose
# _deps has the fetched sources (samplepack, and what carries the DAW plugin's formats) and whose
# crate-licenses the license of every linked Rust crate (os/scripts/crate-licenses.py).
copy_licenses() {
	licenses=$1 deps=$2/_deps
	cp "$2/crate-licenses/Rust-crates.txt" "$2/crate-licenses/Rust-standard-library.html" "$licenses/"
	cp LICENSE "$licenses/Oscairn-AGPL-3.0.txt"
	cp CREDITS.md "$licenses/CREDITS.md"
	cp core/clap-host/third_party/clap/LICENSE "$licenses/CLAP-MIT.txt"
	cp core/clap-ext/LICENSE "$licenses/oscairn-clap-MIT.txt"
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

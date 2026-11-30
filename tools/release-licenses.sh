# Sourced by tools/release-macos.sh and tools/release-linux.sh, from the repository's root:
# copy_licenses DIR DEPS puts Oscairn's license and the notices of what is built into the
# app (CREDITS.md says what and where) in DIR; DEPS is the build's _deps folder, where the
# fetched sources are (samplepack, and JUCE for the Modular instrument).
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
	# The Modular instrument's JUCE (the modules it links: core, audio basics, data structures), and what juce_core carries of others.
	juce=$deps/juce-src
	if [ -d "$juce" ]; then
		cp "$juce/LICENSE.md" "$licenses/JUCE.md"
		cp "$juce/JUCE.spdx.json" "$licenses/JUCE.spdx.json"
		mkdir "$licenses/JUCE"
		cp "$juce/modules/juce_core/zip/zlib/LICENSE" "$licenses/JUCE/zlib.txt"
	fi
}

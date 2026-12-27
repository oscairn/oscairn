#!/bin/sh
# Fails, printing each file:line, when anything the build uses has JUCE: an #include naming juce
# or juce:: in a source file, or juce outside a comment in a CMake file.
# plugins/modular is only kept until it is in its own repository (#441); no build adds its C++, which is kept as the
# reference the Rust port's tests are recorded from (modular/rust/tests/record.sh, #451).
set -eu

cd "$(dirname "$0")/.."

# Tracked files, so a build folder is not read.
sources=$(git grep -nIiE -e '^[[:space:]]*#[[:space:]]*include[[:space:]]*[<"][^>"]*juce' -e 'juce::' \
	-- '*.h' '*.hpp' '*.c' '*.cpp' '*.mm' '*.m' ':!plugins/modular' || true)
cmake=$(git grep -nIi juce -- '*CMakeLists.txt' '*.cmake' ':!plugins/modular' \
	| grep -vE '^[^:]*:[0-9]+:[[:space:]]*#' || true)

found=$(printf '%s\n%s\n' "$sources" "$cmake" | sed '/^$/d')
if [ -n "$found" ]; then
	printf '%s\n' "$found"
	echo "Oscairn's build must stay free of JUCE; a plugin that needs it has its own repository." >&2
	exit 1
fi

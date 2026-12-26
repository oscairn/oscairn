#!/bin/sh
# Installs a finished Linux release as a user does (docs/desktop-installer.md), in a scratch home folder: every format,
# then one of them, then nothing. The release workflow runs it.
#
#   tools/installer/check-linux-release.sh TARBALL VALIDATOR
#
# VALIDATOR is Steinberg's, from the release's build: a VST3 host that searches the system's plugin folders itself.
set -eu

fail() { echo "check-linux-release: $*" >&2; exit 1; }

[ $# = 2 ] || fail "usage: tools/installer/check-linux-release.sh TARBALL VALIDATOR"
tarball=$1 validator=$(realpath "$2")
work=$(realpath "$(mktemp -d)")
trap 'rm -rf "${work:?}"' EXIT
export HOME="$work/home"
unset XDG_DATA_HOME
mkdir "$HOME" "$work/unpacked"
tar -C "$work/unpacked" -xzf "$tarball"

found() { # the installed plugins, as a DAW looks for them
	if "$validator" -list | grep -qF "$HOME/.vst3/Oscairn.vst3"; then echo vst3; fi
	if [ -f "$HOME/.clap/Oscairn.clap" ] && [ -x "$HOME/.clap/oscairn-plugin-worker" ]; then echo clap; fi
}
expect() { # WHAT FOUND
	[ "$(found | tr '\n' ' ')" = "$2" ] || fail "$1: found \"$(found | tr '\n' ' ')\", not \"$2\""
}

sh "$work"/unpacked/*/install.sh
expect "every format" "vst3 clap "
[ -x "$HOME/.local/bin/oscairn-ui" ] || fail "the app was not installed"
"$validator" "$HOME/.vst3/Oscairn.vst3" > "$work/log" 2>&1 || { cat "$work/log"; fail "the installed VST3 does not pass the validator"; }
rm -rf "$work/unpacked" # the installed copy alone changes the formats
app=$HOME/.local/opt/oscairn
"$app/install.sh" --formats clap
expect "clap alone" "clap "
"$app/install.sh" --formats vst3
expect "vst3 alone" "vst3 "
"$app/install.sh" --remove
expect "removed" ""
[ ! -e "$app" ] && [ ! -L "$HOME/.local/bin/oscairn-ui" ] || fail "the app was not removed"
echo "$tarball installs, changes its formats and removes itself"

#!/bin/sh
# Installs Oscairn for this user, without root (docs/desktop-installer.md); the Linux tarball holds this as install.sh.
#
#   ./install.sh                      the app and every DAW plugin format
#   ./install.sh --formats clap,vst3  the app and only these formats (or none); one left out is removed
#   ./install.sh --remove             removes the app and the plugins, and keeps your data
#
# The app goes to ~/.local/opt/oscairn with this script in it, so formats can be changed there later.
set -eu

fail() { echo "install: $*" >&2; exit 1; }

put() { # FROM TO: a full copy first, then the swap, so a failed copy leaves the old one
	mkdir -p "$(dirname "$2")"
	rm -rf "${2:?}.new"
	cp -R "$1" "$2.new"
	rm -rf "${2:?}"
	mv "$2.new" "$2"
}

# In a function, so the shell has read it all before the folder it is in is replaced or removed.
main() {
	here=$(cd "$(dirname "$0")" && pwd)
	app=${HOME:?}/.local/opt/oscairn
	link=$HOME/.local/bin/oscairn-ui
	share=${XDG_DATA_HOME:-$HOME/.local/share}
	entry=$share/applications/oscairn.desktop
	icon=icons/hicolor/1024x1024/apps/oscairn.png

	remove=
	case ${1:-} in
		'')
			formats=
			for format in clap vst3; do [ ! -e "$here/daw-plugins/Oscairn.$format" ] || formats="$formats $format"; done
			;;
		--formats)
			[ $# = 2 ] && [ -n "$2" ] || fail "--formats takes clap, vst3, clap,vst3 or none"
			formats=$(echo "$2" | tr ',' ' ')
			[ "$2" != none ] || formats=
			;;
		--remove) formats= remove=1 ;;
		*) fail "usage: ./install.sh [--formats clap,vst3 | --formats none | --remove]" ;;
	esac
	for format in $formats; do
		[ -e "$here/daw-plugins/Oscairn.$format" ] || fail "$here/daw-plugins has no format $format"
	done

	if [ -z "$remove" ]; then
		[ -x "$here/bin/oscairn-ui" ] || fail "$here has no bin/oscairn-ui"
		[ "$here" = "$app" ] || put "$here" "$app"
		mkdir -p "$(dirname "$link")" "$(dirname "$entry")" "$(dirname "$share/$icon")"
		ln -sf "$app/bin/oscairn-ui" "$link"
		cp "$app/share/$icon" "$share/$icon"
		# By its full path: a desktop's PATH may not have ~/.local/bin.
		{ grep -v '^Exec=' "$app/share/applications/oscairn.desktop"; echo "Exec=\"$app/bin/oscairn-ui\""; } > "$entry"
		echo "Oscairn is in $app and in the desktop's menu; $link starts it."
	fi
	worker=$app/daw-plugins/oscairn-plugin-worker # Oscairn.clap's, a file, so beside it (the VST3 has its own inside)
	case " $formats " in
		*" clap "*) [ ! -e "$worker" ] || put "$worker" "$HOME/.clap/oscairn-plugin-worker" ;;
		*) rm -f "$HOME/.clap/oscairn-plugin-worker" ;;
	esac
	for format in clap vst3; do
		plugin=$HOME/.$format/Oscairn.$format
		case " $formats " in
			*" $format "*) put "$app/daw-plugins/Oscairn.$format" "$plugin"; echo "Installed $plugin" ;;
			*) if [ -e "$plugin" ]; then rm -rf "${plugin:?}"; echo "Removed $plugin"; fi ;;
		esac
	done
	if [ -n "$remove" ]; then
		[ "$(readlink "$link" || true)" != "$app/bin/oscairn-ui" ] || rm "$link"
		rm -f "$entry" "$share/$icon"
		rm -rf "${app:?}"
		echo "Removed Oscairn. Your Performances, libraries and settings stay in $share/oscairn and ~/.config/Oscairn."
	fi
}
main "$@"

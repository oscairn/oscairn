#!/bin/sh
# Runs COMMAND (a shell without one) in the Oscairn bundle this script sits in, on the running
# system's kernel (docs/fantom-0.md). Run as root. It first mounts what programs in the bundle
# need under the bundle: the system's /proc, /sys, /dev, /dev/pts and /dev/shm, a tmpfs of its
# own on /run and /tmp, and the system's /run/udev on its /run/udev. A mount already there is kept, so it can run again while the bundle
# is in use. Nothing else outside the bundle changes; stop-chroot.sh unmounts them.
#
# The user's content (RFC 0028): when the file data-folder in the boot folder (/home/root/oscairn-boot)
# names a folder outside the bundle, that folder is mounted as the bundle's data folder,
# root/.local/share/oscairn, so every bundle uses the one folder and an update replaces none of it.
# It fails, starting nothing, when the folder is not there or the bundle's own holds content, which
# the mount would hide. Without the file the data folder is the bundle's own.
#
# USB drives: the system's /run/media, where it mounts them (sda1), is mounted on the bundle's with
# what is mounted there, as a slave: a drive plugged in or pulled out later comes and goes in the
# bundle too, and nothing unmounted in the bundle is unmounted in the system. What is not a USB disk
# there, the instrument's own boot partition above all, is taken out of the bundle's.
#
#   ./start-chroot.sh [COMMAND [ARGUMENTS...]]
set -eu
root=$(cd -P "$(dirname "$0")" && pwd -P) # the real folder: /proc/mounts names it so, never the oscairn-current link

mounted() { grep -q "^[^ ]* $root$1 " "${OSCAIRN_PROC:-/proc}/mounts"; } # OSCAIRN_PROC: a stand-in for a test
for d in /proc /sys /dev /dev/pts /dev/shm; do
	if [ -d "$d" ] && ! mounted "$d"; then
		mkdir -p "$root$d"
		mount --bind "$d" "$root$d"
	fi
done
for d in /run /tmp; do
	mounted "$d" || mount -t tmpfs -o mode=1777,nosuid,nodev tmpfs "$root$d"
done
# The system's udev database, in which the X server's libinput finds the touch screen's
# properties; without it libinput refuses the device.
if [ -d /run/udev ] && ! mounted /run/udev; then
	mkdir -p "$root/run/udev"
	mount --bind /run/udev "$root/run/udev"
fi
media=${OSCAIRN_MEDIA:-/run/media} # a stand-in for a test
if ! mounted /run/media; then
	mkdir -p "$media" "$root/run/media" # the system makes its own only with the first drive
	if mount --rbind "$media" "$root/run/media" && mount --make-rslave "$root/run/media"; then
		# Deepest first; a space in a path is \040 in the mount table.
		grep " $root/run/media/" "${OSCAIRN_PROC:-/proc}/mounts" | grep -v '^/dev/sd' | sort -r -k 2,2 | while read -r device at rest; do
			umount "$(printf '%b' "$at")" || echo "start-chroot.sh: $device stays mounted on $at" >&2
		done
	else
		echo "start-chroot.sh: mounting $media in the bundle failed: USB drives may not show there" >&2
	fi
fi

data=/root/.local/share/oscairn named=${OSCAIRN_BOOT_DIR:-/home/root/oscairn-boot}/data-folder
if [ -e "$named" ] && ! mounted "$data"; then
	outside=$(head -n 1 "$named")
	case "$outside" in
	"$root"/*) echo "start-chroot.sh: $outside ($named) is inside the bundle" >&2; exit 1 ;;
	/*) ;;
	*) echo "start-chroot.sh: $named does not name a folder" >&2; exit 1 ;;
	esac
	[ -d "$outside" ] || { echo "start-chroot.sh: the data folder $outside ($named) is not there" >&2; exit 1; }
	mkdir -p "$root$data"
	if [ -n "$(ls -A "$root$data")" ]; then
		echo "start-chroot.sh: the bundle's own data folder $root$data holds content, which $outside would hide; move it there first" >&2
		exit 1
	fi
	mount --bind "$outside" "$root$data"
fi

[ $# -gt 0 ] || set -- /bin/sh
# The bundle's own environment, none of the system's (its library paths above all).
exec chroot "$root" /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root TERM="${TERM:-linux}" "$@"

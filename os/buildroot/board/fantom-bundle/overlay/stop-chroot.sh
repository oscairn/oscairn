#!/bin/sh
# Unmounts what start-chroot.sh mounted under the Oscairn bundle this script sits in. Run as
# root, after every program in the bundle has stopped: a mount still in use is left and named,
# and the script exits 1.
#
#   ./stop-chroot.sh
set -u
root=$(cd -P "$(dirname "$0")" && pwd -P) # the real folder: /proc/mounts names it so, never the oscairn-current link

status=0
mounts=${OSCAIRN_PROC:-/proc}/mounts # OSCAIRN_PROC: a stand-in for a test
# The USB drives' folder and the drives in it, deepest first. Only as a slave: unmounted in a shared
# one, a drive would be unmounted in the system too. A space in a path is \040 in the mount table.
if grep -q "^[^ ]* $root/run/media " "$mounts" && mount --make-rslave "$root/run/media"; then
	grep "^[^ ]* $root/run/media/" "$mounts" | sort -r -k 2,2 | while read -r device at rest; do umount "$(printf '%b' "$at")"; done
fi
# The user's data folder first: with it gone, nothing done to the bundle afterward reaches the content.
for d in /root/.local/share/oscairn /tmp /run/media /run/udev /run /dev/shm /dev/pts /dev /sys /proc; do
	if grep -q "^[^ ]* $root$d " "$mounts"; then
		umount "$root$d" || { echo "stop-chroot.sh: $root$d is still in use" >&2; status=1; }
	fi
done
exit $status

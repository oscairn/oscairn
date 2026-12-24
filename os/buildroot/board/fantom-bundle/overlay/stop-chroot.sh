#!/bin/sh
# Unmounts what start-chroot.sh mounted under the Oscairn bundle this script sits in. Run as
# root, after every program in the bundle has stopped: a mount still in use is left and named,
# and the script exits 1.
#
#   ./stop-chroot.sh
set -u
root=$(cd -P "$(dirname "$0")" && pwd -P) # the real folder: /proc/mounts names it so, never the oscairn-current link

status=0
# The user's data folder first: with it gone, nothing done to the bundle afterward reaches the content.
for d in /root/.local/share/oscairn /tmp /run/udev /run /dev/shm /dev/pts /dev /sys /proc; do
	if grep -q "^[^ ]* $root$d " "${OSCAIRN_PROC:-/proc}/mounts"; then # OSCAIRN_PROC: a stand-in for a test
		umount "$root$d" || { echo "stop-chroot.sh: $root$d is still in use" >&2; status=1; }
	fi
done
exit $status

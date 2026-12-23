#!/bin/sh
# start-chroot.sh and stop-chroot.sh off the unit (#836): the system's USB drives in the bundle, with
# stand-ins for mount, umount and chroot that keep a stand-in /proc/mounts.
#   fantom_chroot.sh OVERLAY_DIR
set -u
overlay=$1 fail=0
check() { if eval "$2"; then echo "ok: $1"; else echo "FAIL: $1"; fail=1; fi; }
t=$(cd -P "$(mktemp -d)" && pwd -P)
[ -n "$t" ] && [ "$t" != / ] || exit 1
trap 'rm -rf "${t:?}"' EXIT
export OSCAIRN_PROC="$t/proc" OSCAIRN_MEDIA="$t/media"
b=$t/bundle m=$t/bundle/run/media table=$t/proc/mounts
mkdir -p "$b/run" "$b/tmp" "$t/proc" "$t/bin"
cp "$overlay/start-chroot.sh" "$overlay/stop-chroot.sh" "$b/"

# --rbind brings the system's own mounts along (host: device, name). umount says what is not mounted, and what is busy
# for the mounts in it. Every call is a line of ran.
cat > "$t/bin/mount" <<'EOS'
#!/bin/sh
echo "mount $*" >> "$OSCAIRN_PROC/ran"
[ ! -e "$OSCAIRN_PROC/no$1" ] || exit 1
for at; do :; done
case "$1" in --make-*) exit 0 ;; esac
echo "dev $at fs rw 0 0" >> "$OSCAIRN_PROC/mounts"
[ "$1" != --rbind ] || while read -r device name; do printf '%s\n' "$device $at/$name fs rw 0 0"; done < "$OSCAIRN_PROC/host" >> "$OSCAIRN_PROC/mounts"
EOS
cat > "$t/bin/umount" <<'EOS'
#!/bin/sh
echo "umount $1" >> "$OSCAIRN_PROC/ran"
case "$1" in *\\*) exit 1 ;; esac # a path as the table writes it, not the folder's
at=$(printf '%s' "$1" | sed 's/ /\\040/g')
grep -qF " $at/" "$OSCAIRN_PROC/mounts" && exit 1
grep -qF " $at " "$OSCAIRN_PROC/mounts" || exit 1
grep -vF " $at " "$OSCAIRN_PROC/mounts" > "$OSCAIRN_PROC/m"; mv "$OSCAIRN_PROC/m" "$OSCAIRN_PROC/mounts"
EOS
printf '#!/bin/sh\necho "in $1"\n' > "$t/bin/chroot"
chmod +x "$t/bin"/*
PATH=$t/bin:$PATH; export PATH
clean() { : > "$table"; : > "$t/proc/ran"; rm -rf "${OSCAIRN_MEDIA:?}" "$t/proc/no--make-rslave" "$t/proc/no--rbind"; }
at() { grep -n -x -F "$1" "$t/proc/ran" | head -n 1 | cut -d: -f1; }

printf '%s\n' '/dev/mmcblk2p1 mmcblk2p1' '/dev/sda1 sda1' '/dev/sdb1 My\040Stick' '/dev/mmcblk2p2 mmcblk2p2' > "$t/proc/host"
clean; out=$("$b/start-chroot.sh" true 2>&1); status=$?
check "it starts, and makes the system's folder when no drive has yet" "[ $status = 0 ] && [ \"\$out\" = 'in $b' ] && [ -d '$OSCAIRN_MEDIA' ]"
check "the folder is mounted with the drives in it, then made a slave, on the bundle's own /run" "[ \"\$(at 'mount --rbind $OSCAIRN_MEDIA $m')\" -lt \"\$(at 'mount --make-rslave $m')\" ] && [ \"\$(at 'mount -t tmpfs -o mode=1777,nosuid,nodev tmpfs $b/run')\" -lt \"\$(at 'mount --rbind $OSCAIRN_MEDIA $m')\" ]"
check "the USB drives stay" "grep -q ' $m/sda1 ' '$table' && grep -qF ' $m/My\\040Stick ' '$table'"
check "the instrument's own partitions go, once nothing done there reaches the system" "! grep -q mmcblk '$table' && [ \"\$(at 'mount --make-rslave $m')\" -lt \"\$(at 'umount $m/mmcblk2p1')\" ]"
"$b/start-chroot.sh" true > /dev/null 2>&1
check "started again: mounted once" "[ \"\$(grep -c -- --rbind '$t/proc/ran')\" = 1 ]"

echo "/dev/sdc1 $m/sdc1 fs rw 0 0" >> "$table" # plugged in since
: > "$t/proc/ran"; out=$("$b/stop-chroot.sh" 2>&1); status=$?
check "the stop unmounts everything, a drive plugged in since and a name with a space too" "[ $status = 0 ] && [ -z \"\$out\" ] && [ ! -s '$table' ]"
check "as a slave before any drive is unmounted" "[ \"\$(at 'mount --make-rslave $m')\" -lt \"\$(at 'umount $m/sda1')\" ]"

clean; "$b/start-chroot.sh" true > /dev/null 2>&1; : > "$t/proc/ran"; : > "$t/proc/no--make-rslave"
out=$("$b/stop-chroot.sh" 2>&1); status=$?
check "not a slave: the stop leaves the drives, says so and fails" "[ $status = 1 ] && ! grep -q 'umount $m/' '$t/proc/ran' && grep -q ' $m/sda1 ' '$table' && echo \"\$out\" | grep -q '$m is still in use'"

clean; : > "$t/proc/no--make-rslave"; out=$("$b/start-chroot.sh" true 2>&1); status=$?
check "not a slave at the start: it goes on, says so and unmounts nothing" "[ $status = 0 ] && echo \"\$out\" | grep -q 'USB drives may not show' && ! grep -q umount '$t/proc/ran'"
clean; : > "$t/proc/no--rbind"; out=$("$b/start-chroot.sh" true 2>&1); status=$?
check "no --rbind: Oscairn starts without USB drives" "[ $status = 0 ] && echo \"\$out\" | grep -q 'USB drives may not show' && echo \"\$out\" | grep -q '^in $b'"
exit $fail

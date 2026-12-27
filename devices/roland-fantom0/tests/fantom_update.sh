#!/bin/sh
# Updates on the FANTOM off the unit (RFC 0028, #218, #220; Linux): start-chroot.sh and stop-chroot.sh with
# the user's content in a folder outside the bundle, with stand-ins for mount, umount and chroot; and
# oscairn-fantom-boot trying a new bundle at power-on, with stand-ins for the bundles' start and stop; and
# oscairn-fantom-update serve, which does what Settings asks for, with a stand-in for oscairn-update. The
# content folder's names, bytes, inodes and times are compared at the end of each half.
#   fantom_update.sh SCRIPTS_DIR OVERLAY_DIR
set -u
scripts=$1 overlay=$2 fail=0
check() { if eval "$2"; then echo "ok: $1"; else echo "FAIL: $1"; fail=1; fi; }
t=$(cd -P "$(mktemp -d)" && pwd -P)
[ -n "$t" ] && [ "$t" != / ] || exit 1
trap 'kill ${boot:-} ${serve:-} 2>/dev/null; rm -rf "${t:?}"' EXIT
export OSCAIRN_PROC="$t/proc" OSCAIRN_MEDIA="$t/media" OSCAIRN_BOOT_DIR="$t/oscairn-boot" OSCAIRN_BOOT_RUN="$t/run"
data=$t/oscairn-data inside=root/.local/share/oscairn
mkdir -p "$t/proc" "$t/bin" "$t/run" "$OSCAIRN_BOOT_DIR" "$data/Performances/Gig" "$data/Libraries/l" "$data/recordings"
echo performance > "$data/Performances/Gig/performance.json"; echo item > "$data/Libraries/l/item"
echo take > "$data/recordings/take.wav"; echo '{"trust":1}' > "$data/trust.json"; echo '{}' > "$data/audio.json"
snap() { ( cd "$1" && find . -exec stat -c '%n %i %Y %s' {} + | sort && find . -type f -exec cksum {} + | sort ); }
before=$(snap "$data")
kept() { [ "$(snap "$data")" = "$before" ]; }

# A bind of the content shows as a link in the mount point's place; every mount is a line of the stand-in /proc/mounts.
cat > "$t/bin/mount" <<'EOS'
#!/bin/sh
[ "$1" != --bind ] || case "$3" in */root/.local/share/oscairn) rmdir "$3" && ln -s "$2" "$3" ;; esac
for at; do :; done
echo "dev $at fs rw 0 0" >> "$OSCAIRN_PROC/mounts"
EOS
cat > "$t/bin/umount" <<'EOS'
#!/bin/sh
echo "$1" >> "$OSCAIRN_PROC/umounts"
[ ! -L "$1" ] || { rm "$1" && mkdir "$1"; }
grep -v " $1 " "$OSCAIRN_PROC/mounts" > "$OSCAIRN_PROC/m"; mv "$OSCAIRN_PROC/m" "$OSCAIRN_PROC/mounts"
EOS
printf '#!/bin/sh\necho "in $1"\n' > "$t/bin/chroot"
chmod +x "$t/bin"/*
PATH=$t/bin:$PATH; export PATH
b=$t/oscairn-1
mkdir -p "$b/run" "$b/tmp"
cp "$overlay/start-chroot.sh" "$overlay/stop-chroot.sh" "$b/"
clean() { : > "$t/proc/mounts"; : > "$t/proc/umounts"; rm -rf "${b:?}/root"; rm -f "$OSCAIRN_BOOT_DIR/userdata"; }

clean; out=$("$b/start-chroot.sh" true 2>&1); status=$?
check "no folder named: the bundle's own data folder, nothing mounted on it" "[ $status = 0 ] && [ \"\$out\" = 'in $b' ] && ! grep -q '$inside' '$t/proc/mounts' && [ ! -e '$b/$inside' ]"
clean; echo "$data" > "$OSCAIRN_BOOT_DIR/userdata"
"$b/start-chroot.sh" true > /dev/null 2>&1 && "$b/start-chroot.sh" true > /dev/null 2>&1; status=$?
check "a folder named: mounted once, its content seen in the bundle" "[ $status = 0 ] && [ \"\$(grep -c ' $b/$inside ' '$t/proc/mounts')\" = 1 ] && [ \"\$(cat '$b/$inside/trust.json')\" = '{\"trust\":1}' ]"
"$b/stop-chroot.sh"; status=$?
check "the stop unmounts it before anything else, and the bundle's own is empty again" "[ $status = 0 ] && [ \"\$(head -n 1 '$t/proc/umounts')\" = '$b/$inside' ] && [ ! -s '$t/proc/mounts' ] && [ ! -L '$b/$inside' ] && [ -z \"\$(ls -A '$b/$inside')\" ]"
refused() { out=$("$b/start-chroot.sh" true 2>&1); status=$?; [ $status = 1 ] && echo "$out" | grep -q "$1" && ! echo "$out" | grep -q '^in ' && ! grep -q "$inside" "$t/proc/mounts"; }
clean; echo "$data" > "$OSCAIRN_BOOT_DIR/userdata"; mkdir -p "$b/$inside"; echo mine > "$b/$inside/audio.json"
check "content in the bundle's own folder too: refused, neither hidden nor changed" "refused 'holds content' && [ \"\$(cat '$b/$inside/audio.json')\" = mine ]"
for bad in "$t/none" "." "" "$b/run"; do
	clean; echo "$bad" > "$OSCAIRN_BOOT_DIR/userdata"
	check "userdata naming '${bad#"$t"/}': refused" "refused start-chroot.sh && [ ! -e '$t/none' ]"
done
clean; rm -rf "${b:?}"
check "the bundle deleted: the content is as it was" "kept"

# Two bundles: 1 runs, 2 is the update. A start logs, writes the engine's process (pid 4242; its bundle's name in
# engine) and does what the files beside it ask for.
bundle() {
	mkdir -p "$t/$1/var/oscairn/run"
	cp "$scripts/oscairn-fantom-boot" "$t/$1/"
	cat > "$t/$1/oscairn-fantom-start" <<'EOS'
#!/bin/sh
d=$(cd "$(dirname "$0")" && pwd -P)
echo "$(basename "$d") start $*" >> "$OSCAIRN_BOOT_RUN/ran"
rm -f "$d/var/oscairn/run/stopped"
[ ! -e "$d/hangs" ] || exec sleep 30
[ ! -e "$d/fails" ] || exit 1
rm -rf "$OSCAIRN_PROC/500"
mkdir -p "$OSCAIRN_PROC/4242" && echo oscairn-engine > "$OSCAIRN_PROC/4242/comm"
basename "$d" > "$OSCAIRN_BOOT_RUN/engine"
[ ! -e "$d/no-ui" ] || echo token > "$d/var/oscairn/run/ui.keeper"
[ ! -e "$d/crashes" ] || ( exec > /dev/null 2>&1; sleep 0.5; rm -rf "$OSCAIRN_PROC/4242" ) &
[ ! -e "$d/stopped-by-hand" ] || { : > "$d/var/oscairn/run/stopped"; rm -rf "$OSCAIRN_PROC/4242"; mkdir -p "$OSCAIRN_PROC/4243"; echo oscairn-panel-h > "$OSCAIRN_PROC/4243/comm"; }
exit 0
EOS
	cat > "$t/$1/oscairn-fantom-stop" <<'EOS'
#!/bin/sh
d=$(cd "$(dirname "$0")" && pwd -P)
echo "$(basename "$d") stop $*" >> "$OSCAIRN_BOOT_RUN/ran"
: > "$d/var/oscairn/run/stopped"
rm -rf "$OSCAIRN_PROC/4242"
EOS
	chmod +x "$t/$1"/oscairn-*
}
export OSCAIRN_KEY_HELD="sh -c 'exit 1'" OSCAIRN_BOOT_POLL=0.1 OSCAIRN_TRIAL_SECS=2 OSCAIRN_BOOT_LIMIT=2 OSCAIRN_PANEL_DEVICE="$t/panel"
note() { cat "$OSCAIRN_BOOT_DIR/$1" 2>/dev/null; }
link() { readlink "$t/oscairn-current"; }
power_off() { [ -z "${boot:-}" ] || { kill -9 $boot; wait $boot; } 2>/dev/null; boot=""; : > "$t/out"; rm -rf "$t/proc"/4* "$t/proc/500" "$t/run"/*; } # out emptied: settled() must not read the last power-on's
# A unit with 1 in use and 2 to be tried.
fresh() {
	power_off; rm -rf "$t/oscairn-1" "$t/oscairn-2" "$OSCAIRN_BOOT_DIR"; mkdir "$OSCAIRN_BOOT_DIR"
	bundle oscairn-1; bundle oscairn-2
	ln -sfn oscairn-1 "$t/oscairn-current"
	echo oscairn-2 > "$OSCAIRN_BOOT_DIR/update-next"
}
# Until the boot script stays with what it started, or ends.
settled() { i=0; until grep -q 'Oscairn runs; staying\|staying while the panel' "$t/out" || ! kill -0 $boot 2>/dev/null || [ $i -ge 150 ]; do sleep 0.1; i=$((i + 1)); done; }
# A power-on, as go.sh does it.
power_on() { power_off; "$t/oscairn-current/oscairn-fantom-boot" > "$t/out" 2>&1 & boot=$!; settled; }
ran() { [ "$(tr '\n' ',' < "$t/run/ran")" = "$1" ]; }
stays() { kill -0 $boot 2>/dev/null && [ "$(cat "$t/run/engine")" = "$1" ]; }
script() { tr '\0' ' ' < /proc/$boot/cmdline; }

fresh; power_on
check "an update that runs is kept: started once in this one's place, the link moved to it, its own script staying" "stays oscairn-2 && ran 'oscairn-2 start --cold,' && [ \"\$(link)\" = oscairn-2 ] && script | grep -q 'oscairn-2/oscairn-fantom-boot --supervise'"
check "what came of it is written, the old bundle named as the spare, no mark left" "[ \"\$(note update-result)\" = 'ok oscairn-2' ] && [ \"\$(note update-spare)\" = oscairn-1 ] && [ -z \"\$(ls '$OSCAIRN_BOOT_DIR' | grep -e next -e trying -e attempt)\" ]"
power_on
check "the power-on after it starts it alone" "stays oscairn-2 && ran 'oscairn-2 start --cold,'"
# A mv without -T (it is not POSIX): the link still moves, and the spare is written whole.
printf '#!/bin/sh\nfor a; do case "$a" in -*T*) echo "mv: invalid option -- T" >&2; exit 1 ;; esac; done\nexec %s "$@"\n' "$(command -v mv)" > "$t/bin/mv"; chmod +x "$t/bin/mv"
fresh; power_on
check "with a mv that has no -T an update is kept the same" "stays oscairn-2 && [ \"\$(link)\" = oscairn-2 ] && [ \"\$(note update-spare)\" = oscairn-1 ] && [ ! -e '$t/oscairn-current.new' ] && [ ! -e '$OSCAIRN_BOOT_DIR/update-spare.new' ]"
rm "$t/bin/mv"
gives_up() { # what, why
	power_on
	check "$1: stopped, and this bundle started in the same boot" "stays oscairn-1 && ran 'oscairn-2 start --cold,oscairn-2 stop ,oscairn-1 start --cold,' && [ \"\$(link)\" = oscairn-1 ]"
	check "$1: said so, the failed bundle the spare, not tried again" "[ \"\$(note update-result)\" = 'failed oscairn-2: $2' ] && [ \"\$(note update-spare)\" = oscairn-2 ] && [ ! -e '$OSCAIRN_BOOT_DIR/update-next' ] && [ ! -e '$OSCAIRN_BOOT_DIR/update-trying' ]"
	power_on
	check "$1: the next power-on starts this bundle alone" "stays oscairn-1 && ran 'oscairn-1 start --cold,'"
}
fresh; : > "$t/oscairn-2/fails"; gives_up "an update that does not start" "it did not start"
fresh; : > "$t/oscairn-2/hangs"; gives_up "an update whose start hangs" "it did not start"
fresh; : > "$t/oscairn-2/crashes"; gives_up "an update whose engine ends within the trial" "it did not keep running"
fresh; : > "$t/oscairn-2/no-ui"; gives_up "an update whose UI does not stay" "it did not keep running"
fresh; : > "$t/oscairn-2/stopped-by-hand"; power_on
check "an update stopped on purpose during its trial has not failed" "kill -0 $boot && [ \"\$(link)\" = oscairn-2 ] && ran 'oscairn-2 start --cold,'"

# The power cut in the middle of the trial.
fresh; OSCAIRN_TRIAL_SECS=30 "$t/oscairn-current/oscairn-fantom-boot" > "$t/out" 2>&1 & boot=$!
i=0; until [ -e "$t/run/engine" ] || [ $i -ge 80 ]; do sleep 0.1; i=$((i + 1)); done
check "during the trial the link still names this bundle" "[ \"\$(cat '$t/run/engine')\" = oscairn-2 ] && [ \"\$(link)\" = oscairn-1 ] && [ -e '$OSCAIRN_BOOT_DIR/attempt' ]"
power_on
check "a power cut during the trial: the next power-on is this bundle's, not Roland's application's" "stays oscairn-1 && ran 'oscairn-1 start --cold,' && note update-result | grep -q '^failed oscairn-2: the instrument went off or hung' && [ \"\$(note update-spare)\" = oscairn-2 ]"
# And just after the link moved, before that was written down.
fresh; ln -sfn oscairn-2 "$t/oscairn-current"; mv "$OSCAIRN_BOOT_DIR/update-next" "$OSCAIRN_BOOT_DIR/update-trying"; echo oscairn-1 > "$OSCAIRN_BOOT_DIR/update-spare"; : > "$OSCAIRN_BOOT_DIR/attempt"
power_on
check "a power cut just after the switch: the update stays" "stays oscairn-2 && ran 'oscairn-2 start --cold,' && [ \"\$(note update-result)\" = 'ok oscairn-2' ] && [ \"\$(note update-spare)\" = oscairn-1 ]"

for bad in ../oscairn-2 oscairn-1 .hidden; do
	fresh; mkdir -p "$t/.hidden"; cp "$t/oscairn-2"/oscairn-* "$t/.hidden/"; echo "$bad" > "$OSCAIRN_BOOT_DIR/update-next"; power_on
	check "update-next naming $bad: this bundle starts, as its own and not on trial" "stays oscairn-1 && ran 'oscairn-1 start --cold,' && [ \"\$(link)\" = oscairn-1 ] && [ -z \"\$(ls '$OSCAIRN_BOOT_DIR' | grep update)\" ]"
done
fresh; rm -rf "$t/oscairn-2"; power_on
check "the update's bundle gone: this bundle starts" "stays oscairn-1 && ran 'oscairn-1 start --cold,' && note update-result | grep -q '^failed oscairn-2: it has no '"
fresh; "$t/oscairn-1/oscairn-fantom-boot" --dry-run > "$t/out" 2>&1
check "a dry run says it would try the update, and leaves it for later" "grep -q 'would try the update oscairn-2' '$t/out' && [ \"\$(note update-next)\" = oscairn-2 ] && [ \"\$(link)\" = oscairn-1 ]"
fresh; OSCAIRN_KEY_HELD="sh -c 'exit 0'" OSCAIRN_BOOT_RELEASE=1 "$t/oscairn-1/oscairn-fantom-boot" > "$t/out" 2>&1
check "TEMPO at power-on is Roland's application, the update left for later" "[ ! -e '$t/run/ran' ] && [ \"\$(note update-next)\" = oscairn-2 ]"

# Roland's application first (roland-first): the takeover tries the update with the warm start.
takeover() {
	power_off; mkdir -p "$t/proc/500/fd"; echo mi078 > "$t/proc/500/comm"; ln -s "$t/panel" "$t/proc/500/fd/3"
	OSCAIRN_TAKEOVER_SETTLE=0 "$t/oscairn-current/oscairn-fantom-boot" --takeover > "$t/out" 2>&1 & boot=$!; settled
}
fresh; takeover
check "the takeover tries it too, warm, and its script goes on as a takeover's" "stays oscairn-2 && ran 'oscairn-2 start ,' && [ \"\$(link)\" = oscairn-2 ] && script | grep -q -- '--supervise --takeover'"
fresh; : > "$t/oscairn-2/fails"; takeover
check "and gives it up for this bundle" "stays oscairn-1 && ran 'oscairn-2 start ,oscairn-2 stop ,oscairn-1 start ,' && [ \"\$(link)\" = oscairn-1 ]"
power_off

# Settings' updates: a word through the pipe, the answer in the file beside it, which the engine takes away as it asks.
u=$t/oscairn-1 run=$t/oscairn-1/var/oscairn/run
mkdir -p "$u/lib" "$u/usr/bin" "$u/etc/default" "$run"
cp "$scripts/oscairn-fantom-update" "$scripts/oscairn-fantom-stop" "$u/"
printf '#!/bin/sh\nexit 0\n' > "$u/stop-chroot.sh"
echo OSCAIRN_PROFILE=fantom-07 > "$u/etc/default/oscairn-engine"
printf '#!/bin/sh\nshift 2\nexec "$@"\n' > "$u/lib/ld-linux-aarch64.so.1"
cat > "$u/usr/bin/oscairn-update" <<'EOS'
#!/bin/sh
echo "$*" >> "$OSCAIRN_BOOT_RUN/asked"
while [ -e "$OSCAIRN_BOOT_RUN/slow" ]; do sleep 0.1; done
[ -e "$OSCAIRN_BOOT_RUN/dies" ] || echo '{"did":"it"}'
EOS
chmod +x "$u/stop-chroot.sh" "$u/lib"/* "$u/usr/bin/oscairn-update"
printf '/dev/sda1 /run/media/sda1 vfat rw 0 0\n/dev/sdb1 /run/media/my\\040drive vfat rw 0 0\n/dev/sda1 %s/run/media/sda1 vfat rw 0 0\n/dev/mmcblk0p1 /boot vfat rw 0 0\n' "$u" > "$t/proc/mounts"
answered() { i=0; until [ -e "$run/update.json" ] || [ $i -ge 50 ]; do sleep 0.1; i=$((i + 1)); done; [ -e "$run/update.json" ]; }
say() { timeout 5 sh -c 'echo "$1" > "$2"' say "$1" "$run/update"; } # a pipe nothing reads fails, not hangs
ask() { rm -f "$run/update.json"; say "$1" && answered; }
last() { tail -n 1 "$t/run/asked"; }
place="--device fantom-07 --base $t --boot $OSCAIRN_BOOT_DIR"
echo '{"did":"an earlier power-on"}' > "$run/update.json"; : > "$t/run/slow"
"$u/oscairn-fantom-update" serve & serve=$!
i=0; until [ -s "$t/run/asked" ] || [ $i -ge 50 ]; do sleep 0.1; i=$((i + 1)); done
check "an earlier power-on's answer is gone before the first one of this" "[ ! -e '$run/update.json' ]"
rm "$t/run/slow"
check "it says how things stand as it starts" "answered && [ \"\$(cat '$run/update.json')\" = '{\"did\":\"it\"}' ] && [ \"\$(last)\" = '--json $place status' ]"
check "a check asks the published address" "ask check && last | grep -q -- '^--json $place check https://'"
check "a look at the drives: each once, not again in the bundle, nor what is no drive" "ask look && [ \"\$(last)\" = '--json $place look /run/media/sda1 /run/media/my drive' ]"
check "a word that is none of its own runs nothing but the status" "ask 'install /x; touch $t/run/hacked' && [ \"\$(last)\" = '--json $place status' ] && [ ! -e '$t/run/hacked' ]"
: > "$t/run/dies"
check "no answer from the tool is an empty one, not a wait without end" "ask download && [ ! -s '$run/update.json' ]"
rm "$t/run/dies"
timeout 5 "$u/oscairn-fantom-update" serve; status=$?
check "a second one leaves the pipe to the first" "[ $status = 0 ] && [ \"\$(cat '$run/update.pid')\" = $serve ] && ask status"
: > "$t/run/slow"; rm -f "$run/update.json"; say usb
i=0; until last | grep -q ' usb ' || [ $i -ge 50 ]; do sleep 0.1; i=$((i + 1)); done
check "while it works there is no answer" "last | grep -q ' usb ' && [ ! -e '$run/update.json' ]"
"$u/oscairn-fantom-stop" > /dev/null 2>&1; rm "$t/run/slow"
i=0; while kill -0 $serve 2>/dev/null && [ $i -lt 30 ]; do sleep 0.1; i=$((i + 1)); done
check "oscairn-fantom-stop ends it, and nothing reads the pipe" "! kill -0 $serve 2>/dev/null && [ ! -e '$run/update.pid' ] && ! dd if=/dev/null of='$run/update' oflag=nonblock 2>/dev/null"
serve=""
sleep 30 & other=$!
echo $other > "$run/update.pid"; "$u/oscairn-fantom-stop" > /dev/null 2>&1
check "a pid from before a power cut, another program's now, is left alone" "kill -0 $other"
kill $other

check "the content is as it was after every trial" "kept"
exit $fail

#!/bin/sh
# oscairn-fantom-start, -stop and -boot off the unit (Linux: they read /proc): all parse, and
# their --dry-run, in a stand-in bundle with a temporary file as the panel's device, prints the
# steps with the profile's engine options and refuses while another process has the device open;
# boot, with stand-ins for oscairn-key-held's three answers and the one-shot file, picks Roland's
# application alone or schedules the takeover (a stand-in systemd-run), and its --takeover, on a
# stand-in /proc, waits for mi078 and its hold on the panel, starts warm, stays while the engine
# runs, stops what it started when it ends unasked (never starting mi078), and after
# oscairn-fantom-stop waits on the holder.
#   fantom_start.sh SCRIPTS_DIR [boot|supervisor|start]
# The slow sections run alone for a part (a ctest entry each, each under its time limit); without one, all of them.
set -u
scripts=$1
part=${2:-all}
want() { [ "$part" = all ] || [ "$part" = "$1" ]; }
# Waits (to 5 s) for a stand-in boot script, a child here, to end; false if it has not.
until_done() { i=0; while kill -0 $1 2>/dev/null && [ $i -lt 50 ]; do sleep 0.1; i=$((i + 1)); done; ! kill -0 $1 2>/dev/null; }
roland='go.sh runs /home/root/mi078'
fail=0
check() { if eval "$2"; then echo "ok: $1"; else echo "FAIL: $1"; fail=1; fi; }

for s in oscairn-fantom-start oscairn-fantom-stop oscairn-fantom-boot oscairn-fantom-restart; do
	check "$s parses" "sh -n '$scripts/$s'"
done

bundle=$(mktemp -d)
trap 'kill $holder ${watcher:-} 2>/dev/null; rm -rf "$bundle"' EXIT
cp "$scripts/oscairn-fantom-start" "$scripts/oscairn-fantom-stop" "$scripts/oscairn-fantom-boot" "$bundle/"
printf '#!/bin/sh\necho start-chroot ran >> "$(dirname "$0")/ran"\n' > "$bundle/start-chroot.sh"
printf '#!/bin/sh\necho stop-chroot ran >> "$(dirname "$0")/ran"\n' > "$bundle/stop-chroot.sh"
chmod +x "$bundle"/*
mkdir -p "$bundle/etc/default"
echo "OSCAIRN_ENGINE_ARGS='--output-device hw:1,0 --device-channels 6 --keyboard-device /dev/ttyGS0'" > "$bundle/etc/default/oscairn-engine"
export OSCAIRN_PANEL_DEVICE="$bundle/panel"
: > "$OSCAIRN_PANEL_DEVICE"
# None by default: the runner's own unit (a CI service) is not the unit's SSH.
export OSCAIRN_CGROUP="$bundle/cgroup"

# A start over SSH, in the unit systemd stops when the USB network adapter is pulled (#940), runs
# again in a scope of its own; the boot's units are kept, in either cgroup layout.
printf '#!/bin/sh\necho "$@" > "%s/scoped"\n' "$bundle" > "$bundle/systemd-run"; chmod +x "$bundle/systemd-run"
echo '1:name=systemd:/system.slice/system-oscairn\x2dssh.slice/oscairn-ssh@eth1.service' > "$bundle/cgroup"
OSCAIRN_SYSTEMD_RUN="$bundle/systemd-run" "$bundle/oscairn-fantom-start" --engine-only > /dev/null 2>&1; status=$?
check "started over SSH: run again in a scope of its own, with its options" "[ $status = 0 ] && grep -q -- '--scope .*--unit=oscairn-start-.* $bundle/oscairn-fantom-start --engine-only\$' '$bundle/scoped'"
out=$("$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "a dry run says so" "echo \"\$out\" | grep -q 'would run again in a scope of its own, out of oscairn-ssh@eth1.service'"
for u in '1:name=systemd:/system.slice/weston-term.service' '0::/system.slice/oscairn-takeover.service' '1:name=systemd:/system.slice/oscairn-start-1-2.scope'; do
	echo "$u" > "$bundle/cgroup"
	out=$("$bundle/oscairn-fantom-start" --dry-run 2>&1)
	check "kept in ${u##*/}" "! echo \"\$out\" | grep -q 'scope of its own'"
done
echo '0::/user.slice/user-0.slice/session-3.scope' > "$bundle/cgroup"
out=$("$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "a login session's scope is left too" "echo \"\$out\" | grep -q 'out of session-3.scope'"
rm -rf "$bundle/cgroup" "$bundle/scoped" "$bundle/var"

out=$("$bundle/oscairn-fantom-start" --dry-run 2>&1); status=$?
check "a dry run with the panel free succeeds" "[ $status = 0 ]"
check "it would start the holder on the device" "echo \"\$out\" | grep -q 'would run: $bundle/start-chroot.sh /usr/bin/oscairn-panel-holder $bundle/panel'"
check "and the engine with the profile's options, in its own session" "echo \"\$out\" | grep -q 'would run: $bundle/start-chroot.sh setsid env oscairn-engine-run --output-device hw:1,0 --device-channels 6 --keyboard-device /dev/ttyGS0'"
check "and changes nothing" "[ ! -e '$bundle/ran' ] && [ ! -e '$bundle/var' ]"
n() { echo "$out" | grep -n "$1" | head -n 1 | cut -d: -f1; }
check "the tickgen pids reset after Roland's application has gone and the holder started, before the engine" "[ -n \"\$(n 'oscairn-tickgen-reset')\" ] && [ \$(n 'is not running') -lt \$(n 'oscairn-tickgen-reset') ] && [ \$(n 'oscairn-panel-holder') -lt \$(n 'oscairn-tickgen-reset') ] && [ \$(n 'oscairn-tickgen-reset') -lt \$(n 'oscairn-engine-run') ]"
check "the panel there: nothing about it missing" "! echo \"\$out\" | grep -q 'is not here'"
if [ -e /sys/devices/system/cpu/cpufreq/policy0/scaling_governor ]; then
	check "a governor here: nothing about one missing" "! echo \"\$out\" | grep -q 'no CPU frequency governor'"
else
	check "no governor here: it says so" "echo \"\$out\" | grep -q 'no CPU frequency governor here: nothing to set'"
fi

# Signal 42 (Roland's tickgen sends it to a stale pid): a child the script starts, here a cat of
# /proc/PID/comm standing in, has it ignored (SigIgn bit 41, mask 0x20000000000).
mkdir "$bundle/fakebin"
printf '#!/bin/sh\nsed -n "s/^SigIgn:[[:space:]]*//p" /proc/self/status >> "%s/sigign"\nexec /bin/cat "$@"\n' "$bundle" > "$bundle/fakebin/cat"
chmod +x "$bundle/fakebin/cat"
PATH="$bundle/fakebin:$PATH" "$bundle/oscairn-fantom-start" --dry-run > /dev/null 2>&1
check "a child of the start script has signal 42 ignored" "[ -s '$bundle/sigign' ] && [ \$(( 0x\$(head -n 1 '$bundle/sigign') >> 41 & 1 )) = 1 ]"

cp "$bundle/etc/default/oscairn-engine" "$bundle/engine-defaults"
printf "OSCAIRN_HEADLESS=0\nOSCAIRN_PROFILE=fantom-07\n" >> "$bundle/etc/default/oscairn-engine"
# A profile with a screen: the Rust UI (docs/rust-ui.md).
out=$("$bundle/oscairn-fantom-start" --dry-run 2>&1); status=$?
check "a profile with a screen: the engine alone, then the Rust UI" "[ $status = 0 ] && echo \"\$out\" | grep -q '/usr/bin/oscairn-ui --profile fantom-07 --socket /run/oscairn/engine.sock' && ! echo \"\$out\" | grep -q -e /usr/bin/Oscairn -e /usr/bin/Xorg"
out=$("$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1); status=$?
check "--engine-only: the engine alone" "[ $status = 0 ] && echo \"\$out\" | grep -q 'setsid env oscairn-engine-run --output-device' && ! echo \"\$out\" | grep -q Oscairn"
check "and the display left as it is" "! echo \"\$out\" | grep -q -e weston.service -e Xorg"
check "and the startup Performance, not the one last open" "echo \"\$out\" | grep -q 'oscairn-engine-run --output-device .* --startup-performance'"
# The Rust UI (docs/rust-ui.md): the engine alone, then oscairn-ui on the display without X,
# turned by the screen's rotation, touch with it.
out=$(OSCAIRN_UI_ROTATION=90 OSCAIRN_UDEV_RULES="$bundle/rules" "$bundle/oscairn-fantom-start" --dry-run 2>&1); status=$?
check "the engine alone, then the Rust UI" "[ $status = 0 ] && echo \"\$out\" | grep -q 'setsid env oscairn-engine-run --output-device' && echo \"\$out\" | grep -q 'SLINT_KMS_ROTATION=90 /usr/bin/oscairn-ui --profile fantom-07 --socket /run/oscairn/engine.sock' && ! echo \"\$out\" | grep -q -e /usr/bin/Oscairn -e /usr/bin/Xorg"
out=$(OSCAIRN_COMPOSITOR=1 OSCAIRN_UI_ROTATION=90 "$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "OSCAIRN_COMPOSITOR=1: the Rust UI in the compositor" "echo \"\$out\" | grep -q 'XDG_RUNTIME_DIR=/run/oscairn /usr/bin/oscairn-compositor --rotation 90 -- /usr/bin/oscairn-ui --profile fantom-07 --socket /run/oscairn/engine.sock' && ! echo \"\$out\" | grep -q linuxkms"
out=$(OSCAIRN_UI_ROTATION=90 OSCAIRN_UDEV_RULES="$bundle/rules" "$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "and the engine opens the Performance last open" "! echo \"\$out\" | grep -q -- --startup-performance"
check "and touch turned with it, by a rule at run time" "echo \"\$out\" | grep -q 'would write $bundle/rules/99-oscairn-touch.rules (LIBINPUT_CALIBRATION_MATRIX 0 1 0 -1 0 1)' && [ ! -e \"$bundle/rules\" ]"
# The splash on the console's frame buffer (stand-ins for fb0, its sysfs geometry and the file).
check "no splash in the bundle: not shown" "echo \"\$out\" | grep -q 'no splash in the bundle: not shown'"
mkdir -p "$bundle/usr/share/oscairn" "$bundle/sys/class/graphics/fb0" "$bundle/sys/class/graphics/fbcon"
printf 'splash' | gzip > "$bundle/usr/share/oscairn/splash-720x1280.bgrx.gz"
echo 720,1280 > "$bundle/sys/class/graphics/fb0/virtual_size"; echo 32 > "$bundle/sys/class/graphics/fb0/bits_per_pixel"; echo 2880 > "$bundle/sys/class/graphics/fb0/stride"
splash_run() { OSCAIRN_SYS="$bundle/sys" OSCAIRN_FB_DEVICE="$bundle/fb" OSCAIRN_UDEV_RULES="$bundle/rules" "$bundle/oscairn-fantom-start" --dry-run 2>&1; }
out=$(splash_run)
check "no frame buffer: the splash skipped" "echo \"\$out\" | grep -q 'no frame buffer $bundle/fb: the splash not shown'"
: > "$bundle/fb"
out=$(splash_run)
check "a dry run says it would show the splash" "echo \"\$out\" | grep -q 'would show the splash on $bundle/fb (before Weston stops, and again once it has ended)' && [ ! -s \"$bundle/fb\" ]"
check "before Weston stops" "[ \$(n 'would show the splash') -lt \$(n 'stop weston.service') ]"
echo 1280,720 > "$bundle/sys/class/graphics/fb0/virtual_size"
out=$(splash_run)
check "another geometry: the splash skipped" "echo \"\$out\" | grep -q '$bundle/fb is 1280,720 32 2880 , not 720,1280 32 2880: the splash not shown' && ! echo \"\$out\" | grep -q 'would show the splash'"
echo 720,1280 > "$bundle/sys/class/graphics/fb0/virtual_size"; echo 1 > "$bundle/sys/class/graphics/fbcon/cursor_blink"
eval "$(sed -n '/^splash()/,/^}/p' "$scripts/oscairn-fantom-start")"
say() { :; }; dry= root=$bundle sys=$bundle/sys fb=$bundle/fb; splash test
check "written: the file's pixels in the frame buffer, the cursor's blink off" "[ \"\$(cat \"$bundle/fb\")\" = splash ] && [ \"\$(cat \"$bundle/sys/class/graphics/fbcon/cursor_blink\")\" = 0 ]"
rm -rf "$bundle/usr" "$bundle/sys" "$bundle/fb"
# Without the log reader the engine's and the UI's output files are cut to their last 1 MiB at a start.
eval "$(sed -n '/^sink()/,/^}/p' "$scripts/oscairn-fantom-start")"
state=$bundle/cut logger=; mkdir -p "$state/log"
{ echo first; head -c 1048576 /dev/zero | tr '\0' x; echo; echo last; } > "$state/log/oscairn-engine.log"; echo short > "$state/log/oscairn-ui.log"
sink oscairn-engine engine
check "no reader: a long output file keeps its last 1 MiB" "[ \"\$sink\" = '$state/log/oscairn-engine.log' ] && [ \"\$(wc -c < \"\$sink\" | tr -d ' ')\" = 1048576 ] && [ \"\$(tail -n 1 \"\$sink\")\" = last ] && ! grep -q first \"\$sink\" && [ ! -e \"\$sink.cut\" ]"
sink oscairn-ui shell
check "no reader: a short one is left as it is" "[ \"\$(cat \"\$sink\")\" = short ]"
rm -rf "$state"
# The touch rule written for the Rust UI.
eval "$(sed -n '/^touch_rule()/,/^}/p' "$scripts/oscairn-fantom-start")"
say() { :; }; rules=$bundle/rules2; matrix="0 1 0 -1 0 1"
touch_rule
check "the touch rule is written for the Rust UI" "[ -e \"$rules/99-oscairn-touch.rules\" ]"
out=$("$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "--engine-only: no UI" "! echo \"\$out\" | grep -q oscairn-ui"
mv "$bundle/engine-defaults" "$bundle/etc/default/oscairn-engine"
out=$(OSCAIRN_AUDIO_THREAD_CORES=1-3 "$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "the audio threads' cores from the environment, handed to the engine" "echo \"\$out\" | grep -q 'setsid env OSCAIRN_AUDIO_THREAD_CORES=1-3 oscairn-engine-run --output-device'"
echo "OSCAIRN_AUDIO_THREAD_CORES='2,3'" >> "$bundle/etc/default/oscairn-engine"
out=$("$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "or from the profile's file" "echo \"\$out\" | grep -q 'setsid env OSCAIRN_AUDIO_THREAD_CORES=2,3 oscairn-engine-run'"
out=$(OSCAIRN_AUDIO_THREAD_CORES=1-3 "$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "the environment's first" "echo \"\$out\" | grep -q 'setsid env OSCAIRN_AUDIO_THREAD_CORES=1-3 oscairn-engine-run'"
out=$(OSCAIRN_WORKER_BUDGET_US=2000 OSCAIRN_WORKER_EXTRA_BLOCK=org.oscairn.va,org.oscairn.sampler "$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "the worker budget and extra block from the environment, handed to the engine" "echo \"\$out\" | grep -q 'setsid env OSCAIRN_AUDIO_THREAD_CORES=2,3 OSCAIRN_WORKER_BUDGET_US=2000 OSCAIRN_WORKER_EXTRA_BLOCK=org.oscairn.va,org.oscairn.sampler oscairn-engine-run'"
printf "OSCAIRN_WORKER_BUDGET_US='2400'\nOSCAIRN_WORKER_EXTRA_BLOCK='org.oscairn.fm'\n" >> "$bundle/etc/default/oscairn-engine"
out=$("$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "or from the profile's file" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_BUDGET_US=2400 OSCAIRN_WORKER_EXTRA_BLOCK=org.oscairn.fm oscairn-engine-run'"
out=$(OSCAIRN_WORKER_BUDGET_US=2000 "$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "the environment's first" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_BUDGET_US=2000 OSCAIRN_WORKER_EXTRA_BLOCK=org.oscairn.fm oscairn-engine-run'"
out=$(OSCAIRN_THP=keep "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_THP=keep handed to the engine, last" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_EXTRA_BLOCK=org.oscairn.fm OSCAIRN_THP=keep oscairn-engine-run'"
check "and not set when the environment has none" "! \"$bundle/oscairn-fantom-start\" --dry-run --engine-only 2>&1 | grep -q OSCAIRN_THP"
out=$(OSCAIRN_THP=keep OSCAIRN_CPU_LATENCY=keep "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_CPU_LATENCY=keep handed to the engine, after OSCAIRN_THP" "echo \"\$out\" | grep -q 'OSCAIRN_THP=keep OSCAIRN_CPU_LATENCY=keep oscairn-engine-run'"
check "and not set when the environment has none" "! \"$bundle/oscairn-fantom-start\" --dry-run --engine-only 2>&1 | grep -q OSCAIRN_CPU_LATENCY"
out=$(OSCAIRN_WORKER_SPIN_US=0 "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_WORKER_SPIN_US from the environment, handed to the engine" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_EXTRA_BLOCK=org.oscairn.fm OSCAIRN_WORKER_SPIN_US=0 oscairn-engine-run'"
echo "OSCAIRN_WORKER_SPIN_US='200'" >> "$bundle/etc/default/oscairn-engine"
out=$("$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "or from the profile's file" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_SPIN_US=200 oscairn-engine-run'"
out=$(OSCAIRN_WORKER_DEADLINE=1 "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_WORKER_DEADLINE handed to the engine, after the spin" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_SPIN_US=200 OSCAIRN_WORKER_DEADLINE=1 oscairn-engine-run'"
out=$(OSCAIRN_SHARING=cpu "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_SHARING handed to the engine" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_SPIN_US=200 OSCAIRN_SHARING=cpu oscairn-engine-run'"
echo "OSCAIRN_PLUGIN_HOSTS='3'" >> "$bundle/etc/default/oscairn-engine"
out=$("$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_PLUGIN_HOSTS from the profile's file" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_SPIN_US=200 OSCAIRN_PLUGIN_HOSTS=3 oscairn-engine-run'"
out=$(OSCAIRN_PLUGIN_HOSTS=0 OSCAIRN_OWN_HOST=org.oscairn.va "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "or 0 from the environment, a worker per instance to compare; OSCAIRN_OWN_HOST after it" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_SPIN_US=200 OSCAIRN_PLUGIN_HOSTS=0 OSCAIRN_OWN_HOST=org.oscairn.va oscairn-engine-run'"
echo "OSCAIRN_WORKER_REST='0'" >> "$bundle/etc/default/oscairn-engine"
out=$("$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_WORKER_REST from the profile's file, last" "echo \"\$out\" | grep -q 'OSCAIRN_PLUGIN_HOSTS=3 OSCAIRN_WORKER_REST=0 oscairn-engine-run'"
out=$(OSCAIRN_WORKERS=chain OSCAIRN_ENGINE_AUDIO_CORES=3 OSCAIRN_WORKER_AUDIO_CORES=0-2 "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_WORKERS and the engine's and workers' core lists handed to the engine, after it" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_REST=0 OSCAIRN_WORKERS=chain OSCAIRN_ENGINE_AUDIO_CORES=3 OSCAIRN_WORKER_AUDIO_CORES=0-2 oscairn-engine-run'"
out=$(OSCAIRN_DEADLINE_SLACK_US=700 "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_DEADLINE_SLACK_US from the environment, handed to the engine, before the rest" "echo \"\$out\" | grep -q 'OSCAIRN_PLUGIN_HOSTS=3 OSCAIRN_DEADLINE_SLACK_US=700 OSCAIRN_WORKER_REST=0 oscairn-engine-run'"
check "and not set when the environment and the file have none" "! \"$bundle/oscairn-fantom-start\" --dry-run --engine-only 2>&1 | grep -q OSCAIRN_DEADLINE_SLACK_US"
echo "OSCAIRN_DEADLINE_SLACK_US='900'" >> "$bundle/etc/default/oscairn-engine"
out=$("$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "or from the profile's file" "echo \"\$out\" | grep -q 'OSCAIRN_PLUGIN_HOSTS=3 OSCAIRN_DEADLINE_SLACK_US=900 OSCAIRN_WORKER_REST=0 oscairn-engine-run'"
out=$(OSCAIRN_DEADLINE_SLACK_US=700 "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "the environment's first" "echo \"\$out\" | grep -q 'OSCAIRN_PLUGIN_HOSTS=3 OSCAIRN_DEADLINE_SLACK_US=700 OSCAIRN_WORKER_REST=0 oscairn-engine-run'"
out=$(OSCAIRN_MAX_STREAM_RINGS=128 "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_MAX_STREAM_RINGS from the environment, handed to the engine" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_REST=0 OSCAIRN_MAX_STREAM_RINGS=128 oscairn-engine-run'"
echo "OSCAIRN_MAX_STREAM_RINGS='256'" >> "$bundle/etc/default/oscairn-engine"
out=$("$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_MAX_STREAM_RINGS from the profile's file" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_REST=0 OSCAIRN_MAX_STREAM_RINGS=256 oscairn-engine-run'"
out=$(OSCAIRN_MAX_STREAM_RINGS=128 "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "OSCAIRN_MAX_STREAM_RINGS from the environment wins over the file" "echo \"\$out\" | grep -q 'OSCAIRN_WORKER_REST=0 OSCAIRN_MAX_STREAM_RINGS=128 oscairn-engine-run'"
echo "OSCAIRN_ENGINE_ARGS='--output-device hw:1,0 --device-channels 6 --keyboard-device /dev/ttyGS0'" > "$bundle/etc/default/oscairn-engine"

# The first-party plugins' device settings: OSCAIRN_SAMPLER_*, _ANALOG_*, _FM_*, _ARPEGGIATOR_*, _EFFECTS_*.
out=$(OSCAIRN_SAMPLER_MAX_VOICES=28 OSCAIRN_FM_POLYPHONY=16 FOO=1 OSCAIRN_SECRET=x "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "a plugin variable from the environment reaches the engine line" "echo \"\$out\" | grep -q 'would run: $bundle/start-chroot.sh setsid env OSCAIRN_FM_POLYPHONY=16 OSCAIRN_SAMPLER_MAX_VOICES=28 oscairn-engine-run --output-device'"
check "an unrelated variable does not" "! echo \"\$out\" | grep -q -e FOO -e OSCAIRN_SECRET"
out=$(OSCAIRN_VA_MAX_VOICES=24 OSCAIRN_SAMPLER_MAX_VOICES_PER_SOUND=8 "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "the first-party engines' settings too, OSCAIRN_VA_* and OSCAIRN_SAMPLER_*" "echo \"\$out\" | grep -q 'setsid env OSCAIRN_SAMPLER_MAX_VOICES_PER_SOUND=8 OSCAIRN_VA_MAX_VOICES=24 oscairn-engine-run'"
printf "OSCAIRN_SAMPLER_MAX_VOICES=40\nOSCAIRN_ANALOG_FAST_OSC=1\n" >> "$bundle/etc/default/oscairn-engine"
out=$("$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "a plugin variable from the defaults file reaches the engine line" "echo \"\$out\" | grep -q 'setsid env OSCAIRN_ANALOG_FAST_OSC=1 OSCAIRN_SAMPLER_MAX_VOICES=40 oscairn-engine-run'"
out=$(OSCAIRN_SAMPLER_MAX_VOICES=28 "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "the environment wins over the file" "echo \"\$out\" | grep -q 'setsid env OSCAIRN_ANALOG_FAST_OSC=1 OSCAIRN_SAMPLER_MAX_VOICES=28 oscairn-engine-run'"
out=$(OSCAIRN_SAMPLER_MAX_VOICES= "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1)
check "an empty one in the environment leaves the file's" "echo \"\$out\" | grep -q 'OSCAIRN_SAMPLER_MAX_VOICES=40 oscairn-engine-run'"
for bad in 'a b' 'a;b' "a'b" 'a"b' 'a$b' 'a`b`' 'a|b' 'a&b' 'a>b' 'a*b'; do
	out=$(OSCAIRN_EFFECTS_MODE="$bad" "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1); status=$?
	check "the value '$bad' is refused" "[ $status = 1 ] && echo \"\$out\" | grep -q 'OSCAIRN_EFFECTS_MODE: the value must hold only' && ! echo \"\$out\" | grep -q 'would run: $bundle/start-chroot.sh setsid'"
done
# The engine's tuning variables are held to the same characters.
for bad in 'a b' 'a;b' 'a$b' 'a*b'; do
	out=$(OSCAIRN_WORKER_REST="$bad" "$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1); status=$?
	check "the tuning value '$bad' is refused" "[ $status = 1 ] && echo \"\$out\" | grep -q 'OSCAIRN_WORKER_REST: the value must hold only' && ! echo \"\$out\" | grep -q 'would run: $bundle/start-chroot.sh setsid'"
done
echo "OSCAIRN_ENGINE_ARGS='--output-device hw:1,0 --device-channels 6 --keyboard-device /dev/ttyGS0'" > "$bundle/etc/default/oscairn-engine"
printf "OSCAIRN_FM_POLYPHONY='a b'\n" >> "$bundle/etc/default/oscairn-engine"
out=$("$bundle/oscairn-fantom-start" --dry-run --engine-only 2>&1); status=$?
check "a value from the file with a space is refused too" "[ $status = 1 ] && echo \"\$out\" | grep -q 'OSCAIRN_FM_POLYPHONY: the value must hold only'"
echo "OSCAIRN_ENGINE_ARGS='--output-device hw:1,0 --device-channels 6 --keyboard-device /dev/ttyGS0'" > "$bundle/etc/default/oscairn-engine"

out=$(OSCAIRN_PANEL_DEVICE="$bundle/no-panel" "$bundle/oscairn-fantom-start" --dry-run 2>&1); status=$?
check "the panel absent: it says so and goes on" "[ $status = 0 ] && echo \"\$out\" | grep -q 'the panel device $bundle/no-panel is not here: the panel will not be read' && echo \"\$out\" | grep -q 'oscairn-panel-holder $bundle/no-panel'"

sh -c 'exec 3< "$1"; exec sleep 30' sh "$OSCAIRN_PANEL_DEVICE" &
holder=$!
sleep 0.3
out=$("$bundle/oscairn-fantom-start" --dry-run 2>&1); status=$?
check "another process holding the device: refused" "[ $status = 1 ] && echo \"\$out\" | grep -q 'process $holder holds $bundle/panel; not opening it'"
check "before the holder would start" "! echo \"\$out\" | grep -q oscairn-panel-holder"
kill $holder

quiet=$bundle/quietproc
mkdir -p "$quiet/sys/kernel" && printf '7\t4\t1\t7\n' > "$quiet/sys/kernel/printk"
out=$(OSCAIRN_PROC=$quiet "$bundle/oscairn-fantom-start" --dry-run 2>&1); status=$?
check "the kernel's console would be quietened, and nothing changed" "[ $status = 0 ] && echo \"\$out\" | grep -q \"would set the kernel's console log level to 4 4 1 7 (now 7.4.1.7)\" && grep -q '^7.4.1.7$' '$quiet/sys/kernel/printk'"
chmod a-w "$quiet/sys/kernel/printk"
[ -w "$quiet/sys/kernel/printk" ] || check "a console level that cannot be written: nothing said about it" "! OSCAIRN_PROC=$quiet '$bundle/oscairn-fantom-start' --dry-run 2>&1 | grep -q 'console log level'"

out=$("$bundle/oscairn-fantom-stop" --dry-run 2>&1); status=$?
check "the stop's dry run" "[ $status = 0 ] && echo \"\$out\" | grep -q 'would run: $bundle/stop-chroot.sh' && echo \"\$out\" | grep -q 'program version error'"
check "and Roland's display server started again" "echo \"\$out\" | grep -q 'would run: systemctl start weston.service'"
check "and changes nothing" "[ ! -e '$bundle/ran' ]"
check "a wrong option is refused" "! '$bundle/oscairn-fantom-start' --now > /dev/null 2>&1"
out=$("$bundle/oscairn-fantom-start" --dry-run --cold 2>&1); status=$?
check "--cold: nothing to stop, the rest as usual" "[ $status = 0 ] && ! echo \"\$out\" | grep -q weston-term && echo \"\$out\" | grep -q 'oscairn-panel-holder'"
# Selector 2's value: the word at offset 16 of a 256-byte KY019.ADJ, 2 without one; none on a warm start.
adj=$bundle/KY019.ADJ
{ printf 'KY019 ADJ   0000\001\000\000\000\347\001\000\000'; head -c 232 /dev/zero; } > "$adj"
check "--cold: the engine told selector 2's value from KY019.ADJ" "OSCAIRN_KY019='$adj' '$bundle/oscairn-fantom-start' --dry-run --cold 2>&1 | grep -q 'OSCAIRN_BMC_COLD=1 '"
check "--cold without KY019.ADJ: 2, as Roland's application" "OSCAIRN_KY019='$bundle/none' '$bundle/oscairn-fantom-start' --dry-run --cold 2>&1 | grep -q 'OSCAIRN_BMC_COLD=2 '"
check "a warm start: no cold start's frames" "! OSCAIRN_KY019='$adj' '$bundle/oscairn-fantom-start' --dry-run 2>&1 | grep -q OSCAIRN_BMC_COLD"
rm -f "$adj"

# SysV shared memory left by ended processes, on a stand-in /proc: only 101 qualifies (key 0, no
# attachment, this user's, its creator gone); 102 is attached, 103 has a key, 104's creator runs,
# 105 is another user's.
shm=$bundle/shmproc me=$(id -u)
mkdir -p "$shm/sysvipc" "$shm/4244"
{
	echo "       key      shmid perms                  size  cpid  lpid nattch   uid   gid  cuid  cgid      atime      dtime      ctime                   rss                  swap"
	for row in "0 101 777 3686400 999991 0" "0 102 777 3686400 999992 1" "1234 103 600 4096 999993 0" "0 104 777 3686400 4244 0"; do
		set -- $row
		echo "$1 $2 $3 $4 $5 $5 $6 $me 0 $me 0 0 0 0 0 0"
	done
	echo "0 105 777 3686400 999994 999994 0 $((me + 1)) 0 $((me + 1)) 0 0 0 0 0 0"
} > "$shm/sysvipc/shm"
out=$(OSCAIRN_PROC=$shm "$bundle/oscairn-fantom-start" --dry-run 2>&1); status=$?
check "a dry run removes the shared memory an ended process left, and only that" "[ $status = 0 ] && echo \"\$out\" | grep -q 'would run: ipcrm -m 101$' && [ \$(echo \"\$out\" | grep -c 'ipcrm -m') = 1 ]"
out=$(OSCAIRN_PROC=$shm OSCAIRN_IPCRM=no-such-ipcrm "$bundle/oscairn-fantom-start" --dry-run 2>&1); status=$?
check "without ipcrm: says so and goes on" "[ $status = 0 ] && echo \"\$out\" | grep -q 'no no-such-ipcrm here: not removing the shared memory ended processes left (1 segments)' && ! echo \"\$out\" | grep -q 'ipcrm -m'"
rm -rf "$shm"

export OSCAIRN_BOOT_DIR="$bundle/bootdir" OSCAIRN_BOOT_RUN="$bundle/bootrun"
# Oscairn at once unless roland-first is in the boot folder: the dry run of the direct start first.
mkdir -p "$OSCAIRN_BOOT_DIR"
out=$(OSCAIRN_KEY_HELD="sh -c 'exit 1'" OSCAIRN_PROC="$bundle/proc" "$bundle/oscairn-fantom-boot" --dry-run 2>&1); status=$?
check "boot, TEMPO up, no roland-first: Oscairn at once (oscairn-fantom-start --cold; dry: Roland's application after)" "[ $status = 3 ] && echo \"\$out\" | grep -q 'starting Oscairn (oscairn-fantom-start --cold)' && echo \"\$out\" | grep -q 'a dry run' && ! echo \"\$out\" | grep -q 'would write .*attempt and run'"
# The rest of the boot checks are the takeover's: roland-first kept in the boot folder.
: > "$OSCAIRN_BOOT_DIR/roland-first"
mkdir -p "$OSCAIRN_BOOT_RUN"
if want boot; then
boot() { out=$(OSCAIRN_BOOT_RELEASE=2 OSCAIRN_KEY_HELD="sh -c 'exit $1'" OSCAIRN_PROC="$bundle/proc" "$bundle/oscairn-fantom-boot" --dry-run 2>&1); status=$?; }
boot 0
check "boot, TEMPO held: Roland's application" "[ $status = 3 ] && echo \"\$out\" | grep -q 'TEMPO was held' && echo \"\$out\" | grep -q '$roland' && ! echo \"\$out\" | grep -q 'starting Oscairn'"
check "boot logs to its folder outside the bundle" "grep -q 'TEMPO was held' '$OSCAIRN_BOOT_DIR/boot.log'"
# The boot log is on the flash and never deleted: past 256 KiB it keeps its newest half.
yes 'an old boot' | head -c 300000 >> "$OSCAIRN_BOOT_DIR/boot.log"; echo 'the boot before' >> "$OSCAIRN_BOOT_DIR/boot.log"
boot 0
check "a boot log past 256 KiB keeps its newest lines only" "[ \$(wc -c < '$OSCAIRN_BOOT_DIR/boot.log') -lt 140000 ] && grep -q 'the boot before' '$OSCAIRN_BOOT_DIR/boot.log' && tail -n 1 '$OSCAIRN_BOOT_DIR/boot.log' | grep -q \"$roland\""
# Held for the first 3 reads, then let go: Roland's app waits for the release (4 reads), not the bound (10).
reads="$bundle/key-reads"; rm -f "$reads"
out=$(OSCAIRN_BOOT_RELEASE=10 OSCAIRN_KEY_HELD="sh -c 'n=\$(cat $reads 2>/dev/null || echo 0); echo \$((n + 1)) > $reads; [ \$n -lt 3 ]'" OSCAIRN_PROC="$bundle/proc" "$bundle/oscairn-fantom-boot" --dry-run 2>&1); status=$?
check "boot, TEMPO held: Roland's app starts once it is let go" "[ $status = 3 ] && [ \"\$(cat '$reads')\" = 4 ] && echo \"\$out\" | grep -q 'TEMPO was held'"
boot 2
check "boot, TEMPO unreadable: Roland's application" "[ $status = 3 ] && echo \"\$out\" | grep -q 'TEMPO cannot be read' && echo \"\$out\" | grep -q '$roland'"
boot 1
check "boot, TEMPO up: the takeover scheduled through systemd-run (dry: printed), Roland's application first" "[ $status = 3 ] && echo \"\$out\" | grep -q 'would write $OSCAIRN_BOOT_DIR/attempt and run: systemd-run --unit=oscairn-takeover --collect --no-block .* $bundle/oscairn-fantom-boot --takeover' && echo \"\$out\" | grep -q 'a dry run' && [ ! -e '$OSCAIRN_BOOT_DIR/attempt' ]"
: > "$OSCAIRN_BOOT_DIR/stock-next-boot"
boot 1
check "boot, stock-next-boot: Roland's application, the file removed when it is honored" "[ $status = 3 ] && echo \"\$out\" | grep -q 'would remove' && echo \"\$out\" | grep -q 'stock-next-boot was set' && [ -e '$OSCAIRN_BOOT_DIR/stock-next-boot' ]"
rm -f "$OSCAIRN_BOOT_DIR/stock-next-boot"
mkdir -p "$bundle/var/oscairn" && : > "$bundle/var/oscairn/stock-next-boot"
boot 1
check "boot, stock-next-boot in the bundle's var/oscairn (where the engine's chroot writes it): Roland's application" "[ $status = 3 ] && echo \"\$out\" | grep -q 'stock-next-boot was set ($bundle/var/oscairn/stock-next-boot)' && echo \"\$out\" | grep -q '$roland'"
rm -f "$bundle/var/oscairn/stock-next-boot"
check "the engine alone is told where stock-next-boot goes, as its chroot sees var/oscairn" "grep -q 'setsid env .*OSCAIRN_ROLAND_NEXT_BOOT=/var/oscairn/stock-next-boot .*oscairn-engine-run' '$scripts/oscairn-fantom-start'"
# TEMPO counts only when pressed after the script starts. The stand-in answers a plain read (its $0 "sh") up, and
# the wait for a press (its $0 the milliseconds) as $1 says, writing the milliseconds it was given.
asked="$bundle/key-asked"
tap() { rm -f "$asked"; out=$(OSCAIRN_BOOT_RELEASE=2 OSCAIRN_KEY_HELD="sh -c 'case \$0 in [0-9]*) echo \$0 > $asked; $1;; esac; exit 1'" OSCAIRN_PROC="$bundle/proc" "$bundle/oscairn-fantom-boot" --dry-run 2>&1); status=$?; }
boot 0
check "boot, TEMPO down when the script starts (held from power-on): not a press, Roland's application as it would run, logged" "[ $status = 3 ] && echo \"\$out\" | grep -q 'already down when this script started (held from power-on): not taken as a press' && echo \"\$out\" | grep -q '$roland' && grep -q 'not taken as a press' '$OSCAIRN_BOOT_DIR/boot.log'"
tap 'exit 0'
check "boot, TEMPO pressed within the window: Roland's application" "[ $status = 3 ] && echo \"\$out\" | grep -q 'TEMPO was pressed within 2 seconds of the start' && echo \"\$out\" | grep -q '$roland' && ! echo \"\$out\" | grep -q 'would write'"
tap 'exit 1'
check "boot, no press: Oscairn (here the takeover, roland-first being set), the press watched for 2000 ms" "[ $status = 3 ] && echo \"\$out\" | grep -q 'would write $OSCAIRN_BOOT_DIR/attempt and run' && [ \"\$(cat '$asked')\" = 2000 ]"
rm -f "$asked"
out=$(OSCAIRN_BOOT_TAP_SECS=1 OSCAIRN_KEY_HELD="sh -c 'case \$0 in [0-9]*) echo \$0 > $asked;; esac; exit 1'" OSCAIRN_PROC="$bundle/proc" "$bundle/oscairn-fantom-boot" --dry-run 2>&1)
check "OSCAIRN_BOOT_TAP_SECS sets the window" "[ \"\$(cat '$asked')\" = 1000 ]"
began=$(date +%s)
out=$(OSCAIRN_BOOT_TAP_SECS=1 OSCAIRN_KEY_HELD="sh -c 'case \$0 in [0-9]*) exec sleep 30 >/dev/null 2>&1;; esac; exit 1'" OSCAIRN_PROC="$bundle/proc" "$bundle/oscairn-fantom-boot" --dry-run 2>&1); status=$?
check "a wait for a press that hangs is ended past the window (6 s for 1 s) and leaves Roland's application" "[ $status = 3 ] && [ \$((\$(date +%s) - $began)) -lt 15 ] && echo \"\$out\" | grep -q 'TEMPO cannot be read (oscairn-key-held exited 143 while watching for a press)'"
sh -c 'exec 3< "$1"; exec sleep 30' sh "$OSCAIRN_PANEL_DEVICE" &
holder=$!
sleep 0.3
mkdir -p "$bundle/proc/$!/fd"
ln -s "$OSCAIRN_PANEL_DEVICE" "$bundle/proc/$!/fd/3"
boot 0
check "boot never leaves Roland's application to go.sh while the panel is held (exit 0)" "[ $status = 0 ] && echo \"\$out\" | grep -q 'still holds' && ! echo \"\$out\" | grep -q '$roland'"
rm -rf "$bundle/proc"
kill $holder
sleep 0.3
boot 0
check "boot, the panel free again: Roland's application, nothing still holds" "[ $status = 3 ] && echo \"\$out\" | grep -q '$roland' && ! echo \"\$out\" | grep -q 'still holds'"
fi

if want supervisor; then
# The decision for real (not --dry-run) in a stand-in bundle whose systemd-run, start and stop
# only log (the start plays Roland's application stopped and the engine started), and go.sh's
# line around it.
fb=$bundle/fakeboot
mkdir -p "$fb/b" "$fb/run" "$fb/dir" "$fb/proc"
: > "$fb/dir/roland-first"
cp "$scripts/oscairn-fantom-boot" "$scripts/oscairn-fantom-restart" "$fb/b/"
printf '#!/bin/sh\necho systemd-run "$@" >> "$(dirname "$0")/ran"\n[ ! -e "$(dirname "$0")/sysrun-fails" ]\n' > "$fb/b/systemd-run"
cat > "$fb/b/oscairn-fantom-start" <<'EOF'
#!/bin/sh
d=$(dirname "$0")
echo start "$@" >> "$d/ran"
[ ! -e "$d/fails-early" ] || exit 1
rm -rf "$OSCAIRN_PROC/500"
# As the real start: its lock held while it runs, the stopped mark cleared at once, the engine up later.
s=$d/var/oscairn/run; mkdir -p "$s"; mkdir "$s/start.lock" 2>/dev/null || exit 1
trap 'rmdir "$s/start.lock"' EXIT
rm -f "$s/stopped"
[ ! -e "$d/slow" ] || sleep 1
[ ! -e "$d/hang" ] || exec sleep 30
[ ! -e "$d/fails" ] || exit 1
mkdir -p "$OSCAIRN_PROC/4242" && echo oscairn-engine > "$OSCAIRN_PROC/4242/comm"
# The Rust UI (its keeper runs on in the real start): put back when the test has it running.
[ ! -e "$d/with-ui" ] || { mkdir -p "$OSCAIRN_PROC/4244" && echo oscairn-ui > "$OSCAIRN_PROC/4244/comm"; }
EOF
cat > "$fb/b/oscairn-fantom-stop" <<'EOF'
#!/bin/sh
d=$(dirname "$0")
echo stop "$@" >> "$d/ran"
mkdir -p "$d/var/oscairn/run" && : > "$d/var/oscairn/run/stopped"
rm -rf "$OSCAIRN_PROC/4242" "$OSCAIRN_PROC/4244"
EOF
chmod +x "$fb/b"/*
real() { rm -f "$fb/b/ran"; out=$(OSCAIRN_BOOT_RELEASE=2 OSCAIRN_KEY_HELD="sh -c 'exit ${1:-1}'" OSCAIRN_PROC="$fb/proc" OSCAIRN_BOOT_DIR="$fb/dir" OSCAIRN_BOOT_RUN="$fb/run" OSCAIRN_SYSTEMD_RUN="$fb/b/systemd-run" "$fb/b/oscairn-fantom-boot" 2>&1); status=$?; }
fresh() { rm -rf "$fb/run"/* "$fb/dir/attempt" "$fb/b/fails" "$fb/b/fails-early" "$fb/b/hang" "$fb/b/slow" "$fb/b/var" "$fb/b/sysrun-fails" "$fb/proc"/*; }
# The direct start for real: no roland-first, the stand-in start failing: its stop, then Roland's application.
fresh; rm -f "$fb/dir/roland-first"; : > "$fb/b/fails"; real
check "real, no roland-first: a failed --cold start is stopped, attempt removed, Roland's application" "[ $status = 3 ] && grep -q 'start --cold' '$fb/b/ran' && grep -q 'stop --panel' '$fb/b/ran' && [ ! -e '$fb/dir/attempt' ] && ! grep -q systemd-run '$fb/b/ran'"
: > "$fb/dir/roland-first"
fresh; real
check "real: the takeover scheduled in a unit of its own, attempt left, then Roland's application without the started marker" "[ $status = 3 ] && grep -q 'systemd-run --unit=oscairn-takeover --collect --no-block --description=Oscairn takes over from Roland.s application $fb/b/oscairn-fantom-boot --takeover' '$fb/b/ran' && [ -e '$fb/dir/attempt' ] && [ ! -e '$fb/run/oscairn-boot-started' ] && echo \"\$out\" | grep -q 'Oscairn takes over once it has set up the sound' && ! grep -q '^start' '$fb/b/ran'"
real
check "real: a second run in the same boot is Roland's application, nothing scheduled" "[ $status = 3 ] && echo \"\$out\" | grep -q 'already ran this boot' && [ ! -e '$fb/b/ran' ]"
fresh; : > "$fb/b/sysrun-fails"; real
check "real: systemd-run failing: Roland's application, attempt removed" "[ $status = 3 ] && echo \"\$out\" | grep -q 'systemd-run failed; no takeover this boot' && [ ! -e '$fb/dir/attempt' ]"
fresh; : > "$fb/dir/attempt"; real
check "real: an attempt left by the last power-on gives this one to Roland's application and is removed" "[ $status = 3 ] && echo \"\$out\" | grep -q 'did not finish' && [ ! -e '$fb/dir/attempt' ] && [ ! -e '$fb/b/ran' ]"
fresh; : > "$fb/dir/dry-run"; real
check "real: the dry-run file logs the decision and schedules nothing" "[ $status = 3 ] && grep -q 'a dry run' '$fb/dir/boot.log' && [ ! -e '$fb/b/ran' ] && [ ! -e '$fb/dir/attempt' ]"
rm -f "$fb/dir/dry-run"
fresh; real 0
check "real: TEMPO held, nothing scheduled" "[ $status = 3 ] && [ ! -e '$fb/b/ran' ]"
gosh() { sh -c '[ -x "$1" ] && "$1" && [ -e "$2/oscairn-boot-started" ] && exit 0; echo mi078' sh "$1" "$fb/run" 2>/dev/null; }
fresh
check "go.sh: the takeover scheduled, mi078 runs" "[ \"\$(OSCAIRN_KEY_HELD=\"sh -c 'exit 1'\" OSCAIRN_PROC='$fb/proc' OSCAIRN_BOOT_DIR='$fb/dir' OSCAIRN_BOOT_RUN='$fb/run' OSCAIRN_SYSTEMD_RUN='$fb/b/systemd-run' gosh '$fb/b/oscairn-fantom-boot' | tail -n 1)\" = mi078 ]"
check "go.sh: no bundle runs mi078" "[ \"\$(gosh '$fb/none/oscairn-fantom-boot')\" = mi078 ]"
printf '#!/bin/sh\nexit 0\n' > "$fb/zero"; chmod +x "$fb/zero"; fresh
check "go.sh: exit 0 without having started Oscairn runs mi078" "[ \"\$(gosh '$fb/zero')\" = mi078 ]"
: > "$fb/run/oscairn-boot-started"
check "go.sh: exit 0 once Oscairn ran starts nothing" "[ -z \"\$(gosh '$fb/zero')\" ]"

# --takeover for real on the stand-in /proc: mi078 as pid 500, its hold on the panel a link.
mi078() { mkdir -p "$fb/proc/500/fd" && echo mi078 > "$fb/proc/500/comm"; [ -z "${1:-}" ] || ln -sf "$OSCAIRN_PANEL_DEVICE" "$fb/proc/500/fd/3"; }
tk() { rm -f "$fb/b/ran"; : > "$fb/dir/attempt"; OSCAIRN_KEY_HELD="sh -c 'exit ${1:-1}'" OSCAIRN_PROC="$fb/proc" OSCAIRN_BOOT_DIR="$fb/dir" OSCAIRN_BOOT_RUN="$fb/run" OSCAIRN_BOOT_RESTARTS=0 OSCAIRN_BOOT_LIMIT=1 OSCAIRN_BOOT_POLL=0.1 OSCAIRN_TAKEOVER_SETTLE=0 OSCAIRN_TAKEOVER_WAIT=${2:-5} "$fb/b/oscairn-fantom-boot" --takeover > "$fb/tk.out" 2>&1; }
fresh; tk & watcher=$!
sleep 0.5; mi078; sleep 1.5
check "takeover: waits while mi078 does not hold the panel" "kill -0 $watcher && [ ! -e '$fb/b/ran' ]"
mi078 fd
i=0; until grep -q 'Oscairn runs' "$fb/tk.out" || [ $i -ge 50 ]; do sleep 0.1; i=$((i + 1)); done
check "takeover: once mi078 holds the panel, the warm start (no --cold), attempt removed, the marker left, staying while the engine runs" "kill -0 $watcher && [ \"\$(cat '$fb/b/ran')\" = start ] && [ ! -e '$fb/dir/attempt' ] && [ -e '$fb/run/oscairn-boot-started' ]"
rm -rf "$fb/proc/4242"
check "takeover: the engine ended unasked: the stop, never mi078" "until_done $watcher && grep -q 'stop --panel' '$fb/b/ran' && grep -q 'cannot be started again this boot' '$fb/tk.out' && ! grep -q 'go.sh runs' '$fb/tk.out'"
fresh; mi078 fd; : > "$fb/b/fails"; tk; status=$?
check "takeover: a failed warm start runs the stop and does not start mi078" "[ $status = 0 ] && grep -q 'stop --panel' '$fb/b/ran' && grep -q 'cannot be started again this boot' '$fb/tk.out' && ! grep -q 'go.sh runs' '$fb/tk.out' && [ ! -e '$fb/dir/attempt' ]"
fresh; mi078 fd; : > "$fb/b/hang"; tk; status=$?
check "takeover: a warm start that hangs is ended after its time, then the stop" "[ $status = 0 ] && grep -q 'ran out of its 1 seconds' '$fb/tk.out' && grep -q 'stop --panel' '$fb/b/ran'"
fresh; mi078 fd; : > "$fb/b/fails-early"; tk; status=$?
check "takeover: a start failing before Roland's application stopped leaves it, no stop" "[ $status = 0 ] && grep -q 'was not stopped; Roland.s application stays' '$fb/tk.out' && ! grep -q stop '$fb/b/ran' && [ ! -e '$fb/dir/attempt' ]"
fresh; mi078 fd; tk 0; status=$?
check "takeover: TEMPO held at takeover time leaves Roland's application" "[ $status = 0 ] && grep -q 'TEMPO held or unreadable at takeover' '$fb/tk.out' && [ ! -e '$fb/b/ran' ] && [ ! -e '$fb/dir/attempt' ]"
fresh; tk 1 1; status=$?
check "takeover: mi078 never starting: gives up, attempt removed" "[ $status = 0 ] && grep -q 'mi078 did not start within 1 seconds' '$fb/tk.out' && [ ! -e '$fb/b/ran' ] && [ ! -e '$fb/dir/attempt' ]"
fresh; out=$(OSCAIRN_KEY_HELD="sh -c 'exit 1'" OSCAIRN_PROC="$fb/proc" OSCAIRN_BOOT_DIR="$fb/dir" OSCAIRN_BOOT_RUN="$fb/run" "$bundle/oscairn-fantom-boot" --takeover --dry-run 2>&1); status=$?
check "takeover --dry-run: the waits and the warm start's dry run, nothing changed" "[ $status = 0 ] && echo \"\$out\" | grep -q 'would wait (at most 60 s) for mi078 to run' && echo \"\$out\" | grep -q 'oscairn-fantom-start: would run' && ! echo \"\$out\" | grep -q -e '--cold' && [ ! -e '$fb/run/oscairn-boot-started' ]"

# A crash restarted (the boot script's step 5), for real on the stand-in /proc: the engine as pid
# 4242, the panel holder as 4243; the stand-in start puts the engine back and the stand-in stop
# makes the mark and ends it.
up() { mkdir -p "$fb/proc/4242" && echo oscairn-engine > "$fb/proc/4242/comm"; }
holder() { mkdir -p "$fb/proc/4243" && echo oscairn-panel-h > "$fb/proc/4243/comm"; }
sv() { rm -f "$fb/b/ran"; ( [ $# -eq 0 ] || export "$@"; OSCAIRN_PROC="$fb/proc" OSCAIRN_BOOT_DIR="$fb/dir" OSCAIRN_BOOT_RUN="$fb/run" OSCAIRN_BOOT_POLL=0.1 OSCAIRN_BOOT_LIMIT=5 exec "$fb/b/oscairn-fantom-boot" --supervise ) > "$fb/sv.out" 2>&1 & watcher=$!; sleep 0.5; }
# The engine killed, then the wait until the boot script has it back (or has ended).
crash() { rm -rf "$fb/proc/4242"; i=0; until [ -d "$fb/proc/4242" ] || ! kill -0 $watcher 2>/dev/null || [ $i -ge 50 ]; do sleep 0.1; i=$((i + 1)); done; sleep 0.4; }
endsv() { kill $watcher 2>/dev/null; wait $watcher 2>/dev/null; }
starts() { grep -c '^start' "$fb/b/ran"; }
fresh; up; sv
crash
check "restart: the engine killed once, Oscairn started again, logged in the output and boot.log" "kill -0 $watcher && [ \"\$(starts)\" = 1 ] && ! grep -q 'start --cold' '$fb/b/ran' && grep -q 'ended without oscairn-fantom-stop; starting Oscairn again (restart 1 of 3 within 60 seconds)' '$fb/sv.out' && grep -q 'starting Oscairn again (restart 1 of 3' '$fb/dir/boot.log' && ! grep -q 'stop --panel' '$fb/b/ran'"
mkdir -p "$fb/b/var/oscairn/run"; : > "$fb/b/var/oscairn/run/cold"
crash
check "restart: started with --cold as the last start was (var/oscairn/run/cold), the second restart counted" "kill -0 $watcher && grep -q '^start --cold' '$fb/b/ran' && grep -q 'restart 2 of 3' '$fb/sv.out'"
crash
check "restart: the third restart, still kept" "kill -0 $watcher && [ \"\$(starts)\" = 3 ] && grep -q 'restart 3 of 3' '$fb/sv.out'"
crash
check "restart: the end after the third restart within the window is the fallback: the stop, Roland's application, why in boot.log" "until_done $watcher && [ \"\$(starts)\" = 3 ] && grep -q 'stop --panel' '$fb/b/ran' && grep -q '3 restarts within the last 60 seconds did not keep it running' '$fb/dir/boot.log' && grep -q '$roland' '$fb/sv.out'"
fresh; up; sv OSCAIRN_BOOT_RESTARTS=1
crash; crash
check "restart: OSCAIRN_BOOT_RESTARTS=1: one restart, the second end the fallback" "until_done $watcher && [ \"\$(starts)\" = 1 ] && grep -q '1 restarts within the last 60 seconds' '$fb/sv.out' && grep -q 'stop --panel' '$fb/b/ran'"
fresh; up; sv OSCAIRN_BOOT_RESTARTS=0
crash
check "restart: OSCAIRN_BOOT_RESTARTS=0: no restart, the fallback at once" "until_done $watcher && [ ! -e '$fb/proc/4242' ] && ! grep -q '^start' '$fb/b/ran' && grep -q 'stop --panel' '$fb/b/ran'"
fresh; up; sv OSCAIRN_BOOT_RESTARTS=1 OSCAIRN_BOOT_RESTART_WINDOW=1
crash; sleep 1.2; crash
check "restart: OSCAIRN_BOOT_RESTART_WINDOW=1: ends more than a second apart do not add up, started again each time" "kill -0 $watcher && [ \"\$(starts)\" = 2 ] && ! grep -q 'stop --panel' '$fb/b/ran'"
endsv
fresh; up; holder; sv
OSCAIRN_PROC="$fb/proc" "$fb/b/oscairn-fantom-stop"; sleep 0.6
check "restart: oscairn-fantom-stop is a deliberate stop: no restart, boot stays while the holder runs" "kill -0 $watcher && ! grep -q '^start' '$fb/b/ran' && ! grep -q 'stop --panel' '$fb/b/ran' && grep -q 'stopped on purpose' '$fb/sv.out'"
endsv
# The restart command four times (more than the three restarts allowed), its start taking a second
# after it cleared the mark: not a crash, nothing counted, Oscairn back each time.
fresh; up; holder; : > "$fb/b/slow"; sv
i=0; while [ $i -lt 4 ]; do OSCAIRN_PROC="$fb/proc" "$fb/b/oscairn-fantom-restart" > /dev/null 2>&1; i=$((i + 1)); done
sleep 0.5
check "restart command: four times, each a stop then a start: Oscairn back, no crash seen, no fallback" "kill -0 $watcher && [ -d '$fb/proc/4242' ] && [ \"\$(starts)\" = 4 ] && ! grep -q 'starting Oscairn again' '$fb/sv.out' && ! grep -q 'stop --panel' '$fb/b/ran'"
mkdir -p "$fb/b/var/oscairn/run"; : > "$fb/b/var/oscairn/run/cold"
OSCAIRN_PROC="$fb/proc" "$fb/b/oscairn-fantom-restart" > /dev/null 2>&1
check "restart command: the start is --cold when the last was, and the boot script stays" "kill -0 $watcher && tail -n 1 '$fb/b/ran' | grep -q '^start --cold'"
endsv

# The engine ended while the UI (pid 4244; its keeper keeps it up in the real start) lives on: the
# end of Oscairn all the same. The stand-in stop ends the UI too; the stand-in start brings it back
# while the file with-ui exists.
ui() { mkdir -p "$fb/proc/4244" && echo oscairn-ui > "$fb/proc/4244/comm"; }
fresh; : > "$fb/b/with-ui"; up; ui; holder; sv
rm -rf "$fb/proc/4242"; sleep 1
check "engine alone killed, UI alive: restart 1 logged, the leftover UI stopped once, Oscairn started once with its UI" "kill -0 $watcher && [ \"\$(starts)\" = 1 ] && [ \"\$(grep -c '^stop' '$fb/b/ran')\" = 1 ] && ! grep -q 'stop --panel' '$fb/b/ran' && grep -q 'ended without oscairn-fantom-stop; starting Oscairn again (restart 1 of 3' '$fb/dir/boot.log' && [ -d '$fb/proc/4242' ] && [ -d '$fb/proc/4244' ]"
crash; crash; crash
check "engine alone killed again and again with the UI alive: three restarts, then the fallback" "until_done $watcher && [ \"\$(starts)\" = 3 ] && grep -q 'stop --panel' '$fb/b/ran' && grep -q '3 restarts within the last 60 seconds did not keep it running' '$fb/dir/boot.log'"
fresh; : > "$fb/b/with-ui"; up; ui; holder; sv
rm -rf "$fb/proc/4244"; sleep 0.6
check "the UI alone killed: no supervisor restart (its keeper's business)" "kill -0 $watcher && [ ! -e '$fb/b/ran' ] && ! grep -q 'starting Oscairn again' '$fb/sv.out'"
endsv
fresh; : > "$fb/b/with-ui"; up; ui; holder; sv
OSCAIRN_PROC="$fb/proc" "$fb/b/oscairn-fantom-stop"; sleep 0.6
check "oscairn-fantom-stop with the UI running: still a deliberate stop, no restart" "kill -0 $watcher && ! grep -q '^start' '$fb/b/ran' && ! grep -q 'starting Oscairn again' '$fb/sv.out'"
endsv
fresh; : > "$fb/b/with-ui"; up; ui; holder; sv
OSCAIRN_PROC="$fb/proc" "$fb/b/oscairn-fantom-restart" > /dev/null 2>&1; sleep 0.5
check "oscairn-fantom-restart with the UI running: engine and UI back, not counted" "kill -0 $watcher && [ -d '$fb/proc/4242' ] && [ -d '$fb/proc/4244' ] && ! grep -q 'starting Oscairn again' '$fb/sv.out'"
endsv
rm -f "$fb/b/with-ui"
fi

if want boot; then
# Step 4,the boot script staying in the foreground (--supervise, dry), on a stand-in /proc.
fake=$bundle/fakeproc
running() { mkdir -p "$fake/$2" && echo "$1" > "$fake/$2/comm"; }
gone() { rm -rf "$fake/$1"; }
supervise() { OSCAIRN_PROC=$fake OSCAIRN_BOOT_POLL=0.1 "$bundle/oscairn-fantom-boot" --dry-run --supervise > "$bundle/watch.out" 2>&1 & watcher=$!; }
check "the takeover's dry run says it would stay in the foreground" "OSCAIRN_KEY_HELD=\"sh -c 'exit 1'\" OSCAIRN_PROC='$bundle/proc' '$bundle/oscairn-fantom-boot' --takeover --dry-run 2>&1 | grep -q 'stay in the foreground while Oscairn runs'"
running oscairn-engine 4242
supervise
sleep 0.5
check "the engine running: boot stays" "kill -0 $watcher && grep -q 'Oscairn runs; staying in the foreground' '$bundle/watch.out'"
gone 4242
check "the engine ended without oscairn-fantom-stop: the fallback, then Roland's application" "until_done $watcher && grep -q 'ended without oscairn-fantom-stop' '$bundle/watch.out' && grep -q 'would run: $bundle/oscairn-fantom-stop --panel' '$bundle/watch.out' && grep -q '$roland' '$bundle/watch.out'"
running Oscairn 4240
supervise
sleep 0.5
check "the app running, without its engine yet: boot stays" "kill -0 $watcher && grep -q 'Oscairn runs; staying in the foreground' '$bundle/watch.out'"
gone 4240
check "the app ended: the fallback" "until_done $watcher && grep -q 'the app and its engine ended without oscairn-fantom-stop' '$bundle/watch.out'"
running oscairn-engine 4242
running oscairn-panel-h 4243
supervise
sleep 0.3
mkdir -p "$bundle/var/oscairn/run" && : > "$bundle/var/oscairn/run/stopped"
gone 4242
sleep 0.5
check "stopped on purpose: boot stays while the holder runs, and starts nothing" "kill -0 $watcher && grep -q 'stopped on purpose (oscairn-fantom-stop); staying while the panel holder runs' '$bundle/watch.out' && ! grep -q mi078 '$bundle/watch.out'"
gone 4243
check "and ends once the holder has gone too" "until_done $watcher && grep -q 'nothing left to keep' '$bundle/watch.out' && ! grep -q mi078 '$bundle/watch.out'"
rm -f "$bundle/var/oscairn/run/stopped"
out=$("$bundle/oscairn-fantom-stop" --dry-run 2>&1)
check "the stop marks itself on purpose (dry: says so)" "echo \"\$out\" | grep -q 'would mark the stop as on purpose' && [ ! -e '$bundle/var/oscairn/run/stopped' ]"
fi

if want start; then
# A start for real, in the stand-in bundle on a stand-in /proc (the panel holder and a display
# already there) and an empty /sys: start-chroot.sh plays the engine, which makes its socket and runs
# until $bundle/engine-done exists, the Rust UI, which ends with status 3 once $bundle/crash exists
# (no handover named: a crash), and the control request.
live=$bundle/liveproc
mkdir -p "$live/sys/kernel" "$live/net"
printf '7\t4\t1\t7\n' > "$live/sys/kernel/printk"
printf '0: 00000002 0 0 0001 01 1 @oscairn-panel\n0: 00000002 0 0 0001 01 2 @/tmp/.X11-unix/X0\n' > "$live/net/unix"
# The holder that runs is of another build (a different program); this bundle's stand-in takes the panel over while
# $bundle/hands-over exists, and otherwise ends as when the running one keeps it.
mkdir -p "$live/77" "$bundle/usr/bin"
echo oscairn-panel-h > "$live/77/comm"
echo 'an earlier build' > "$live/77/exe"
echo 'this build' > "$bundle/usr/bin/oscairn-panel-holder"
: > "$bundle/hands-over"
cat > "$bundle/start-chroot.sh" <<'EOF'
#!/bin/sh
root=$(dirname "$0")
case "$*" in
*oscairn-panel-holder*)
	echo "holder: $*" >> "$root/ran"
	[ -e "$root/hands-over" ] || { echo "stand-in: it keeps the panel"; exit 1; }
	echo "holding $OSCAIRN_PANEL_DEVICE; readers attach at a stand-in" ;;
*oscairn-control-request*) echo '{"jsonrpc":"2.0","id":1,"result":{}}' ;;
*oscairn-tickgen-reset*)
	echo tickgen-reset >> "$root/ran"
	[ ! -e "$root/reset-fails" ] || { echo "tickgen stand-in: refused" >&2; exit 1; }
	echo "tickgen stand-in: reset" ;;
*/usr/bin/oscairn-log*)
	echo "$*" >> "$root/ran"
	[ ! -e "$root/reader-fails" ] || exit 1
	src=${*#*--log }; mkdir -p "$root/run/oscairn/log"; exec cat >> "$root/run/oscairn/log/${src%% *}.log" ;;
*oscairn-engine-run*)
	echo engine started >> "$root/ran"
	echo "engine stand-in: says this"
	head -c 200000 /dev/zero | tr '\0' x; echo; echo wrote it all >> "$root/ran" # more than a pipe holds
	mkdir -p "$root/run/oscairn"
	[ -S "$root/run/oscairn/engine.sock" ] || python3 -c 'import socket, sys; socket.socket(socket.AF_UNIX).bind(sys.argv[1])' "$root/run/oscairn/engine.sock"
	until [ -e "$root/engine-done" ]; do sleep 0.2; done ;;
*/usr/bin/oscairn-compositor*)
	echo compositor started >> "$root/ran"
	exit 69 ;;
*/usr/bin/oscairn-ui*)
	echo ui started >> "$root/ran"
	until [ -e "$root/crash" ]; do sleep 0.1; done
	exit 3 ;;
*) echo start-chroot ran >> "$root/ran" ;;
esac
EOF
printf "OSCAIRN_HEADLESS=0\nOSCAIRN_PROFILE=fantom-07\n" >> "$bundle/etc/default/oscairn-engine"
rm -rf "${bundle:?}/var" "${bundle:?}/ran"
log=$bundle/var/oscairn/log/oscairn-fantom.log
wait_for() { i=0; until grep -q "$1" "$log" 2>/dev/null || [ $i -ge $2 ]; do sleep 0.5; i=$((i + 1)); done; }
# User content (issue 220): the data folder is inside the bundle, root/.local/share/oscairn (HOME=/root in the chroot).
# Nothing the start, the stop or the restart path does may delete or overwrite a file in it.
data=$bundle/root/.local/share/oscairn
mkdir -p "$data/Performances/p1" "$data/Libraries/l1" "$data/recordings" "$data/library"
echo performance > "$data/Performances/p1/performance.json"; echo library > "$data/Libraries/l1/item"; echo take > "$data/recordings/take.wav"
echo '{"trust":1}' > "$data/trust.json"; echo '{"last":"p1"}' > "$data/library/last.json"; echo '{"measured":1}' > "$data/measurements.json"
# Every name and content (sums), and with them each file's inode and modification time (snap): a rewrite or a replacement shows.
sums() { ( cd "$1" && find . | sort && find . -type f -exec cksum {} + | sort ); }
mtimes() { ( cd "$1" && find . -type f -exec stat -c '%n %Y' {} + | sort ); }
snap() { sums "$1"; ( cd "$1" && find . -type f -exec stat -c '%i' {} + | sort ); mtimes "$1"; }
before=$(snap "$data") content=$(sums "$data") times=$(mtimes "$data")
printf '#!/bin/sh\necho "update $*" >> "$(dirname "$0")/ran"\n' > "$bundle/oscairn-fantom-update"; chmod +x "$bundle/oscairn-fantom-update"
out=$(OSCAIRN_PROC=$live OSCAIRN_SYS=$bundle/nosys "$bundle/oscairn-fantom-start" 2>&1); status=$?
check "a start for real: the engine answers and the Rust UI runs" "[ $status = 0 ] && echo \"\$out\" | grep -q 'the Rust UI runs on the display'"
check "what does Settings' updates started before the engine, which is told its pipe as its chroot sees it" "[ \"\$(grep -e '^update' -e 'engine started' '$bundle/ran' | head -n 2 | tr '\\n' ' ')\" = 'update serve engine started ' ] && grep -q 'setsid env .*OSCAIRN_UPDATE_PIPE=/var/oscairn/run/update .*oscairn-engine-run' '$scripts/oscairn-fantom-start'"
check "a panel holder of another build: asked to hand the panel over, never stopped" "grep -q '^holder: /usr/bin/oscairn-panel-holder $OSCAIRN_PANEL_DEVICE --take-over$' '$bundle/ran' && grep -q 'the panel is held' '$log' && ! grep -q WARNING '$log'"
check "the tickgen pids reset before the engine started, its output logged" "[ \"\$(grep -e tickgen-reset -e 'engine started' '$bundle/ran' | head -n 2 | tr '\\n' ' ')\" = 'tickgen-reset engine started ' ] && grep -q 'tickgen stand-in: reset' '$log'"
check "the kernel's console quiet while it runs, the level it had recorded" "[ \"\$(cat '$live/sys/kernel/printk')\" = '4 4 1 7' ] && grep -q '^7.4.1.7$' '$bundle/var/oscairn/run/printk'"
: > "$bundle/crash"
wait_for 'a fourth time within a minute' 120
check "the Rust UI ended alone: started again, its exit status logged" "grep -q 'the Rust UI ended (status 3): starting it again' '$log'"
check "a crash loop: started three times more, then left ended" "[ \$(grep -c 'ui started' '$bundle/ran') = 4 ] && grep -q 'the Rust UI ended (status 3) a fourth time within a minute of starting: not started again' '$log'"
out=$(OSCAIRN_PROC=$live OSCAIRN_SYS=$bundle/nosys "$bundle/oscairn-fantom-stop" 2>&1)
check "the stop puts the kernel's console level back" "grep -q '^7.4.1.7$' '$live/sys/kernel/printk' && [ ! -e '$bundle/var/oscairn/run/printk' ]"
: > "$bundle/engine-done"; sleep 1; rm -f "$bundle/crash" "$bundle/ran" "$bundle/engine-done"
: > "$bundle/reset-fails"; rm "$bundle/hands-over"
out=$(OSCAIRN_PROC=$live OSCAIRN_SYS=$bundle/nosys "$bundle/oscairn-fantom-start" 2>&1); status=$?
check "a panel holder that cannot hand over is kept, with one warning, and the start goes on" "[ $status = 0 ] && [ \$(grep -c 'WARNING: the panel holder of an earlier build keeps the panel until the next power-on' '$log') = 1 ]"
check "a failing tickgen reset is logged and the start goes on" "[ $status = 0 ] && grep -q 'oscairn-tickgen-reset failed (status 1); continuing' '$log' && echo \"\$out\" | grep -q 'the Rust UI runs on the display'"
: > "$bundle/engine-done"; : > "$bundle/crash"
OSCAIRN_PROC=$live OSCAIRN_SYS=$bundle/nosys "$bundle/oscairn-fantom-stop" > /dev/null 2>&1
rm -f "$bundle/crash" "$bundle/ran" "$bundle/engine-done" "$bundle/reset-fails"
out=$(OSCAIRN_COMPOSITOR=1 OSCAIRN_PROC=$live OSCAIRN_SYS=$bundle/nosys "$bundle/oscairn-fantom-start" 2>&1); status=$?
wait_for 'the Rust UI straight on the display' 20
i=0; until grep -q 'ui started' "$bundle/ran" || [ $i -ge 20 ]; do sleep 0.5; i=$((i + 1)); done
check "a compositor that can show nothing: the Rust UI straight on the display, at once" "[ $status = 0 ] && [ \"\$(grep -e compositor -e 'ui started' '$bundle/ran' | tr '\\n' ' ')\" = 'compositor started ui started ' ]"
: > "$bundle/engine-done"; : > "$bundle/crash"
OSCAIRN_PROC=$live OSCAIRN_SYS=$bundle/nosys "$bundle/oscairn-fantom-stop" > /dev/null 2>&1
check "with no log reader in the bundle: the engine's log a file as before" "[ ! -L '$bundle/var/oscairn/log/oscairn-engine.log' ] && grep -q 'says this' '$bundle/var/oscairn/log/oscairn-engine.log'"
# With the log reader (RFC 0038): the output in RAM, the old names lead there, and a reader that fails stalls nothing.
sleep 1; mkdir -p "$bundle/usr/bin"; ln -s oscairn-ui "$bundle/usr/bin/oscairn-log"; : > "$bundle/usr/bin/oscairn-ui"; chmod +x "$bundle/usr/bin/oscairn-ui"
for how in reads fails; do
	rm -f "$bundle/engine-done" "$bundle/crash" "$bundle/ran"
	[ $how = reads ] || : > "$bundle/reader-fails"
	out=$(OSCAIRN_PROC=$live OSCAIRN_SYS=$bundle/nosys "$bundle/oscairn-fantom-start" 2>&1); status=$?
	sleep 1
	check "the log reader $how: the start succeeds, a reader each for the engine and the UI" "[ $status = 0 ] && grep -q 'OSCAIRN_LOG_DIR=/run/oscairn/log /usr/bin/oscairn-log --log engine --pid [0-9]' '$bundle/ran' && grep -q 'oscairn-log --log shell --pid [0-9]' '$bundle/ran'"
	check "the log reader $how: the engine is not held up and the UI runs" "grep -q 'wrote it all' '$bundle/ran' && grep -q 'ui started' '$bundle/ran'"
	[ $how = fails ] || check "the engine's output is in RAM, its old name leads there" "[ -L '$bundle/var/oscairn/log/oscairn-engine.log' ] && grep -q 'says this' '$bundle/var/oscairn/log/oscairn-engine.log' && grep -q 'says this' '$bundle/run/oscairn/log/engine.log'"
	: > "$bundle/engine-done"; : > "$bundle/crash"
	OSCAIRN_PROC=$live OSCAIRN_SYS=$bundle/nosys "$bundle/oscairn-fantom-stop" > /dev/null 2>&1
	sleep 1
done
rm -f "$bundle/usr/bin/oscairn-log" "$bundle/usr/bin/oscairn-ui" "$bundle/reader-fails"
check "start, a UI crash loop, a stop and a start again left the bundle's data folder untouched" "[ \"\$(snap '$data')\" = \"\$before\" ]"
cp "$bundle/usr/bin/oscairn-panel-holder" "$live/77/exe"
out=$(OSCAIRN_PROC=$live "$bundle/oscairn-fantom-start" --dry-run 2>&1)
check "a panel holder that is this bundle's own program is kept, nothing asked of it" "echo \"\$out\" | grep -q \"the panel holder already runs (pid 77, this bundle's): kept\" && ! echo \"\$out\" | grep -q /usr/bin/oscairn-panel-holder"
printf '' > "$live/net/unix"; rm -r "$live/77"
rm -f "$bundle/engine-done"
# The start's log and the UI keeper's output are on the flash and only added to: past 256 KiB each keeps its newest half.
keeper=$bundle/var/oscairn/log/ui-keeper.out
for f in "$log" "$keeper"; do yes 'an old start' | head -c 300000 >> "$f"; echo 'the start before' >> "$f"; done
OSCAIRN_PROC=$live OSCAIRN_SYS=$bundle/nosys "$bundle/oscairn-fantom-start" --engine-only > /dev/null 2>&1; status=$?
check "no panel holder runs and this one does not take the panel: the start fails" "[ $status = 1 ] && tail -n 1 '$log' | grep -q 'the panel holder did not take $OSCAIRN_PANEL_DEVICE'"
check "logs past 256 KiB keep their newest lines only" "[ \$(wc -c < '$log') -lt 140000 ] && grep -q 'the start before' '$log' && [ \$(wc -c < '$keeper') -lt 140000 ] && grep -q 'the start before' '$keeper'"
# The install as it is done by hand (docs/fantom-0.md): a new bundle unpacked beside the running one, the data folder
# copied (cp -a) and compared (diff -rq), the swap, the old bundle deleted. The new bundle's start sees the same content.
new=$bundle/new-bundle
mkdir -p "$new/root/.local/share" "$new/etc"
cp "$scripts/oscairn-fantom-start" "$scripts/oscairn-fantom-stop" "$bundle/start-chroot.sh" "$bundle/stop-chroot.sh" "$new/"
cp -r "$bundle/etc/default" "$new/etc/"
cp -a "$data" "$new/root/.local/share/oscairn"
check "the copied data folder is identical" "diff -rq '$data' '$new/root/.local/share/oscairn'"
out=$("$new/oscairn-fantom-start" --dry-run 2>&1); status=$?
check "the new bundle's start over it changes nothing in it or in the old one" "[ $status = 0 ] && [ \"\$(sums '$new/root/.local/share/oscairn')\" = \"\$content\" ] && [ \"\$(mtimes '$new/root/.local/share/oscairn')\" = \"\$times\" ] && [ \"\$(snap '$data')\" = \"\$before\" ]"
rm -rf "$bundle/root"
check "the old bundle's data deleted, the new bundle still holds all of it" "[ \"\$(sums '$new/root/.local/share/oscairn')\" = \"\$content\" ]"
rm -rf "$new"
fi
exit $fail

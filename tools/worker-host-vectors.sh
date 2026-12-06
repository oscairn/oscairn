#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# #23 stage 2: the worker host held to the C++ one's recorded vectors (core/engine/tests/worker-host-vectors/<target>;
# core/engine/tests/worker_transcripts.py says how).
#
#   tools/worker-host-vectors.sh check BUILD OUT [TEST...]
#   tools/worker-host-vectors.sh record BUILD OUT [RUNS]
#
# BUILD: built with OSCAIRN_WORKER_TRANSCRIPT=ON. Each recorded test is run alone, its transcripts kept in OUT/<run>/TEST.
# check runs each test with vectors for this target (or each TEST named) once and holds it to them; a test whose transcripts
# differ is recorded once more, said, and checked again (in a real-time test the clock can choose what the host does:
# worker-recovery's restores take one of two paths, and the recorded runs may all have taken the other). Exit 1 when a test
# fails or its transcripts differ. record runs each recorded test RUNS times (3) and writes OUT/<target>/TEST.txt: new
# vectors, for a reviewed change of the host's behavior. A recording run that fails is run once more, said.
set -u
folder() { (cd "$1" && { pwd -W 2>/dev/null || pwd; }); } # the form the tests name it in: D:/a/... in Git Bash
mode=$1; build=$(folder "$2"); out=$3; shift 3
here=$(cd "$(dirname "$0")/.." && pwd)
system=$(sed -nE 's/^set\(CMAKE_SYSTEM_(NAME|PROCESSOR) "(.*)"\)$/\2/p' "$(ls "$build"/CMakeFiles/*/CMakeSystem.cmake | tail -1)" | tr '\n' - | sed 's/-$//') # CMake's target name
vectors=$here/core/engine/tests/worker-host-vectors/$system
tmp=${TMPDIR:-/tmp}; tmp=${tmp%/}
roots="build=$build source=$(folder "$here") tmp=$(folder "$tmp") tmp=$(cd "$tmp" && pwd -P)"
mkdir -p "$out"
rc=0
run() { # run NAME TEST TRIES
	mkdir -p "$out/$1"
	tries=$3
	while ! ctest --test-dir "$build" -R "^$2\$" -j1 --output-on-failure > "$out/$1/$2.log" 2>&1; do
		tries=$((tries - 1))
		[ "$tries" = 0 ] && { echo "$2: failed in run $1 (see $out/$1/$2.log)"; rc=1; return 1; }
		cp "$out/$1/$2.log" "$out/$1/$2.failed.log"; echo "$2: failed in run $1, run again ($out/$1/$2.failed.log)"
	done
	rm -rf "${out:?}/$1/$2"; cp -R "$build/worker-transcripts" "$out/$1/$2"
}
judge() { "${PYTHON:-python3}" -I "$here/core/engine/tests/worker_transcripts.py" "$@" $roots; }
if [ "$mode" = record ]; then
	runs=${1:-3}
	mkdir -p "$out/$system"
	for t in worker-host worker-service reset-notes sample-rate sysex free-beat harmony worker-recovery voice-budget-workers \
		voice-importance-workers plugin-groups-rest-all plugin-groups-rest-0 midi-effects-workers midi-effects-hosts \
		voice-extension-workers shared-engine-hosts; do
		ctest --test-dir "$build" -N -R "^$t\$" | grep -q ": $t\$" || continue # Windows builds two of them so far
		folders=
		n=1; while [ $n -le "$runs" ]; do run $n "$t" 2 || continue 2; folders="$folders $out/$n/$t"; n=$((n + 1)); done
		judge record "$out/$system/$t.txt" $folders || rc=1
	done
	exit $rc
fi
[ "$mode" = check ] || { sed -n '3,14p' "$0"; exit 2; }
[ -d "$vectors" ] || { echo "no worker host vectors for $system"; exit 1; }
tests=${*:-$(cd "$vectors" && ls ./*.txt | sed 's#^\./##; s#\.txt$##')}
for t in $tests; do
	run 1 "$t" 1 || continue
	if ! judge check "$vectors/$t.txt" "$out/1/$t" > "$out/$t.checked" 2>&1; then
		cp "$out/$t.checked" "$out/$t.checked-first"
		rm -rf "$out/1/$t.first"; mv "$out/1/$t" "$out/1/$t.first"
		echo "$t: its transcripts differed, recorded again; the first check:"; sed 's/^/    /' "$out/$t.checked-first"
		run 1 "$t" 1 || continue
		judge check "$vectors/$t.txt" "$out/1/$t" > "$out/$t.checked" 2>&1 || rc=1
	fi
	printf '%-26s %s\n' "$t" "$(tail -5 "$out/$t.checked" | tr '\n' ' ')"
done
exit $rc

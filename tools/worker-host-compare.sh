#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# #23 stage 2: the C++ and the Rust worker host's transcripts of the recorded worker tests, compared
# (core/engine/tests/worker_transcripts.py says how).
#
#   tools/worker-host-compare.sh CPP_BUILD RUST_BUILD OUT [TEST...]
#
# CPP_BUILD and RUST_BUILD: built with OSCAIRN_WORKER_TRANSCRIPT=ON, the second with OSCAIRN_RUST_WORKER_HOST=ON. Each test is
# run alone, twice with the C++ host and once with the Rust one, its transcripts kept in OUT/{cpp1,cpp2,rust}/TEST; the
# tests default to the recorded ones that keep one plugin per worker. Exit 1 when a test fails or its transcripts differ.
set -u
folder() { (cd "$1" && { pwd -W 2>/dev/null || pwd; }); } # the form the tests name it in: D:/a/... in Git Bash
cpp=$(folder "$1"); rust=$(folder "$2"); out=$3; shift 3
tests=${*:-worker-host worker-service reset-notes sample-rate sysex free-beat harmony worker-recovery voice-importance-workers midi-effects-workers voice-extension-workers}
here=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$out"
rc=0
for t in $tests; do
	for run in cpp1:$cpp cpp2:$cpp rust:$rust; do
		name=${run%%:*}; build=${run#*:}
		mkdir -p "$out/$name"
		if ! ctest --test-dir "$build" -R "^$t\$" -j1 > "$out/$name/$t.log" 2>&1; then
			echo "$t: failed in the $name run (see $out/$name/$t.log)"; rc=1
		fi
		rm -rf "$out/$name/$t"; cp -R "$build/worker-transcripts" "$out/$name/$t"
	done
	"${PYTHON:-python3}" -I "$here/core/engine/tests/worker_transcripts.py" "$out/cpp1/$t" "$out/cpp2/$t" "$out/rust/$t" "$cpp" "$rust" > "$out/$t.compared" 2>&1 || rc=1
	printf '%-26s %s\n' "$t" "$(tail -5 "$out/$t.compared" | tr '\n' ' ')"
done
exit $rc

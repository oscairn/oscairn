#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# #23 stage 2: the C++ and the Rust worker host's transcripts of the recorded worker tests, compared
# (core/engine/tests/worker_transcripts.py says how).
#
#   tools/worker-host-compare.sh CPP_BUILD RUST_BUILD OUT [TEST...]
#
# CPP_BUILD and RUST_BUILD: built with OSCAIRN_WORKER_TRANSCRIPT=ON, the second with OSCAIRN_RUST_WORKER_HOST=ON. Each test is
# run alone, twice with the C++ host and once with the Rust one, its transcripts kept in OUT/{cpp1,cpp2,rust}/TEST; the
# tests default to every recorded one. Exit 1 when a test fails or its transcripts differ.
# A C++ run that fails is run once more, said (the C++ host is the reference here, not under test), a Rust run never. A Rust
# run whose transcripts differ is recorded once more, said, and compared again: in a real-time test the clock can choose what
# both hosts do (worker-recovery's restores take one of two paths), and two C++ runs may both have taken the other; a
# difference of the Rust host's own comes back.
set -u
folder() { (cd "$1" && { pwd -W 2>/dev/null || pwd; }); } # the form the tests name it in: D:/a/... in Git Bash
cpp=$(folder "$1"); rust=$(folder "$2"); out=$3; shift 3
tests=${*:-worker-host worker-service reset-notes sample-rate sysex free-beat harmony worker-recovery voice-budget-workers voice-importance-workers plugin-groups-rest-all plugin-groups-rest-0 midi-effects-workers midi-effects-hosts voice-extension-workers shared-engine-hosts}
here=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$out"
rc=0
record() { # record NAME BUILD TEST TRIES
	mkdir -p "$out/$1"
	tries=$4
	while ! ctest --test-dir "$2" -R "^$3\$" -j1 --output-on-failure > "$out/$1/$3.log" 2>&1; do
		tries=$((tries - 1))
		[ "$tries" = 0 ] && { echo "$3: failed in the $1 run (see $out/$1/$3.log)"; rc=1; break; }
		cp "$out/$1/$3.log" "$out/$1/$3.failed.log"; echo "$3: failed in the $1 run, run again ($out/$1/$3.failed.log)"
	done
	rm -rf "${out:?}/$1/$3"; cp -R "$2/worker-transcripts" "$out/$1/$3"
}
compare() { "${PYTHON:-python3}" -I "$here/core/engine/tests/worker_transcripts.py" "$out/cpp1/$1" "$out/cpp2/$1" "$out/rust/$1" "$cpp" "$rust" > "$out/$1.compared" 2>&1; }
for t in $tests; do
	record cpp1 "$cpp" "$t" 2
	record cpp2 "$cpp" "$t" 2
	record rust "$rust" "$t" 1
	if ! compare "$t"; then
		cp "$out/$t.compared" "$out/$t.compared-first"
		rm -rf "$out/rust/$t.first"; mv "$out/rust/$t" "$out/rust/$t.first"
		echo "$t: the Rust run's transcripts differed, recorded again; the first comparison:"; sed 's/^/    /' "$out/$t.compared-first"
		record rust "$rust" "$t" 1
		compare "$t" || rc=1
	fi
	printf '%-26s %s\n' "$t" "$(tail -5 "$out/$t.compared" | tr '\n' ' ')"
done
exit $rc

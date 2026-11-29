# SPDX-License-Identifier: AGPL-3.0-or-later
#
# oscairn-plugin-check --state-from with --state (RFC 0043): the test fixture started silent
# (KICK_FIXTURE_SILENT_DEFAULT) fails on its defaults, which prove nothing, and passes on a state that
# sounds, which the old build is given as a musician's saved sound would give it.
#   plugin_check_state.py CHECK_TOOL OLD.clap NEW.clap
import os, struct, subprocess, sys, tempfile

tool, old, new = sys.argv[1:4]
env = dict(os.environ, KICK_FIXTURE_SILENT_DEFAULT="1")
base = [tool, new, "org.kick.test.synth", "synth", "--state-from", old, "1"]
failures = 0

def run(args):
    r = subprocess.run(base + args, env=env, capture_output=True, text=True, timeout=300)
    return r.returncode, r.stdout + r.stderr

with tempfile.TemporaryDirectory() as d:
    state = os.path.join(d, "state")
    open(state, "wb").write(struct.pack("<d", 0.5))  # the fixture's state: its gain
    code, out = run([])
    if code == 0 or "FAIL: the defaults: the test state is silent in 1" not in out:
        failures += 1; print("FAIL: a silent default state must fail, saying so\n" + out)
    code, out = run(["--state", state])
    if code != 0 or "PASSED" not in out or "ok: the given state: opens in 2" not in out:
        failures += 1; print("FAIL: --state must make a test state that sounds and passes\n" + out)
    code, out = run(["--state", state, "--param", "7=0"])
    if code == 0 or "the given state with every --param: the test state is silent in 1" not in out:
        failures += 1; print("FAIL: --param edits the given state (gain 0 is silent)\n" + out)
sys.exit(1 if failures else 0)

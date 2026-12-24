#!/usr/bin/env python3
"""Tests release-plan.py: what each way of starting the Release workflow builds and publishes, and that each
target has what its row names."""
import importlib.util
import json
from pathlib import Path
import subprocess
import sys

here = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("release_plan", here / "release-plan.py")
release = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release)


def targets(**env):
    return [row["target"] for row in json.loads(release.plan(env)["matrix"])["include"]]


def refused(why, **env):
    try:
        release.plan(env)
    except ValueError as e:
        assert why in str(e), f"{env}: {e}"
    else:
        raise AssertionError(f"{env} is not refused")


every = ["macos-arm64", "linux-arm64", "linux-x86_64", "fantom-0"]
hand = {"EVENT": "workflow_dispatch", "REF_NAME": "main", "PUBLISH": "false"}
assert targets(**hand, TARGETS="all") == every
assert targets(**hand, TARGETS="fantom-0") == ["fantom-0"], "one device alone"
assert targets(**hand, TARGETS="linux-arm64, fantom-0") == ["linux-arm64", "fantom-0"]
assert targets(**hand, TARGETS="linux-arm64,linux-arm64") == ["linux-arm64"], "two jobs would upload one artifact"
refused("no targets", **hand, TARGETS=" ,")
refused("unknown target 'fantom'", **hand, TARGETS="linux-arm64,fantom")
refused("unknown target 'all'", **hand, TARGETS="all,fantom-0")
refused("windows is not built yet", **hand, TARGETS="windows-x86_64")

# Publishing: by hand only when asked, and always for a pushed tag, which is everything.
quiet = release.plan({**hand, "TARGETS": "all", "TAG": "v1.0.0"})
assert (quiet["publish"], quiet["tag"]) == ("false", ""), quiet
asked = release.plan({**hand, "TARGETS": "fantom-0", "PUBLISH": "true", "TAG": "v0.1.0-alpha.1"})
assert (asked["publish"], asked["tag"]) == ("true", "v0.1.0-alpha.1"), asked
pushed = {"EVENT": "push", "REF_NAME": "v0.2.0", "TARGETS": "", "PUBLISH": "", "TAG": ""}
assert targets(**pushed) == every
assert (release.plan(pushed)["publish"], release.plan(pushed)["tag"]) == ("true", "v0.2.0")
for tag in ("", "0.1.0", "version", "v1.0.0\nmatrix={}", "v1$(id)"):
    refused("publish needs the tag", **{**hand, "TARGETS": "all", "PUBLISH": "true", "TAG": tag})
refused("publish needs the tag", **{**pushed, "REF_NAME": "v1;id"})

# The repository's own runner for the device, and only for it.
rows = json.loads(release.plan({**hand, "TARGETS": "all", "FANTOM_RUNNER": "big"})["matrix"])["include"]
assert {row["target"]: row["runner"] for row in rows if row["runner"] == "big"} == {"fantom-0": "big"}

# Each row against the tree.
for name, row in release.TARGETS.items():
    if "device" in row:
        profile = json.loads((here.parent / f"hosts/common/profiles/{row['device']}.json").read_text())
        assert profile["id"] == row["device"], name
        defaults = (here.parent / f"os/buildroot/board/{row['kind']}-bundle/overlay/etc/default/oscairn").read_text()
        assert f"--profile {row['device']}\"" in defaults, f"{name}: its bundle starts with another profile"
    else:
        assert (here / f"release-{row['kind']}.sh").exists(), f"{name}: no tools/release-{row['kind']}.sh"

# As the workflow runs it.
run = lambda **env: subprocess.run([sys.executable, here / "release-plan.py"], env=env, capture_output=True, text=True)
ok = run(**hand, TARGETS="fantom-0")
assert ok.returncode == 0 and [line.split("=")[0] for line in ok.stdout.splitlines()] == ["matrix", "publish", "tag"], ok
bad = run(**hand, TARGETS="nothing")
assert bad.returncode == 1 and not bad.stdout and bad.stderr.startswith("::error::unknown target"), bad
print("release plan: ok")

#!/usr/bin/env python3
"""Tests release-plan.py: what each way of starting the Release workflow builds and publishes, and that each
target has what its row names."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import textwrap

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

# The workflow's tag check, its own script (#822): no target makes every kind of file, and each file has the tag's whole version.
step = (here.parent / ".github/workflows/release.yml").read_text(encoding="utf-8").split("- name: Check the tag names this version\n")[1]
script = textwrap.dedent(step.split("run: |\n")[1].split("        env:\n")[0])


def tag_check(tag, target, *files):
    with tempfile.TemporaryDirectory() as folder:
        (Path(folder) / "build-release").mkdir()
        for f in files:
            (Path(folder) / "build-release" / f).touch()
        return subprocess.run(["bash", "-e", "-c", script], cwd=folder, env={**os.environ, "TAG": tag, "TARGET": target}, capture_output=True, text=True)


made = {
    "macos-arm64": ["Oscairn-{}-macos-arm64.dmg", "Oscairn-{}-macos-arm64.pkg"],
    "linux-arm64": ["oscairn-{}-linux-arm64.tar.gz"],
    "linux-x86_64": ["oscairn-{}-linux-x86_64.tar.gz"],
    "fantom-0": ["oscairn-{}-fantom-0-bundle.tar.gz", "oscairn-{}-fantom-0-sources.tar"],
}
assert list(made) == every, "a new target's files are not checked here"
for target, names in made.items() if os.name != "nt" else ():  # no release job runs on Windows, whose bash may be WSL's
    for version in ("0.1.0", "0.1.0-alpha.1"):
        done = tag_check(f"v{version}", target, *[n.format(version) for n in names])
        assert done.returncode == 0, f"{target} {version}: {done}"
    for name in names: # each kind of file alone, and versions the tag's is only a part of
        for other in ("0.2.0", "0.1.0-alpha.1", "10.1.0", "0.1.01"):
            done = tag_check("v0.1.0", target, *[n.format(other if n == name else "0.1.0") for n in names])
            assert done.returncode == 1 and "does not carry the version of v0.1.0" in done.stdout, f"{name} {other}: {done}"
print("release plan: ok")

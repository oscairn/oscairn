#!/usr/bin/env python3
"""What a run of the Release workflow builds (docs/releasing.md): the job matrix of the chosen targets, and
whether and for which tag their files are attached to a draft release. The workflow's plan job appends what
this prints to GITHUB_OUTPUT. A pushed tag is everything, published for that tag; a start by hand is its inputs.

From the environment: EVENT, REF_NAME, TARGETS, PUBLISH, TAG, FANTOM_RUNNER."""
import json
import os
import re
import sys

# A target is one job. kind chooses its steps in release.yml: tools/release-<kind>.sh for a desktop app, the
# bundle steps for a device. device is the device profile its upgrade build is for (hosts/common/profiles).
TARGETS = {
    "macos-arm64": {"kind": "macos", "runner": "macos-15", "minutes": 60},
    "linux-arm64": {"kind": "linux", "runner": "ubuntu-24.04-arm", "minutes": 120},
    "linux-x86_64": {"kind": "linux", "runner": "ubuntu-24.04", "minutes": 120},
    "fantom-0": {"kind": "fantom", "runner": "ubuntu-24.04-arm", "minutes": 360, "device": "fantom-07"},
}


def plan(env):
    pushed = env.get("EVENT") == "push"
    publish = pushed or env.get("PUBLISH") == "true"
    tag = env.get("REF_NAME" if pushed else "TAG", "") if publish else ""
    if publish and not re.fullmatch(r"v[0-9][0-9A-Za-z.+-]*", tag):
        raise ValueError(f"publish needs the tag, v and the version (v0.1.0-alpha.1), not {tag!r}")
    names = list(dict.fromkeys(("all" if pushed else env.get("TARGETS", "")).replace(",", " ").split()))
    if names == ["all"]:
        names = list(TARGETS)
    if not names:
        raise ValueError("no targets")
    for name in names:
        if name not in TARGETS:
            why = "windows is not built yet (docs/releasing.md)" if name.startswith("windows") else f"unknown target {name!r}"
            raise ValueError(f"{why}; the targets are {', '.join(TARGETS)}, or all")
    rows = [{"target": name, **TARGETS[name]} for name in names]
    for row in rows:
        if row["kind"] == "fantom" and env.get("FANTOM_RUNNER"):
            row["runner"] = env["FANTOM_RUNNER"]
    return {"matrix": json.dumps({"include": rows}), "publish": json.dumps(publish), "tag": tag}


if __name__ == "__main__":
    try:
        for key, value in plan(os.environ).items():
            print(f"{key}={value}")
    except ValueError as e:
        sys.exit(f"::error::{e}")

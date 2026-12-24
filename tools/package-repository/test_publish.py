#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""The publish job's own scripts (template/.github/workflows/publish.yml), run as GitHub runs them
against a stand-in `gh` that keeps releases as folders (#77).

usage: test_publish.py

Checked: new blobs and ready-made archives are uploaded and those there already kept; the blobs the
builder names as withdrawn are removed, and only those; a ready-made archive no longer made is
removed from its package's release, and another package's of a like name kept; and what was published
last is read with its revocation list and configuration, which the builder compares.
"""
import os
import re
import subprocess
import sys
import tempfile
import textwrap
from pathlib import Path

WORKFLOW = Path(__file__).resolve().parent / "template" / ".github" / "workflows" / "publish.yml"
GH = r'''#!/usr/bin/env python3
import os, shutil, sys
from pathlib import Path
releases, a = Path(os.environ["FAKE_RELEASES"]), sys.argv[1:]
assert a[0] == "release", a
names = lambda folder: "".join(p.name + "\n" for p in sorted(folder.iterdir()))
if a[1] == "list":
    assert a[2:6] == ["--limit", "1000", "--json", "tagName"], a
    sys.stdout.write("".join(l + "\n" for l in names(releases).split() if l.startswith("exports-")))
    sys.exit()
release = releases / a[2]
if a[1] == "create":
    release.mkdir()
elif not release.is_dir():
    sys.exit("release not found")
elif a[1] == "view":
    assert a[3:] in ([], ["--json", "assets", "--jq", ".assets[].name"]), a
    sys.stdout.write(names(release) if len(a) > 3 else "")
elif a[1] == "upload":
    assert len(a) == 4 and not (release / Path(a[3]).name).exists(), a  # gh refuses to replace an asset
    shutil.copy(a[3], release)
elif a[1] == "delete-asset":
    assert a[4:] == ["--yes"], a
    (release / a[3]).unlink()
else:
    sys.exit("unexpected: " + " ".join(a))
'''
failures = 0


def check(ok, what):
    global failures
    print(("ok   " if ok else "FAIL ") + what)
    failures += not ok


def step(name):
    """A step's script, as the workflow has it."""
    body = WORKFLOW.read_text().split(f"      - name: {name}\n")[1].split("\n      - ")[0]
    return textwrap.dedent(re.search(r"\n        run: \|\n(.*)\Z", body, re.S)[1])


def main():
    with tempfile.TemporaryDirectory(prefix="oscairn-publish-test-") as temporary:
        temp = Path(temporary)
        work, releases, tools = temp / "work", temp / "releases", temp / "bin"
        for folder in (work / "site", temp / "cache", temp / "exports", releases, tools):
            folder.mkdir(parents=True)
        (tools / "gh").write_text(GH)
        (tools / "gh").chmod(0o755)
        env = {**os.environ, "PATH": f"{tools}:{os.environ['PATH']}", "RUNNER_TEMP": str(temp), "FAKE_RELEASES": str(releases), "GH_TOKEN": "none",
               "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}

        def run(script, *shell):
            out = subprocess.run([*(shell or ("bash", "-e")), "-c", script], cwd=work, env=env, capture_output=True, text=True, timeout=60)
            check(out.returncode == 0, "the step succeeds: " + out.stderr.strip())

        def assets():
            return {r.name: sorted(p.name for p in r.iterdir()) for r in sorted(releases.iterdir())}

        def release(tag, *files):
            (releases / tag).mkdir()
            for f in files:
                (releases / tag / f).write_text("published before")

        there, new, gone, unknown, never = "aa" + "1" * 62, "ab" + "2" * 62, "aa" + "3" * 62, "aa" + "4" * 62, "cc" + "5" * 62
        release("blobs-aa", there, gone, unknown)
        (temp / "cache" / new).write_text("new")
        (work / "site" / "blobs.txt").write_text(f"{there}\n{new}\n")
        (work / "site" / "removed.txt").write_text(f"{gone}\n{never}\n")
        run(step("Upload new package files as release assets"))
        run(step("Remove the files of what was withdrawn"))
        check(assets() == {"blobs-aa": [there, unknown], "blobs-ab": [new]}, f"new blobs are uploaded, and only the withdrawn ones the builder names removed: {assets()}")

        release("exports-com.example.organ", "com.example.organ-1.0.0-linux-arm64.olib", "com.example.organ-1.1.0-linux-arm64.olib", "com.example.organ-1.1.0-macos-arm64.olib")
        release("exports-com.example.piano", "com.example.piano-1.0.0.olib")
        (temp / "exports" / "com.example.organ-1.2.0-linux-arm64.olib").write_text("new")
        (work / "site" / "exports.txt").write_text("com.example.organ com.example.organ-1.1.0-linux-arm64.olib\ncom.example.organ com.example.organ-1.2.0-linux-arm64.olib\n"
                                                   "com.example.piano com.example.piano-1.0.0.olib\n")
        run(step("Upload the ready-made archives, and remove those no longer made"))
        check(assets()["exports-com.example.organ"] == ["com.example.organ-1.1.0-linux-arm64.olib", "com.example.organ-1.2.0-linux-arm64.olib"] and
              assets()["exports-com.example.piano"] == ["com.example.piano-1.0.0.olib"] and (releases / "exports-com.example.organ" / "com.example.organ-1.1.0-linux-arm64.olib").read_text() == "published before",
              f"a withdrawn version's and a revoked build's archives are removed, the others kept as they are: {assets()}")
        check(sorted(p.name for p in (work / "site").iterdir()) == [], "the lists are not deployed with the site")

        # What was published last, as the builder's --previous reads it.
        files = {"revoked.json": "{}", "repository-config.json": '{"mirrors": []}', "publishers/com.example.json": "{}", "packages/com.example.organ/1.0.0.json": "{}"}
        for name, text in files.items():
            (work / name).parent.mkdir(parents=True, exist_ok=True)
            (work / name).write_text(text)
        run("git init -q && git add -A && git -c user.name=t -c user.email=t@example.com commit -qm t && git tag published")
        run(step("Check out what was last published"), "bash", "--noprofile", "--norc", "-eo", "pipefail")
        got = {str(p.relative_to(work / ".previous")): p.read_text() for p in (work / ".previous").rglob("*") if p.is_file()}
        check(got == files, f"the records, the revocation list and the configuration published last are read: {sorted(got)}")
    print("FAILED" if failures else "PASSED")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())

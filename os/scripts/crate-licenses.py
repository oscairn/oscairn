#!/usr/bin/env python3
"""Prints the notices of the crates in a cargo vendor folder as one text: for each license text the crates it came
with, the same text once (hundreds of crates carry the same Apache-2.0). A crate whose archive holds no license file is
named with the license its Cargo.toml states. The oscairn-ui-crates package makes its license file with it, which
Buildroot's legal-info saves and the device's Licenses screen shows.

    crate-licenses.py VENDOR > LICENSES.txt

For a desktop release (#885), the crates linked into its programs and plugins alone, as cargo resolves them for each
TRIPLE: OUT/Rust-crates.txt, and OUT/Rust-standard-library.html as the toolchain has it. A linked crate without a license
text ends it with an error: one its archive lacks is added from its repository to tools/crate-licenses, and to SUPPLIED.

    crate-licenses.py --linked CARGO OUT TRIPLE...
"""
import json
import pathlib
import re
import shutil
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
# What a desktop release is linked from (hosts/standalone, hosts/plugin-core, plugins/): each workspace's packages and
# features; the worker is the engine core's, which the engine has whole.
LINKED = {
    "core": (["oscairn-engine-host", "oscairn-plugin-scan", "oscairn-plugin-clap"], ["--features", "oscairn-engine-host/shell"]),
    "ui": (["oscairn-ui"], []),
    "plugins/step-sequencer/rust": ([], []),
    "plugins/motion-sequencer": ([], []),
}
# The license of crates whose archives leave it out, by the repository they name: a file of tools/crate-licenses.
SUPPLIED = {
    "https://github.com/madsmtm/objc2": "objc2.txt",
    "http://github.com/SSheldon/rust-dispatch": "dispatch.txt",
    "https://github.com/nical/lyon": "lyon.txt",
    "https://github.com/aclysma/profiling": "profiling.txt",
    "https://github.com/gfx-rs/rspirv": "rspirv.txt",
    "https://github.com/DioxusLabs/taffy": "taffy.txt",
    "https://github.com/rustaudio/sample.git": "dasp.txt",
    "https://github.com/DoumanAsh/clipboard-win": "clipboard-win.txt",
}
NAME = re.compile(r"licen[cs]e|copying|notice|copyright", re.I)


def texts(crate):
    """The crate's license files: those beside its Cargo.toml named like one, and all in a folder named like one."""
    for path in sorted(crate.iterdir()):
        if not NAME.search(path.name):
            continue
        for file in sorted(path.rglob("*")) if path.is_dir() else [path]:
            # A symbolic link in a crate's archive could name any file of the build machine.
            if file.is_file() and not file.is_symlink():
                yield "\n".join(l.rstrip() for l in file.read_text("utf-8", "replace").splitlines()).strip()


def joined(crates):
    """The texts of (crate, its texts) pairs, one text once under every crate it came with."""
    by_text = {}
    for crate, found in crates:
        for text in dict.fromkeys(found):
            by_text.setdefault(text, []).append(crate)
    return [f"Used by {', '.join(names)}:\n\n{text}" for text, names in by_text.items()]


def page(parts):
    return ("\n\n" + "-" * 40 + "\n\n").join(parts) + "\n"


def notices(vendor):
    crates, without = [], []
    for crate in sorted(p for p in pathlib.Path(vendor).iterdir() if (p / "Cargo.toml").is_file()):
        found = [t for t in texts(crate) if t]
        crates.append((crate.name, found))
        if not found:
            stated = re.search(r'^license = "([^"]*)"', (crate / "Cargo.toml").read_text("utf-8", "replace"), re.M)
            without.append(f"{crate.name}: {stated[1] if stated else 'no license stated'}")
    parts = joined(crates)
    if without:
        parts.insert(0, "These crates carry no license file; the license each states:\n\n" + "\n\n".join(without))
    return page(parts)


def linked(cargo, triple):
    """What `cargo metadata` says of each crate linked for the triple: no build script's, no macro's, no test's."""
    for folder, (packages, features) in LINKED.items():
        def ask(*args):
            return subprocess.run([cargo, *args, "--locked", *features], cwd=ROOT / folder, check=True, stdout=subprocess.PIPE, encoding="utf-8").stdout
        chosen = [arg for package in packages for arg in ("-p", package)]
        tree = ask("tree", *chosen, "--target", triple, "--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}")
        used = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
        known = {(p["name"], "v" + p["version"]): p for p in json.loads(ask("metadata", "--format-version", "1", "--filter-platform", triple))["packages"]}
        yield from (known[crate] for crate in used)


def linked_notices(packages):
    crates, missing = {}, []
    for p in packages:
        if p["source"] is None and p["license"] == "AGPL-3.0-or-later":
            continue  # Oscairn's own, under the release's own license
        found = [t for t in texts(pathlib.Path(p["manifest_path"]).parent) if t]
        if p["repository"] in SUPPLIED and not found:
            found = [(ROOT / "tools/crate-licenses" / SUPPLIED[p["repository"]]).read_text("utf-8").strip()]
        if not any(len(t) > 500 for t in found):  # shorter than any license: a line that names one, or a copyright alone
            missing.append(f"{p['name']} {p['version']} ({p['license']}, {p['repository']})")
        crates[f"{p['name']} {p['version']}"] = found
    if missing:
        sys.exit("crate-licenses: no license text for " + ", ".join(sorted(set(missing))) + ": see tools/crate-licenses/README.md")
    return page(joined(sorted(crates.items())))


def main(args):
    if args[0] != "--linked":
        sys.stdout.reconfigure(encoding="utf-8")
        sys.stdout.write(notices(args[0]))
        return
    cargo, out, triples = args[1], pathlib.Path(args[2]), args[3:]
    text = linked_notices(p for triple in triples for p in linked(cargo, triple))
    rustc = pathlib.Path(cargo).with_name(pathlib.Path(cargo).name.replace("cargo", "rustc"))
    sysroot = subprocess.run([rustc, "--print", "sysroot"], check=True, stdout=subprocess.PIPE, encoding="utf-8").stdout.strip()
    out.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(pathlib.Path(sysroot) / "share/doc/rust/COPYRIGHT-library.html", out / "Rust-standard-library.html")
    (out / "Rust-crates.txt").write_text(text, "utf-8")


if __name__ == "__main__":
    main(sys.argv[1:])

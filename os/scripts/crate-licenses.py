#!/usr/bin/env python3
"""Prints the notices of the crates in a cargo vendor folder as one text: for each license text the crates it came
with, the same text once (hundreds of crates carry the same Apache-2.0). A crate whose archive holds no license file is
named with the license its Cargo.toml states. The oscairn-ui-crates package makes its license file with it, which
Buildroot's legal-info saves and the device's Licenses screen shows.

    crate-licenses.py VENDOR > LICENSES.txt
"""
import pathlib
import re
import sys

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


def notices(vendor):
    by_text, without = {}, []
    for crate in sorted(p for p in pathlib.Path(vendor).iterdir() if (p / "Cargo.toml").is_file()):
        found = [t for t in texts(crate) if t]
        for text in dict.fromkeys(found):
            by_text.setdefault(text, []).append(crate.name)
        if not found:
            stated = re.search(r'^license = "([^"]*)"', (crate / "Cargo.toml").read_text("utf-8", "replace"), re.M)
            without.append(f"{crate.name}: {stated[1] if stated else 'no license stated'}")
    parts = [f"Used by {', '.join(crates)}:\n\n{text}" for text, crates in by_text.items()]
    if without:
        parts.insert(0, "These crates carry no license file; the license each states:\n\n" + "\n\n".join(without))
    return ("\n\n" + "-" * 40 + "\n\n").join(parts) + "\n"


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.stdout.write(notices(sys.argv[1]))

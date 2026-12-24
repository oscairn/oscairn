#!/usr/bin/env python3
"""Makes what the device's Licenses screen shows (ui/src/settings_licenses.rs) from Buildroot's legal-info: index.json,
every package of the image's manifest with its version, license and texts, and the written offer; and texts/, each
license text once, in UTF-8. It fails for a package whose license files are missing, and for a warning of legal-info
that os/legal/reviewed-warnings.txt does not hold, or one of Oscairn's own packages left out, so no image is made with a component nobody looked at.

    device-licenses.py LEGAL_INFO OUT [--rust-notices COPYRIGHT-library.html RUST_VERSION]
"""
import argparse
import csv
import hashlib
import html.parser
import json
import pathlib
import re
import shutil
import sys

REPO = pathlib.Path(__file__).resolve().parents[2]
OFFER = REPO / "os/legal/written-offer.txt"
REVIEWED = REPO / "os/legal/reviewed-warnings.txt"


def release():
    """Oscairn's version with its prerelease label, as tools/ and the release workflow read it."""
    text = (REPO / "CMakeLists.txt").read_text("utf-8")
    version = re.search(r"^project\(oscairn VERSION ([0-9.]+)", text, re.M)[1]
    label = re.search(r'^set\(OSCAIRN_PRERELEASE "(.*)"\)$', text, re.M)
    return version + (f"-{label[1]}" if label and label[1] else "")


class Plain(html.parser.HTMLParser):
    """An HTML notice's text: its blocks on lines of their own."""
    BLOCKS = {"p", "div", "br", "li", "h1", "h2", "h3", "h4", "pre", "tr", "summary", "details", "ul"}

    def __init__(self):
        super().__init__()
        self.out, self.hidden, self.pre = [], 0, 0

    def handle_starttag(self, tag, attrs):
        self.hidden += tag in ("style", "script", "title")
        self.pre += tag == "pre"
        if tag in self.BLOCKS:
            self.out.append("\n")

    def handle_endtag(self, tag):
        self.hidden -= tag in ("style", "script", "title")
        self.pre -= tag == "pre"
        if tag in self.BLOCKS:
            self.out.append("\n")

    def handle_data(self, data):
        if not self.hidden:
            self.out.append(data if self.pre else re.sub(r"\s+", " ", data))


def readable(path):
    data = path.read_bytes()
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        text = data.decode("latin-1")
    if path.suffix.lower() in (".html", ".htm"):
        plain = Plain()
        plain.feed(text)
        plain.close()
        text = re.sub(r"\n\s*\n+", "\n\n", "".join(plain.out))
    return text.strip() + "\n"


def unreviewed(readme, reviewed):
    known = {l.strip() for l in reviewed.splitlines() if l.strip() and not l.startswith("#")}
    return [l.strip() for l in readme.splitlines() if l.startswith("WARNING: ") and l.strip() not in known]


def make(legal, out, rust=None):
    legal, out = pathlib.Path(legal), pathlib.Path(out)
    problems = [f"not reviewed (os/legal/reviewed-warnings.txt): {w}" for w in unreviewed((legal / "README").read_text(), REVIEWED.read_text())]
    shutil.rmtree(out, ignore_errors=True)
    (out / "texts").mkdir(parents=True)

    def keep(path):
        text = readable(path)
        name = hashlib.sha256(text.encode()).hexdigest()[:16] + ".txt"
        (out / "texts" / name).write_text(text, "utf-8")
        return name

    components = []
    with open(legal / "manifest.csv", newline="", encoding="utf-8") as manifest:
        for row in csv.DictReader(manifest):
            name, version, files = row["PACKAGE"], row["VERSION"], row["LICENSE FILES"].split()
            files = [] if files == ["not", "saved"] else files
            folder = next((f for f in (legal / "licenses" / f"{name}-{version}", legal / "licenses" / name) if f.is_dir()), None)
            texts = []
            for file in files:
                if folder is None or not (folder / file).is_file():
                    problems.append(f"{name} {version}: its license file {file} was not collected")
                    continue
                texts.append({"name": file, "text": keep(folder / file)})
            components.append({"name": name, "version": version, "license": row["LICENSE"], "texts": texts})
    # legal-info leaves out a package without a main source and says nothing: Oscairn's own, at least, are all there.
    named = {c["name"] for c in components}
    problems += [f"{p.name} is not in the manifest" for p in sorted((REPO / "os/buildroot/package").iterdir()) if p.is_dir() and p.name not in named]
    if rust:
        # Compiled into every Rust program, from the builder's toolchain, which Buildroot does not know.
        components.append({"name": "Rust standard library", "version": rust[1], "license": "MIT OR Apache-2.0, and others", "texts": [{"name": "COPYRIGHT-library", "text": keep(pathlib.Path(rust[0]))}]})
    if problems:
        sys.exit("device-licenses: " + "\ndevice-licenses: ".join(problems))
    components.sort(key=lambda c: c["name"].lower())
    offer = OFFER.read_text().replace("@VERSION@", release())
    (out / "index.json").write_text(json.dumps({"offer": offer, "components": components}, ensure_ascii=False, indent=1) + "\n", "utf-8")
    print(f"device-licenses: {len(components)} components, {len(list((out / 'texts').iterdir()))} texts")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("legal")
    parser.add_argument("out")
    parser.add_argument("--rust-notices", nargs=2, metavar=("FILE", "VERSION"))
    args = parser.parse_args()
    make(args.legal, args.out, args.rust_notices)

#!/usr/bin/env python3
"""Tests what an image owes its licenses (device-licenses.py, crate-licenses.py) and the report of its known
vulnerabilities (cve-report.py): every package of the manifest with its texts, and a package left out, a license file
missing or a warning nobody reviewed stops the image."""
import importlib.util
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

here = Path(__file__).resolve().parent


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), here / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


device, crates, cve = load("device-licenses"), load("crate-licenses"), load("cve-report")

# legal-info writes a license into its manifest through a single-quoted shell string: an apostrophe ends the build.
for file in sorted((here.parent / "buildroot/package").glob("*/*")):
    if file.suffix in (".mk", ".inc"):
        joined = file.read_text().replace("\\\n", " ")
        for line in re.findall(r"^\w+_LICENSE \+?= .*$", joined, re.M):
            assert "'" not in line, f"{file.name}: an apostrophe in {line[:80]}"

HEADER = '"PACKAGE","VERSION","LICENSE","LICENSE FILES","SOURCE ARCHIVE","SOURCE SITE","DEPENDENCIES WITH LICENSES"\n'
OWN = ["oscairn", "oscairn-samplepack", "oscairn-ui-crates"]


def legal_info(root, own=OWN, warnings="", drop=None):
    """What Buildroot's legal-info leaves for busybox, a package with no license file and Oscairn's own."""
    legal = Path(root) / "legal-info"
    texts = {"busybox-1.38.0/LICENSE": b"GPL\n", "busybox-1.38.0/arch/LICENSE": "\u00a9 bzip2\n".encode("latin-1")}
    texts |= {f"{p}-1/LICENSE.html": b"<title>x</title><p>One\n two</p><p>AT&amp;T</p>" for p in own}
    for name, data in texts.items():
        if name != drop:
            (legal / "licenses" / name).parent.mkdir(parents=True, exist_ok=True)
            (legal / "licenses" / name).write_bytes(data)
    rows = '"busybox","1.38.0","GPL-2.0, bzip2-1.0.6","LICENSE arch/LICENSE","b.tar.bz2","https://busybox.net","glibc [LGPL]"\n'
    rows += '"xfont","1","Public Domain","not saved","x.tar","https://x.org",""\n'
    rows += "".join(f'"{p}","1","MIT","LICENSE.html","a","b",""\n' for p in own)
    (legal / "manifest.csv").write_text(HEADER + rows)
    (legal / "README").write_text("Text of Buildroot.\nWARNING: the Buildroot source code has not been saved\n" + warnings)
    return legal


def refused(needle, **case):
    with tempfile.TemporaryDirectory() as root:
        try:
            device.make(legal_info(root, **case), Path(root) / "out")
        except SystemExit as stop:
            assert needle in str(stop.code), stop.code
            assert not (Path(root) / "out/index.json").exists(), "no index of a refused image"
            return
    raise AssertionError(f"not refused: {needle}")


with tempfile.TemporaryDirectory() as root:
    rust = Path(root) / "COPYRIGHT-library.html"
    rust.write_text("<p>Rust</p>")
    device.make(legal_info(root), Path(root) / "out", (rust, "1.95.0"))
    index = json.loads((Path(root) / "out/index.json").read_text("utf-8"))
    read = lambda t: (Path(root) / "out/texts" / t["text"]).read_text("utf-8")
    by_name = {c["name"]: c for c in index["components"]}
    assert set(by_name) == {"busybox", "xfont", "Rust standard library", *OWN}, "every package of the manifest, and Rust's own"
    busybox = by_name["busybox"]
    assert (busybox["version"], busybox["license"]) == ("1.38.0", "GPL-2.0, bzip2-1.0.6")
    assert [(t["name"], read(t)) for t in busybox["texts"]] == [("LICENSE", "GPL\n"), ("arch/LICENSE", "\u00a9 bzip2\n")]
    assert by_name["xfont"]["texts"] == [], "a package with no license file is listed all the same"
    assert read(by_name["oscairn"]["texts"][0]) == "One two\n\nAT&T\n", "a page as text"
    assert len(list((Path(root) / "out/texts").iterdir())) == 4, "a text shared by packages is kept once"
    assert device.release() in index["offer"] and "@" not in index["offer"], index["offer"]
    assert "three years" in index["offer"]

refused("license file arch/LICENSE was not collected", drop="busybox-1.38.0/arch/LICENSE")
refused("not reviewed", warnings="WARNING: busybox: cannot save license (BUSYBOX_LICENSE_FILES not defined)\n")
refused("oscairn-ui-crates is not in the manifest", own=OWN[:2])

with tempfile.TemporaryDirectory() as vendor:
    def crate(name, files, stated="MIT"):
        (Path(vendor) / name).mkdir()
        for file, text in {"Cargo.toml": f'license = "{stated}"\n', **files}.items():
            (Path(vendor) / name / file).parent.mkdir(exist_ok=True)
            (Path(vendor) / name / file).write_text(text)
    crate("a-1", {"LICENSE-MIT": "Copyright A\n", "LICENSE-APACHE": "Apache\n", "README.md": "not a license"})
    crate("b-1", {"LICENSES/Apache.txt": "Apache  \n"})
    crate("c-1", {}, stated="Zlib")
    (Path(vendor) / "b-1/LICENSES/more").mkdir()
    try:
        (Path(vendor) / "c-1/LICENSE").symlink_to(here / "test_licenses.py")
    except OSError:
        pass  # Windows without the right to make one
    text = crates.notices(vendor)
    assert text.count("Apache") == 1 and "Used by a-1, b-1:\n\nApache" in text, "a shared text once, with its crates"
    assert "Used by a-1:\n\nCopyright A" in text and "c-1: Zlib" in text and "not a license" not in text, text

# A desktop release's linked crates (#885): each has a license text, its own or tools/crate-licenses', or there is no release.
with tempfile.TemporaryDirectory() as folder:
    def linked(name, files=None, license="MIT", source="registry", repository=None):
        (Path(folder) / name).mkdir()
        for file, text in (files or {}).items():
            (Path(folder) / name / file).write_text(text)
        return {"name": name, "version": "1.0.0", "license": license, "source": source, "repository": repository,
                "manifest_path": str(Path(folder) / name / "Cargo.toml")}
    mit = "Permission is hereby granted " * 20
    own = linked("own", license="AGPL-3.0-or-later", source=None)
    objc2 = linked("objc2", repository="https://github.com/madsmtm/objc2")
    text = crates.linked_notices([linked("b", {"LICENSE": mit}), linked("a", {"LICENSE-MIT": mit}), own, objc2, objc2])
    assert "Used by a 1.0.0, b 1.0.0:\n\nPermission" in text and "own" not in re.findall(r"Used by (\S+)", text), text
    assert "Used by objc2 1.0.0:\n\nCopyright 2026 Mads Marquart" in text, "a text its archive leaves out"
    vendored = linked("vendored", source=None)
    named = linked("named", {"LICENSE": "MIT OR Apache-2.0", "README.md": mit})
    for lacking in (linked("none"), named, vendored):
        try:
            crates.linked_notices([own, lacking])
        except SystemExit as stop:
            assert f"no license text for {lacking['name']} 1.0.0" in str(stop.code), stop.code
        else:
            raise AssertionError(f"{lacking['name']} passed without a license text")
for file in crates.SUPPLIED.values():
    assert (crates.ROOT / "tools/crate-licenses" / file).is_file(), file

# Every license file oscairn.mk names exists in the tree, so legal-info does not fail on a moved vendored crate.
oscairn_mk = (here.parent / "buildroot/package/oscairn/oscairn.mk").read_text().replace("\\\n", " ")
declared_files = [
    path
    for line in re.findall(r"^OSCAIRN_LICENSE_FILES \+?= (.+)$", oscairn_mk, re.M)
    for path in line.split()
]
assert declared_files, "oscairn.mk: OSCAIRN_LICENSE_FILES not found"
for rel in declared_files:
    assert (here.parent.parent / rel).is_file(), f"oscairn.mk: missing license file {rel}"

# End-to-end CLI check: device-licenses.py produces index.json with every manifest package, Rust stdlib, and written offer.
with tempfile.TemporaryDirectory() as root:
    legal = legal_info(root)
    rust = Path(root) / "COPYRIGHT-library.html"
    rust.write_text("<p>Rust standard library copyright</p>", encoding="utf-8")
    out = Path(root) / "device-licenses"
    proc = subprocess.run(
        [sys.executable, str(here / "device-licenses.py"), str(legal), str(out), "--rust-notices", str(rust), "1.95.0"],
        check=True,
        capture_output=True,
        text=True,
    )
    assert "6 components" in proc.stdout, proc.stdout
    cli_index = json.loads((out / "index.json").read_text("utf-8"))
    assert {c["name"] for c in cli_index["components"]} == {"busybox", "xfont", "Rust standard library", *OWN}
    assert device.release() in cli_index["offer"] and "three years" in cli_index["offer"]

# End-to-end CLI check: a known-vulnerable package fixture (libcurl 7.80.0, as Buildroot's cve-check writes it)
# is caught and reported by cve-report.py, worst severity first, while resolved/not_affected entries are excluded.
with tempfile.TemporaryDirectory() as root:
    fixture_sbom = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.6",
        "components": [
            {"bom-ref": "libcurl", "name": "libcurl", "version": "7.80.0", "cpe": "cpe:2.3:a:haxx:libcurl:7.80.0:*:*:*:*:*:*:*"},
            {"bom-ref": "busybox", "name": "busybox", "version": "1.38.0"},
            {"bom-ref": "host-m4", "name": "m4", "version": "1.4.19"},
        ],
        "vulnerabilities": [
            {
                "id": "CVE-2022-27774",
                "analysis": {"state": "exploitable"},
                "affects": [{"ref": "libcurl"}],
                "ratings": [{"severity": "high", "method": "CVSSv31"}],
            },
            {
                "id": "CVE-2022-22576",
                "analysis": {"state": "exploitable"},
                "affects": [{"ref": "libcurl"}],
                "ratings": [{"severity": "medium"}, {"severity": "critical"}],
            },
            {
                "id": "CVE-2022-99999",
                "analysis": {"state": "exploitable"},
                "affects": [{"ref": "libcurl"}],
                "ratings": [],
            },
            {
                "id": "CVE-2022-00001",
                "analysis": {"state": "not_affected"},
                "affects": [{"ref": "libcurl"}],
                "ratings": [{"severity": "critical"}],
            },
            {
                "id": "CVE-2022-00002",
                "analysis": {"state": "resolved_with_pedigree"},
                "affects": [{"ref": "busybox"}],
                "ratings": [{"severity": "high"}],
            },
            {
                "id": "CVE-2022-55555",
                "analysis": {"state": "exploitable"},
                "affects": [{"ref": "host-m4"}],
                "ratings": [{"severity": "low"}],
            },
        ],
    }
    cdx_path = Path(root) / "oscairn_qemu_aarch64_defconfig.cdx.json"
    cdx_path.write_text(json.dumps(fixture_sbom), encoding="utf-8")
    proc = subprocess.run(
        [sys.executable, str(here / "cve-report.py"), str(cdx_path)],
        check=True,
        capture_output=True,
        text=True,
    )
    report = proc.stdout
    assert "# Known vulnerabilities: oscairn_qemu_aarch64_defconfig" in report, report
    assert "## On the device: 3" in report, report
    assert "## Only in the build's tools: 1" in report, report
    assert "| critical | libcurl | 7.80.0 | [CVE-2022-22576](https://nvd.nist.gov/vuln/detail/CVE-2022-22576) |" in report, report
    assert "| high | libcurl | 7.80.0 | [CVE-2022-27774](https://nvd.nist.gov/vuln/detail/CVE-2022-27774) |" in report, report
    assert "| unrated | libcurl | 7.80.0 | [CVE-2022-99999](https://nvd.nist.gov/vuln/detail/CVE-2022-99999) |" in report, report
    assert "| low | m4 | 1.4.19 | [CVE-2022-55555](https://nvd.nist.gov/vuln/detail/CVE-2022-55555) |" in report, report
    assert "CVE-2022-00001" not in report and "CVE-2022-00002" not in report, report
    assert report.index("CVE-2022-22576") < report.index("CVE-2022-27774") < report.index("CVE-2022-99999"), report

sbom = {"components": [{"bom-ref": "curl", "name": "curl", "version": "7.1"}, {"bom-ref": "host-m4", "name": "m4", "version": "1"}],
        "vulnerabilities": [
            {"id": "CVE-1", "analysis": {"state": "exploitable"}, "affects": [{"ref": "curl"}], "ratings": [{"severity": "low"}]},
            {"id": "CVE-2", "analysis": {"state": "exploitable"}, "affects": [{"ref": "curl"}, {"ref": "host-m4"}], "ratings": [{"severity": "medium"}, {"severity": "critical"}]},
            {"id": "CVE-3", "analysis": {"state": "resolved_with_pedigree"}, "affects": [{"ref": "curl"}]}]}
text = cve.report(sbom, "image")
assert "On the device: 2" in text and "build's tools: 1" in text and "CVE-3" not in text, text
assert text.index("| critical | curl | 7.1 | [CVE-2]") < text.index("| low | curl | 7.1 | [CVE-1]"), "the worst first"
assert "On the device: 0" in cve.report({}, "image")

# A vulnerability ruled out says why (os/README.md "Known vulnerabilities"): a comment right above it, or above the
# entries it follows; and none is named twice for a package.
ruled_out, reasoned = set(), False
for line in (here.parent / "buildroot/external.mk").read_text().splitlines():
    entry = re.fullmatch(r"(\w+)_IGNORE_CVES \+= (.+)", line)
    if entry:
        assert reasoned, f"external.mk: no reason above {line}"
        for name in entry[2].split():
            assert re.fullmatch(r"CVE-\d{4}-\d{4,}", name), f"external.mk: {name} in {line}"
            assert (entry[1], name) not in ruled_out, f"external.mk: {name} twice for {entry[1]}"
            ruled_out.add((entry[1], name))
    else:
        assert "_IGNORE_CVES" not in line or line.startswith("#"), f"external.mk: {line} is not `<PKG>_IGNORE_CVES += CVE-...`"
        reasoned = line.startswith("#")
assert ruled_out, "external.mk: the entries were not read"
print("ok")

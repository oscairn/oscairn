#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""The index builder's version 4 path (RFC 0050) on a sample tree, with the Rust oscairn-sign.

usage: test_build_index_v4.py <oscairn-sign (core/package/rust)>

Makes throwaway keys and a signed package of two platforms' builds, an asset library, an init
library and an optional example library; builds the index (version 2) and checks its parts, sizes,
blobs and ready-made archives; checks that a content-only update that leaves out the blobs the
repository holds is accepted and fetches only the changed part; and that each version 4 rule
refuses its release. Keys live only in a temporary folder.
"""
import gzip
import hashlib
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
BUILDER = HERE / "template" / "scripts" / "build-index.py"
SOURCE = {"url": "https://example.com/organ.git", "revision": "v2.1.0"}
failures = 0


def check(ok, what):
    global failures
    print(("ok   " if ok else "FAIL ") + what)
    failures += not ok


def run(*command):
    return subprocess.run([str(c) for c in command], capture_output=True, text=True, timeout=300)


def put(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data if isinstance(data, bytes) else data.encode())


def main(tool):
    temp = Path(tempfile.mkdtemp(prefix="oscairn-repo4-test-"))
    try:
        keys, made = temp / "keys", {}
        keys.mkdir()
        for name in ("publisher", "other", "root", "index"):
            # A key file as oscairn-sign key (the C++ tool's) writes one; its public key read back through a signature.
            key = keys / f"{name}.key"
            key.write_bytes(b"oscairn-key-1\n" + os.urandom(32).hex().encode() + b"\n")
            key.chmod(0o600)
            put(keys / "probe", "probe")
            out = run(tool, "file", key, keys / "probe", keys / "probe.sig")
            assert out.returncode == 0, out.stderr
            _, key_id, public = run(tool, "verify-file", keys / "probe", keys / "probe.sig").stdout.split()
            made[name] = (key_id, public)
        src = temp / "src"
        for platform in ("linux-arm64", "macos-arm64"):
            build = src / platform / "Organ.clap"
            put(build, f"not really a plugin for {platform}")
            out = run(tool, "build", keys / "publisher.key", "clap", "com.example.organ", "2.1.0", platform, build)
            check(out.returncode == 0 and "signed clap com.example.organ 2.1.0" in out.stdout, f"the {platform} build is signed: " + out.stderr.strip())
        put(src / "COPYING", "GNU GENERAL PUBLIC LICENSE\n")
        put(src / "init/Sounds/Init/sound.json", json.dumps({"format": "oscairn.sound", "info": {"id": "init", "name": "Init"}}))
        put(src / "examples/Performances/Demo/performance.json", json.dumps({"format": "oscairn.performance", "info": {"id": "demo", "name": "Demo"}}))

        def package(out, release="2.1.0", voicings=b'{"drawbars":"888000000"}', voicings_version="1.0.0", assets_id="com.example.organ.voicings", key="publisher", extra=()):
            folder = temp / f"voicings-{hashlib.sha256(voicings).hexdigest()[:8]}"
            put(folder / "Voicings/b3.json", voicings)
            result = run(tool, "package", "--key", keys / f"{key}.key", "--id", "com.example.organ", "--name", "Example Organ", "--release", release,
                         "--license", "GPL-3.0-or-later", "--license-file", src / "COPYING", "--source", SOURCE["url"], SOURCE["revision"],
                         "--plugin", "com.example.organ@2.1.0", "Example Organ",
                         "--build", f"linux-arm64={src / 'linux-arm64' / 'Organ.clap'}", "--build", f"macos-arm64={src / 'macos-arm64' / 'Organ.clap'}",
                         "--assets", assets_id, voicings_version, "Organ voicings", folder,
                         "--library", "com.example.organ.init", release, "Init", src / "init",
                         "--library", "com.example.organ.examples", release, "Examples", src / "examples", "--optional",
                         "--part-license", "library:com.example.organ.init", "CC0-1.0", "--part-source", "library:com.example.organ.init", "https://example.com/init.git", "v2.1.0", *extra, out)
            return result

        repo = temp / "packages-repo"
        shutil.copytree(HERE / "template", repo)
        signature = temp / "index-key.sig"
        # As build-index.py writes it to check the signature (write_bytes: exactly LF, no CR, #557), and as test_build_index.py does.
        (temp / "index-key.pub").write_bytes((made["index"][1] + "\n").encode())
        out = run(tool, "file", keys / "root.key", temp / "index-key.pub", signature)
        check(out.returncode == 0, "the root key signs the index key: " + out.stderr.strip())
        config = json.loads((repo / "repository-config.json").read_text())
        config.update(rootKey=made["root"][1], indexKey={"key": made["index"][1], "signature": json.loads(signature.read_text())[0]["signature"]})
        put(repo / "repository-config.json", json.dumps(config))
        put(repo / "publishers" / "com.example.json", json.dumps({
            "format": "oscairn.repository-publisher", "version": 1, "id": "com.example", "name": "Example Audio",
            "key": made["publisher"][1], "verification": "https://example.com/.well-known/oscairn-publisher.json"}))

        def submit(tree, olib, stem, **fields):  # fields override the record's, its `release` among them
            folder = tree / "packages" / "com.example.organ"
            folder.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(olib, folder / f"{stem}.olib")
            data = olib.read_bytes()
            record = {"format": "oscairn.repository-release", "version": 1, "id": "com.example.organ", "release": stem,
                      "publisher": "com.example", "summary": "A tonewheel organ", "license": "GPL-3.0-or-later", "tags": ["organ"],
                      "platforms": ["linux-arm64", "macos-arm64"], "source": SOURCE,
                      "archive": {"path": f"{stem}.olib", "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}, "yanked": None}
            record.update(fields)
            put(folder / f"{stem}.json", json.dumps(record))

        def build(tree, site, cache):
            return run(sys.executable, "-I", BUILDER, "--repo", tree, "--oscairn-sign", tool, "--cache", cache, "--out", site, "--serial", "7",
                       "--exports", Path(str(site) + "-exports"))

        first = temp / "2.1.0.olib"
        out = package(first)
        check(out.returncode == 0 and "packed com.example.organ 2.1.0 with 6 parts, signed by" in out.stdout, "oscairn-sign packs the release: " + out.stdout + out.stderr)
        submit(repo, first, "2.1.0")
        site, cache = temp / "site", temp / "cache"
        out = build(repo, site, cache)
        check(out.returncode == 0, "a version 4 tree builds: " + out.stderr.strip())
        root = json.loads((site / "repository.json").read_text())
        index = json.loads(gzip.decompress((site / root["index"]["path"]).read_bytes()))
        check(index["version"] == 2, "the index is version 2")
        v = index["packages"][0]["versions"][0]
        check("pieces" not in v and v["manifest"]["sha256"] == hashlib.sha256(zipfile.ZipFile(first).read("library.json")).hexdigest(), "the version names its manifest, and no pieces")
        check([(p["kind"], p["role"], p["id"], p.get("items")) for p in v["parts"]] == [
            ("assets", "required", "com.example.organ.voicings", None), ("library", "required", "com.example.organ.init", 1), ("library", "optional", "com.example.organ.examples", 1)],
            "its parts: the asset library, the init library and the optional examples: " + json.dumps(v["parts"]))
        init = next(p for p in v["parts"] if p["id"] == "com.example.organ.init")
        check(init["license"] == "CC0-1.0" and init["source"] == {"url": "https://example.com/init.git", "revision": "v2.1.0"} and "license" not in next(p for p in v["parts"] if p["id"] == "com.example.organ.examples"),
              "the index keeps a library part's own license and source, and names none for a part that has none: " + json.dumps(v["parts"]))
        check(sorted(v["platforms"]) == ["linux-arm64", "macos-arm64"] and v["common"]["size"] > 0 and v["plugins"][0]["platforms"] == ["linux-arm64", "macos-arm64"], "its platforms and common sizes")
        check(v["types"] == {"oscairn.sound": 1, "oscairn.performance": 1, "oscairn.asset": 1, "clap": 1}, "its types: " + json.dumps(v["types"]))
        blobs = (site / "blobs.txt").read_text().split()
        check(all((cache / b).is_file() and hashlib.sha256((cache / b).read_bytes()).hexdigest() == b for b in blobs) and v["manifest"]["sha256"] in blobs and v["signature"]["sha256"] in blobs,
              f"every blob, the manifest and its signature are in the cache under their hashes ({len(blobs)})")
        exports = sorted(p.name for p in Path(str(site) + "-exports").iterdir())
        check(exports == ["com.example.organ-2.1.0-linux-arm64.olib", "com.example.organ-2.1.0-macos-arm64.olib"], "a ready-made archive per platform: " + json.dumps(exports))
        made_for = Path(str(site) + "-exports") / exports[0]
        out = run(tool, "verify", "--platform", "linux-arm64", made_for)
        check(out.returncode == 0 and "absent clap com.example.organ 2.1.0 macos-arm64" in out.stdout and "part library com.example.organ.examples" in out.stdout,
              "the linux-arm64 archive holds every part but the macOS build: " + out.stdout + out.stderr)
        sig = temp / "repository.sig"
        out = run(tool, "file", keys / "index.key", site / "repository.json", sig)
        verified = run(tool, "verify-file", site / "repository.json", sig)
        check(out.returncode == 0 and verified.returncode == 0 and made["index"][0] in verified.stdout, "the root is signed and checked with the index key")

        # A content-only update: new voicings, the same builds and libraries; the submission leaves out the blobs the repository holds.
        second = temp / "2.1.1.olib"
        out = package(second, release="2.1.1", voicings=b'{"drawbars":"008800000"}', voicings_version="1.0.1")
        check(out.returncode == 0, "the update packs: " + out.stderr.strip())
        stripped = temp / "2.1.1-stripped.olib"
        with zipfile.ZipFile(second) as z, zipfile.ZipFile(stripped, "w", zipfile.ZIP_STORED) as to:
            for info in z.infolist():
                if info.filename in ("library.json", "library.sig") or not (cache / info.filename.rsplit("/", 1)[-1]).is_file():
                    to.writestr(info, z.read(info))
        kept = len(zipfile.ZipFile(stripped).namelist())
        check(kept < len(zipfile.ZipFile(second).namelist()), f"the update's submission leaves out what the repository holds ({kept} entries)")
        submit(repo, stripped, "2.1.1")
        out = build(repo, temp / "site2", cache)
        check(out.returncode == 0, "it is accepted with the repository's blobs: " + out.stderr.strip())
        index = json.loads(gzip.decompress((temp / "site2" / json.loads((temp / "site2" / "repository.json").read_text())["index"]["path"]).read_bytes()))
        old, new = index["packages"][0]["versions"]
        check(old["platforms"] == new["platforms"] and [p["version"] for p in new["parts"]][0] == "1.0.1", "the update's build parts are the same; its asset library is 1.0.1")

        # Each rule of a version 4 repository refuses the release that breaks it.
        def refused(what, needle, olib_args=None, record=None, tree_edit=None):
            tree = temp / f"case-{what.replace(' ', '-')}"
            shutil.copytree(repo, tree)
            if olib_args is not None:
                olib = temp / f"{what.replace(' ', '-')}.olib"
                made_now = package(olib, **olib_args)
                if made_now.returncode != 0:
                    check(needle in made_now.stderr, f"{what}: oscairn-sign refuses it: {made_now.stderr.strip()}")
                    return
                submit(tree, olib, olib_args.get("release", "2.1.2"), **(record or {}))
            if tree_edit:
                tree_edit(tree)
            out = build(tree, temp / f"site-{what.replace(' ', '-')}", cache)
            check(out.returncode == 1 and needle in out.stderr, f"{what}: {out.stderr.strip()}")

        refused("an asset version with another listing", "a new listing needs a new version", {"release": "2.1.2", "voicings": b'{"drawbars":"000000008"}'})
        refused("a part outside the publisher", "is not under its publisher's ID com.example", {"release": "2.1.2", "assets_id": "org.other.voicings"})
        refused("a release that is not the package's", "`release` is not the package's (2.1.2)", {"release": "2.1.2", "voicings_version": "1.0.2"}, {"release": "2.1.3"},
                lambda t: (t / "packages/com.example.organ/2.1.2.json").rename(t / "packages/com.example.organ/2.1.3.json"))
        refused("a package signed by another key", "is not signed by its publisher's key", {"release": "2.1.2", "voicings_version": "1.0.2", "key": "other"})
        refused("an asset library nobody carries", "needs the asset library com.example.missing 1 or later",
                {"release": "2.1.2", "voicings_version": "1.0.2", "extra": ("--asset-dependency", "com.example.missing", "1")})

        def leave_out(tree):
            olib = temp / "left-out.olib"
            package(olib, release="2.1.2", voicings=b'{"drawbars":"123456780"}', voicings_version="1.0.3")
            with zipfile.ZipFile(olib) as z, zipfile.ZipFile(temp / "left-out-stripped.olib", "w") as to:
                for info in z.infolist():
                    if info.filename in ("library.json", "library.sig") or (cache / info.filename.rsplit("/", 1)[-1]).is_file():
                        to.writestr(info, z.read(info))
            submit(tree, temp / "left-out-stripped.olib", "2.1.2")
        refused("a submission without blobs the repository lacks", "does not have the assets part com.example.organ.voicings 1.0.3", tree_edit=leave_out)

        # The one-kind forms write version 4 with version 3's arguments.
        short = temp / "short"
        out = run(tool, "plugin-package", "--license", "MIT", short / "p.olib", "clap", "com.example.organ", "2.1.0", "Organ", f"linux-arm64={src / 'linux-arm64' / 'Organ.clap'}")
        verified = run(tool, "verify", short / "p.olib")
        check(out.returncode == 0 and "part build - - linux-arm64" in verified.stdout and f"build clap com.example.organ 2.1.0 linux-arm64 {made['publisher'][0]}" in verified.stdout,
              "plugin-package writes a package of one build part: " + out.stderr + verified.stdout + verified.stderr)
        out = run(tool, "asset-package", "--license", "MIT", short / "a.olib", "com.example.a", "1.0", "A", src / "init")
        check(out.returncode == 0 and "part assets com.example.a 1.0 -" in run(tool, "verify", short / "a.olib").stdout, "asset-package writes one assets part: " + out.stderr)
        out = run(tool, "library-package", "--license", "MIT", short / "l.olib", "com.example.l", "L", src / "init")
        check(out.returncode == 0 and "part library com.example.l 1 -" in run(tool, "verify", short / "l.olib").stdout, "library-package writes one library part: " + out.stderr)
        # A build loading a Homebrew library: refused, packed only when told, and reported by verify.
        lib = b"/opt/homebrew/lib/libfftw3.3.dylib"
        command = struct.pack("<III", 0xC, 64, 24) + bytes(12) + lib
        put(temp / "brew" / "Brew.clap", struct.pack("<8I", 0xFEEDFACF, 0x0100000C, 0, 8, 1, 64, 0, 0) + command.ljust(64, b"\0"))
        args = ["plugin-package", "--license", "MIT", short / "brew.olib", "clap", "com.example.brew", "1.0", "Brew", f"macos-arm64={temp / 'brew' / 'Brew.clap'}"]
        out = run(tool, *args)
        check(out.returncode != 0 and lib.decode() in out.stderr and not (short / "brew.olib").exists(), "a build loading a Homebrew library is refused: " + out.stderr.strip())
        out = run(tool, *args[:3], "--allow-outside-libraries", *args[3:])
        verified = run(tool, "verify", short / "brew.olib")
        check(out.returncode == 0 and "outside" in out.stdout and f"outside clap com.example.brew 1.0 macos-arm64 Brew.clap: {lib.decode()}" in verified.stdout,
              "packed when told, and verify reports it: " + out.stdout + verified.stdout + verified.stderr)
    finally:
        shutil.rmtree(temp, ignore_errors=True)
    print(f"{failures} failed" if failures else "all passed")
    return 1 if failures else 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        sys.exit(2)
    sys.exit(main(sys.argv[1]))

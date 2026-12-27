#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""What the index builder makes of a package's parts (RFC 0050), on a sample tree.

usage: test_build_index_v4.py <oscairn-sign (core/package/rust)>

Makes throwaway keys and a signed package of two platforms' builds, an asset library, an init
library and an optional example library; builds the index (version 2) and checks its parts, sizes,
blobs and ready-made archives; checks that a content-only update that leaves out the blobs the
repository holds is accepted and fetches only the changed part; and that each version 4 rule
refuses its release, an app part or a type of another package's among them; and that the builder and
the snapshot tools bound what they unpack, follow and copy. Keys live only in a temporary folder.
"""
import gzip
import hashlib
import importlib.util
import json
import shutil
import struct
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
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


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


def tool_limits(temp):
    """The builder's and the snapshot tools' own bounds on what they unpack, follow and copy (#967)."""
    b = module("build_index", BUILDER)
    bomb = gzip.compress(b"\0" * (1 << 20), mtime=0)
    try:
        b.gunzip(bomb, 1 << 19)
        check(False, "a gzip file unpacking past its bound is refused by the builder")
    except ValueError:
        check(b.gunzip(bomb, 1 << 20) == b"\0" * (1 << 20), "a gzip file unpacking past its bound is refused by the builder, one within it read")
    try:
        b.HttpsRedirects().redirect_request(urllib.request.Request("https://example.com/a.olib"), None, 302, "Found", {}, "http://example.com/a.olib")
        check(False, "a download is never redirected away from https://")
    except urllib.error.URLError:
        check(True, "a download is never redirected away from https://")
    with zipfile.ZipFile(temp / "lying.zip", "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("library.json", b"{" + b" " * (1 << 20) + b"}")
    with zipfile.ZipFile(temp / "lying.zip") as z:
        try:
            b.read_capped(z, "library.json", 1 << 16)
            check(False, "a zip entry is read only to its bound")
        except ValueError:
            check(True, "a zip entry is read only to its bound")
    record = temp / "linked" / "1.json"
    put(temp / "elsewhere.olib", b"archive")
    record.parent.mkdir(parents=True)
    (record.parent / "1.olib").symlink_to(temp / "elsewhere.olib")
    data = (temp / "elsewhere.olib").read_bytes()
    problems = b.Problems()
    (temp / "linked-cache").mkdir()
    fetched = b.fetch({"archive": {"path": "1.olib", "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}}, record, temp / "linked-cache", problems)
    check(fetched is None and any("must name a file beside the record" in p for p in problems), "an archive.path that is a link is refused: " + json.dumps(problems))
    pre = module("preinstall_fetch", HERE.parent / "preinstall-fetch.py")
    try:
        pre.gunzip(bomb, 1 << 19)
        check(False, "a gzip file unpacking past its bound is refused by preinstall-fetch and mirror")
    except SystemExit:
        check(True, "a gzip file unpacking past its bound is refused by preinstall-fetch and mirror")
    check(not pre.NAMED.fullmatch("index/../../etc/passwd") and pre.NAMED.fullmatch("index/" + "a" * 64 + ".json.gz")
          and not pre.HEX64.fullmatch("../" + "a" * 61) and not pre.ID.fullmatch("../x") and pre.ID.fullmatch("com.example.organ"),
          "preinstall-fetch takes only the paths, digests and package IDs a repository may name")


def main(tool):
    temp = Path(tempfile.mkdtemp(prefix="oscairn-repo4-test-"))
    try:
        tool_limits(temp)
        keys, made = temp / "keys", {}
        keys.mkdir()
        for name in ("publisher", "other", "root", "index"):
            out = run(tool, "key", keys / f"{name}.key")
            assert out.returncode == 0, out.stderr
            _, key_id, public = out.stdout.split()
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

        def submit(tree, olib, stem, package_id="com.example.organ", **fields):  # fields override the record's, its `release` among them
            folder = tree / "packages" / package_id
            folder.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(olib, folder / f"{stem}.olib")
            data = olib.read_bytes()
            record = {"format": "oscairn.repository-release", "version": 1, "id": package_id, "release": stem,
                      "publisher": "com.example", "summary": "A tonewheel organ", "license": "GPL-3.0-or-later", "tags": ["organ"],
                      "platforms": ["linux-arm64", "macos-arm64"], "source": SOURCE,
                      "archive": {"path": f"{stem}.olib", "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}, "yanked": None}
            record.update(fields)
            put(folder / f"{stem}.json", json.dumps(record))

        def build(tree, site, cache):
            return run(sys.executable, "-I", BUILDER, "--repo", tree, "--oscairn-sign", tool, "--cache", cache, "--out", site, "--serial", "7",
                       "--exports", Path(str(site) + "-exports"))

        # A declared model item, packed by the real format-4 writer. Its manifest item is added
        # before the whole package is signed again; the files and listing are the writer's own.
        model_src = src / "models"
        model_doc = b'{"format":"com.example.test.lib.model","info":{"id":"b3","name":"B3"},"drawbars":"888"}'
        put(model_src / "Items/com.example.test.lib.model/B3.omodel/model.json", model_doc)
        put(model_src / "Items/com.example.test.lib.model/B3.omodel/extra.bin", b"extra")
        put(model_src / "Types/com.example.test.lib/model.json", json.dumps({
            "format": "oscairn.type", "version": 1, "id": "com.example.test.lib.model", "name": "Model", "plural": "Models",
            "recognize": {"folder": ".omodel", "document": "model.json", "format": "com.example.test.lib.model"},
            "storage": "managed", "folder": "Items/com.example.test.lib.model", "identity": "id", "fields": []}))
        put(model_src / "Types/com.example.test.lib/waveform.json", json.dumps({
            "format": "oscairn.type", "version": 1, "id": "com.example.test.lib.waveform", "name": "Waveform", "plural": "Waveforms",
            "recognize": {"extensions": [".owf"]}, "storage": "content", "folder": "Items/com.example.test.lib.waveform", "identity": "content",
            "handler": "waveform", "fields": []}))
        put(model_src / ("Items/com.example.test.lib.waveform/" + "a" * 64 + ".owf"), b"wave")
        model_lib = temp / "model-lib.olib"
        out = run(tool, "library-package", "--key", keys / "publisher.key", "--license", "MIT", model_lib, "com.example.test.lib", "Models", model_src)
        assert out.returncode == 0, out.stderr
        with zipfile.ZipFile(model_lib) as z:
            manifest = json.loads(z.read("library.json"))
            for part in manifest["parts"]:
                if part["kind"] == "library":
                    part["items"] = [{"kind": "com.example.test.lib.model", "id": "b3", "name": "B3", "path": "Items/com.example.test.lib.model/B3.omodel", "signatures": []}]
            entries = {name: z.read(name) for name in z.namelist() if name != "library.sig"}
        entries["library.json"] = json.dumps(manifest, separators=(",", ":")).encode()
        with zipfile.ZipFile(model_lib, "w", zipfile.ZIP_STORED) as z:
            for name, data in entries.items():
                z.writestr(name, data)
        out = run(tool, "archive", keys / "publisher.key", model_lib)
        assert out.returncode == 0, out.stderr
        submit(repo, model_lib, "1", package_id="com.example.test.lib", license="MIT", platforms=[], source=None, tags=[])
        dependent_src = src / "dependent"
        put(dependent_src / ("Items/com.example.test.lib.waveform/" + "b" * 64 + ".owf"), b"dependent-wave")
        dependent = temp / "dependent.olib"
        out = run(tool, "library-package", "--key", keys / "publisher.key", "--license", "MIT",
                  "--package-dependency", "com.example.test.lib", "1", dependent, "com.example.organ.dependent", "Dependent", dependent_src)
        assert out.returncode == 0, out.stderr
        submit(repo, dependent, "1", package_id="com.example.organ.dependent", license="MIT", platforms=[], source=None, tags=[],
               dependencies={"packages": [{"id": "com.example.test.lib", "version": "1"}]})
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
        # library.cpp's infoSpan starts at key + 8, so the exact host summary retains `,"info":`.
        expected = hashlib.sha256(
            b'{"format":"com.example.test.lib.model","info":,"drawbars":"888"}\n'
            + b"extra.bin " + hashlib.sha256(b"extra").hexdigest().encode() + b"\n").hexdigest()
        model_version = next(p for p in index["packages"] if p["id"] == "com.example.test.lib")["versions"][0]
        model_part = next(p for p in model_version["parts"] if p["kind"] == "library")
        check(model_part.get("typed") == [
            {"type": "com.example.test.lib.model", "id": "b3", "sha256": expected},
            {"type": "com.example.test.lib.waveform", "id": "a" * 64, "sha256": hashlib.sha256(b"wave").hexdigest()}],
              "declared managed and handler items are indexed by their host-computed hashes: " + json.dumps(model_part))
        dependent_version = next(p for p in index["packages"] if p["id"] == "com.example.organ.dependent")["versions"][0]
        dependent_part = next(p for p in dependent_version["parts"] if p["kind"] == "library")
        check(dependent_part.get("typed") == [{"type": "com.example.test.lib.waveform", "id": "b" * 64, "sha256": hashlib.sha256(b"dependent-wave").hexdigest()}],
              "a dependency's handler declaration types that package's waveform files: " + json.dumps(dependent_part))
        check(model_version["types"] == {"com.example.test.lib.model": 1},
              "the release's type map uses the declared type ID, not an oscairn. prefix: " + json.dumps(model_version["types"]))
        check(all(p.get("typed") == [] for p in v["parts"] if p["kind"] == "library"),
              "every library part has typed, with Oscairn's own items excluded: " + json.dumps(v["parts"]))
        init = next(p for p in v["parts"] if p["id"] == "com.example.organ.init")
        check(init["license"] == "CC0-1.0" and init["source"] == {"url": "https://example.com/init.git", "revision": "v2.1.0"} and "license" not in next(p for p in v["parts"] if p["id"] == "com.example.organ.examples"),
              "the index keeps a library part's own license and source, and names none for a part that has none: " + json.dumps(v["parts"]))
        check(sorted(v["platforms"]) == ["linux-arm64", "macos-arm64"] and v["common"]["size"] > 0 and v["plugins"][0]["platforms"] == ["linux-arm64", "macos-arm64"], "its platforms and common sizes")
        check(v["types"] == {"oscairn.sound": 1, "oscairn.performance": 1, "oscairn.asset": 1, "clap": 1}, "its types: " + json.dumps(v["types"]))
        blobs = (site / "blobs.txt").read_text().split()
        check(all((cache / b).is_file() and hashlib.sha256((cache / b).read_bytes()).hexdigest() == b for b in blobs) and v["manifest"]["sha256"] in blobs and v["signature"]["sha256"] in blobs,
              f"every blob, the manifest and its signature are in the cache under their hashes ({len(blobs)})")
        exports = sorted(p.name for p in Path(str(site) + "-exports").iterdir())
        check(exports == ["com.example.organ-2.1.0-linux-arm64.olib", "com.example.organ-2.1.0-macos-arm64.olib", "com.example.organ.dependent-1.olib", "com.example.test.lib-1.olib"], "a ready-made archive per platform: " + json.dumps(exports))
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

        # A package declares only its own item types: one under another package's ID would take that package's type (#967).
        foreign_src = src / "foreign"
        put(foreign_src / "Types/com.example.test.lib/model.json", (model_src / "Types/com.example.test.lib/model.json").read_bytes())
        foreign = temp / "foreign.olib"
        out = run(tool, "library-package", "--key", keys / "publisher.key", "--license", "MIT", foreign, "com.example.organ.foreign", "Foreign", foreign_src)
        assert out.returncode == 0, out.stderr
        refused("a type under another package's ID", "its declared type Types/com.example.test.lib/model.json is not under its own ID com.example.organ.foreign",
                tree_edit=lambda t: submit(t, foreign, "1", package_id="com.example.organ.foreign", license="MIT", platforms=[], source=None, tags=[]))

        # An app part is code: signed by the publisher, and taken down whole when its digest is revoked (#967).
        app = temp / "app"
        put(app / "app.json", json.dumps({"format": "oscairn.app", "id": "com.example.organ.app", "appVersion": "1.0", "name": "Organ App", "builds": {"linux-arm64": "app.bin"}}))
        put(app / "app.bin", b"app code")
        refused("an app part its publisher did not sign", "the linux-arm64 app com.example.organ.app 1.0 is not signed by its publisher's key",
                {"release": "2.1.2", "voicings_version": "1.0.2", "extra": ("--app", f"linux-arm64={app}")})
        out = run(tool, "app", keys / "publisher.key", "linux-arm64", app)
        check(out.returncode == 0, "the publisher signs the app: " + out.stderr.strip())
        signed_app = temp / "signed-app.olib"
        out = package(signed_app, release="2.1.2", voicings_version="1.0.2", extra=("--app", f"linux-arm64={app}"))
        check(out.returncode == 0, "a package with a signed app part packs: " + out.stderr.strip())
        app_tree = temp / "case-signed-app"
        shutil.copytree(repo, app_tree)
        submit(app_tree, signed_app, "2.1.2")
        out = build(app_tree, temp / "site-signed-app", cache)
        check(out.returncode == 0, "a signed app part is accepted: " + out.stderr.strip())
        with zipfile.ZipFile(signed_app) as z:
            app_part = next(p for p in json.loads(z.read("library.json"))["parts"] if p["kind"] == "app")
        put(app_tree / "revoked.json", json.dumps({"format": "oscairn.repository-revocations", "version": 1, "keys": [], "versions": [],
                                                   "builds": [{"sha256": app_part["sha256"], "reason": "Malware found by a scanner", "date": "2026-12-27"}]}))
        out = build(app_tree, temp / "site-revoked-app", cache)
        served = (temp / "site-revoked-app" / "blobs.txt").read_text().split() if out.returncode == 0 else []
        check(out.returncode == 0 and served and app_part["listing"]["sha256"] not in served and app_part["listing"]["sha256"] in (temp / "site-revoked-app" / "removed.txt").read_text().split(),
              "a revoked app part is not served: " + out.stderr.strip())
        revoked_exports = sorted(p.name for p in (temp / "site-revoked-app-exports").iterdir())
        check("com.example.organ-2.1.2-linux-arm64.olib" not in revoked_exports,
              "a revoked app part's platform is not exported: " + json.dumps(revoked_exports))
        if "com.example.organ-2.1.2-macos-arm64.olib" in revoked_exports:
            with zipfile.ZipFile(temp / "site-revoked-app-exports" / "com.example.organ-2.1.2-macos-arm64.olib") as z:
                check(all(app_part["listing"]["sha256"] not in n for n in z.namelist()),
                      "another platform's export does not carry a revoked app part's blobs")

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

#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Builds an Oscairn repository (RFC 0031) from packages/, publishers/ and revoked.json.

Checks every release on the way: the records' schema, each archive's hash, archive safety and
every signature (through `oscairn-sign verify`), the publisher's key, the platform builds each
release claims, and that no build loads libraries from outside the system and its bundle. With --previous, also that no published release changed. Checks
revoked.json at least as strictly as a device reads it, since a list a device refuses takes the
whole repository off every device. Stores each release's blobs by hash and assembles from them a
ready-made archive per platform of each version, each checked with `oscairn-sign verify`. Writes
the repository's static tree to --out:

    repository.json            the root, unsigned: sign it with `oscairn-sign file`
    index/<sha256>.json.gz     the index
    index/<sha256>.delta.gz    with --previous-site, the change from the index published last
    revocations/<sha256>.json  the revocation list
    exports/<id>/<version>/<file>/index.html
                               each ready-made archive's stable address, a page sending the
                               browser on to <exportDownload><id>/<file>
    blobs.txt                  the SHA-256 of every blob, each in --cache under that name
    removed.txt                the SHA-256 of each blob only withdrawn versions, revoked keys' releases
                               and revoked builds have, for publishing to delete
    exports.txt                "<package ID> <file>" for each ready-made archive, in --exports

Releases are in package format 4 (RFC 0050: a manifest of parts, each listing its files as packs,
blobs and chunks); an earlier format is refused. A submission may leave out blobs found in --cache.
The index is version 2, naming each version's manifest and signature and listing its parts. A
withdrawn release whose archive is gone (taken down) is left out of it.

Standard library only. Exits 1 and lists every problem when anything is wrong.
"""
import argparse
import datetime
import gzip
import hashlib
import html
import json
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
import zlib
from pathlib import Path

MAX_ARCHIVE = 1900 * 2**20  # GitHub release assets must be under 2 GiB; headroom below it
MAX_RECORD = 1 << 20
MAX_INDEX = 256 << 20  # a device's bound on an index, unpacked (core/control/rust/src/files/repository.rs)
PLATFORMS = {"linux-arm64", "linux-x86_64", "macos-arm64", "macos-x86_64", "windows-x86_64"}
ID = re.compile(r"^[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)+$")  # reverse-DNS
VERSION = re.compile(r"^[A-Za-z0-9][A-Za-z0-9.+_-]{0,63}$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
HEX128 = re.compile(r"^[0-9a-f]{128}$")
DATE = re.compile(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$")
MAX_TEXT = 4096  # bytes; a device refuses longer text
MAX_MIRRORS = 8  # a device tries no more (core/control/rust/src/files/packages.rs, MAX_MIRRORS)
# Each revocation list and the fields of its entries, beside `reason` and `date`, with their shapes.
REVOCATIONS = {"keys": {"key": HEX64}, "versions": {"id": ID, "version": VERSION}, "builds": {"sha256": HEX64}}


class Problems(list):
    def add(self, where, what):
        self.append(f"{where}: {what}")


def gunzip(data, limit):
    """A gzip file's content, refused past `limit` bytes as it is unpacked, never all at once."""
    out = zlib.decompressobj(16 + zlib.MAX_WBITS)
    try:
        data = out.decompress(data, limit + 1)
    except zlib.error as e:
        raise ValueError(f"a damaged gzip file: {e}") from e
    if len(data) > limit or out.unconsumed_tail:
        raise ValueError(f"unpacks to more than {limit} bytes")
    if not out.eof:
        raise ValueError("a gzip file cut short")
    return data


def copy_capped(source, to, limit):
    """At most `limit` bytes from `source` into `to`: an entry's own word for its size is not trusted."""
    copied = 0
    while block := source.read(min(1 << 20, limit + 1 - copied)):
        copied += len(block)
        if copied > limit:
            raise ValueError(f"an entry is larger than {limit} bytes")
        to.write(block)


def read_capped(z, name, limit):
    """A zip entry's bytes, read to at most `limit` whatever its header says."""
    with z.open(name) as source:
        data = source.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"{name} is larger than {limit} bytes")
    return data


class HttpsRedirects(urllib.request.HTTPRedirectHandler):
    """A download follows a redirect only to another https:// address: never down to http://, or to anything else."""
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        if not newurl.startswith("https://"):
            raise urllib.error.URLError(f"a redirect away from https://: {newurl}")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def key_id(key):
    return sha256(bytes.fromhex(key))[:16]


def load(path, problems):
    try:
        if path.stat().st_size > MAX_RECORD:
            raise ValueError("over 1 MiB")
        value = json.loads(path.read_bytes())
        if not isinstance(value, dict):
            raise ValueError("not a JSON object")
        return value
    except (OSError, ValueError) as e:
        problems.add(path, f"cannot be read: {e}")
        return None


def text(record, field, where, problems, pattern=None):
    value = record.get(field)
    if not isinstance(value, str) or not value or (pattern and not pattern.match(value)):
        problems.add(where, f"`{field}` is missing or malformed")
        return None
    return value


def check_format(record, name, where, problems):
    if record.get("format") != name or record.get("version") != 1:
        problems.add(where, f"not format {name}, version 1")
        return False
    return True


def read_publishers(root, problems):
    publishers = {}
    for path in sorted((root / "publishers").glob("*.json")):
        p = load(path, problems)
        if p is None or not check_format(p, "oscairn.repository-publisher", path, problems):
            continue
        pid = text(p, "id", path, problems, ID)
        text(p, "name", path, problems)
        key = text(p, "key", path, problems, HEX64)
        verification = text(p, "verification", path, problems)
        if verification and not verification.startswith("https://"):
            problems.add(path, "`verification` is not an https:// address")
        if pid and pid != path.stem:
            problems.add(path, f"its file is not named {pid}.json")
        if pid and key:
            publishers[pid] = p
    for pid in publishers:  # a publisher must not own another's namespace: com could claim com.example's packages
        for other in publishers:
            if other != pid and other.startswith(pid + "."):
                problems.add("publishers", f"publisher IDs do not nest: {pid} is a prefix of {other}")
    return publishers


def fetch(record, record_path, cache, problems):
    """The archive in --cache under its SHA-256, copied or downloaded and checked, or None."""
    archive = record.get("archive")
    if not isinstance(archive, dict):
        problems.add(record_path, "`archive` is missing")
        return None
    digest = text(archive, "sha256", record_path, problems, HEX64)
    size = archive.get("size")
    if not isinstance(size, int) or not 0 < size <= MAX_ARCHIVE:
        problems.add(record_path, f"`archive.size` is missing or over {MAX_ARCHIVE} bytes (GitHub release assets must be under 2 GiB)")
        return None
    if not digest:
        return None
    target = cache / digest
    if target.is_file() and sha256_file(target) == digest:
        return target
    partial = cache / (digest + ".partial")
    try:
        if "path" in archive:
            name = archive["path"]
            if not isinstance(name, str) or "/" in name or "\\" in name or name.startswith(".") or (record_path.parent / name).is_symlink():
                problems.add(record_path, "`archive.path` must name a file beside the record")
                return None
            shutil.copyfile(record_path.parent / name, partial, follow_symlinks=False)
        elif isinstance(archive.get("url"), str) and archive["url"].startswith("https://"):
            with urllib.request.build_opener(HttpsRedirects).open(archive["url"], timeout=60) as response, open(partial, "wb") as out:
                received = 0
                for chunk in iter(lambda: response.read(1 << 20), b""):
                    received += len(chunk)
                    if received > size:
                        raise ValueError("larger than `archive.size`")
                    out.write(chunk)
        else:
            problems.add(record_path, "`archive` needs a `path` beside the record or an https:// `url`")
            return None
        if partial.stat().st_size != size or sha256_file(partial) != digest:
            raise ValueError("not the size and SHA-256 the record gives")
        partial.replace(target)
        return target
    except (OSError, ValueError) as e:
        partial.unlink(missing_ok=True)
        problems.add(record_path, f"the archive cannot be fetched: {e}")
        return None


def verify(tool, archive, where, problems, platform=None, blobs=None):
    """`oscairn-sign verify`: archive safety, every hash and every signature, and each build's
    libraries from outside the system and its bundle; with a platform, that its builds are there;
    with blobs, a folder of <sha256> files holding what the package leaves out. Its report,
    or None."""
    try:
        run = subprocess.run([tool, "verify", *(["--platform", platform] if platform else []), *(["--blobs", str(blobs)] if blobs else []), str(archive)],
                             capture_output=True, text=True, timeout=900)
    except (OSError, subprocess.TimeoutExpired) as e:
        problems.add(where, f"oscairn-sign verify did not run: {e}")
        return None
    if run.returncode != 0:
        problems.add(where, f"the archive is refused: {run.stderr.strip()}")
        return None
    report = {"archive": None, "builds": [], "apps": [], "outside": [], "absent": [], "parts": [], "absent-parts": []}
    for line in run.stdout.splitlines():
        words = line.split()
        if words[:1] == ["archive"] and len(words) == 3:
            report["archive"] = (words[1], words[2])
        elif words[:1] == ["build"] and len(words) == 6:
            report["builds"].append((words[1], words[2], words[3], words[4], words[5].split(",")))
        elif words[:1] == ["app"] and len(words) == 5:
            report["apps"].append((words[1], words[2], words[3], words[4].split(",")))  # ID, version, platform, signers
        elif words[:1] == ["absent"] and len(words) == 5:
            report["absent"].append(words[1:])  # format, ID, version, platform
        elif words[:1] == ["outside"] and len(words) >= 6:
            report["outside"].append(line.split(None, 5)[1:])  # format, ID, version, platform, what
        elif words[:1] in (["part"], ["absent-part"]) and len(words) == 6:
            report["parts" if words[0] == "part" else "absent-parts"].append(tuple(words[1:]))  # kind, ID, version, platform, listing
    return report


def zip_entry(name, size):
    """An entry as ready-made archives write it: the same bytes for the same content (RFC 0031)."""
    info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
    info.compress_type = zipfile.ZIP_STORED
    info.external_attr = 0o644 << 16
    info.create_system = 3
    info.file_size = size
    return info


def version_key(version):
    return [(0, int(part), "") if part.isdigit() else (1, 0, part) for part in re.split(r"[.+-]", version)]


def read_release(path, root, publishers, tool, cache, problems):
    r = load(path, problems)
    if r is None or not check_format(r, "oscairn.repository-release", path, problems):
        return None
    before = len(problems)
    pid = text(r, "id", path, problems, ID)
    release = text(r, "release", path, problems, VERSION)
    publisher = text(r, "publisher", path, problems, ID)
    text(r, "summary", path, problems)
    text(r, "license", path, problems)
    if (pid and path.parent.name != pid) or (release and path.stem != release):
        problems.add(path, "not at packages/<id>/<release>.json")
    if r.get("channel", "stable") not in ("stable", "beta"):
        problems.add(path, "`channel` is not stable or beta")
    if not isinstance(r.get("tags", []), list) or not all(isinstance(t, str) for t in r.get("tags", [])):
        problems.add(path, "`tags` is not a list of words")
    if r.get("yanked") is not None and not isinstance(r["yanked"], str):
        problems.add(path, "`yanked` is not null or a reason")
    if not isinstance(r.get("requires", {}), dict):
        problems.add(path, "`requires` is not an object")
    claimed = r.get("platforms", [])
    if not isinstance(claimed, list) or not set(claimed) <= PLATFORMS:
        problems.add(path, f"`platforms` names a platform not in {sorted(PLATFORMS)}")
        claimed = []
    if publisher and publisher not in publishers:
        problems.add(path, f"no publishers/{publisher}.json")
    elif pid and publisher and not pid.startswith(publisher + "."):
        problems.add(path, f"the package ID is not under its publisher's ID {publisher}")
    if len(problems) > before:
        return None

    archive = fetch(r, path, cache, problems)
    if not archive:
        return None
    if manifest4(archive) is None:
        problems.add(path, "the archive is not a package of format 4 (RFC 0050); pack it with oscairn-sign")
        return None
    return read_release4(r, path, publishers, tool, archive, cache, claimed, problems, before)


CHUNK = 16 << 20  # a version 4 package's chunk size (RFC 0050)


def plain(t):
    """A word of oscairn-sign verify's lines: text with no space or control character (#507)."""
    return isinstance(t, str) and t != "" and all(c.isprintable() and not c.isspace() for c in t)


def manifest4(archive):
    """A version 4 package's manifest (RFC 0050), or None for anything else. Nothing in it is
    trusted but its format until oscairn-sign verify has read the package whole."""
    try:
        with zipfile.ZipFile(archive) as z:
            manifest = json.loads(read_capped(z, "library.json", 16 << 20))
    except (OSError, KeyError, ValueError, zipfile.BadZipFile):
        return None
    return manifest if isinstance(manifest, dict) and manifest.get("format") == "oscairn.package" else None


def part_blobs(listing):
    """Each blob a part listing names, by SHA-256 and size: its packs, whole files and chunks."""
    out = {p["sha256"]: p["size"] for p in listing.get("packs", [])}
    for f in listing["files"]:
        if "chunks" in f:
            for n, c in enumerate(f["chunks"]):
                out[c] = min(CHUNK, f["size"] - n * CHUNK)
        elif "pack" not in f:
            out[f["sha256"]] = f["size"]
    return out

MAX_TYPED = 4096  # RFC 0052, "The Catalog lookup by hash": at most 4096 typed items per part.
MAX_ITEM_DOCUMENT = 4 << 20  # RFC 0052's library-document bound.


def info_span(data):
    """The top-level info object's byte span, as library.cpp's infoSpan reads it."""
    key = data.find(b',\"info\":{')
    if key < 0:
        raise ValueError("no info block")
    at, depth, quoted, escaped = key + 8, 0, False, False
    while at < len(data):
        ch = data[at]
        if quoted:
            if escaped:
                escaped = False
            elif ch == 92:
                escaped = True
            elif ch == 34:
                quoted = False
        elif ch == 34:
            quoted = True
        elif ch == 123:
            depth += 1
        elif ch == 125:
            depth -= 1
            if depth == 0:
                return key + 8, at + 1
        at += 1
    raise ValueError("an unfinished info block")


def part_file(listing, path):
    return next(f for f in listing["files"] if f["path"] == path)


def part_file_stream(listing, file, cache):
    """Yield a listed file's bytes without assembling a large whole or chunked file."""
    path = file["path"]
    if "pack" in file:
        digest = listing["packs"][file["pack"]]["sha256"]
        with zipfile.ZipFile(cache / digest) as pack, pack.open(path) as source:
            read = 0
            while block := source.read(1 << 20):
                read += len(block)
                if read > file["size"]:
                    raise ValueError(f"{path} is larger than its listed size")
                yield block
    elif "chunks" in file:
        for digest in file["chunks"]:
            with (cache / digest).open("rb") as source:
                while block := source.read(1 << 20):
                    yield block
    else:
        with (cache / file["sha256"]).open("rb") as source:
            while block := source.read(1 << 20):
                yield block


def read_part_file(listing, path, cache, limit):
    file = part_file(listing, path)
    data = bytearray()
    for block in part_file_stream(listing, file, cache):
        data.extend(block)
        if len(data) > limit:
            raise ValueError(f"{path} is larger than {limit} bytes")
    if len(data) != file["size"]:
        raise ValueError(f"{path} is not its listed size")
    return bytes(data)


def hash_part_file(listing, file, cache):
    digest = hashlib.sha256()
    size = 0
    for block in part_file_stream(listing, file, cache):
        digest.update(block)
        size += len(block)
    if size != file["size"]:
        raise ValueError(f"{file['path']} is not its listed size")
    return digest.hexdigest()


def declared_type(listing, path, cache):
    manifest = json.loads(read_part_file(listing, path, cache, 64 * 1024))
    if not isinstance(manifest, dict) or not isinstance(manifest.get("id"), str) or not isinstance(manifest.get("folder"), str):
        raise ValueError(f"{path} is not an item type manifest")
    recognize = manifest.get("recognize")
    if not isinstance(recognize, dict):
        raise ValueError(f"{path} has no recognize object")
    handler = manifest.get("handler")
    if handler is not None:
        extension = {"sample": ".osp", "waveform": ".owf"}.get(handler)
        if extension is None or manifest.get("storage") != "content" or manifest.get("identity") != "content" or recognize.get("extensions") != [extension]:
            raise ValueError(f"{path} does not declare a supported handler type")
        return {"type": manifest["id"], "folder": manifest["folder"], "handler": handler, "extension": extension}
    if manifest.get("storage") != "managed" or manifest.get("identity") != "id" or not isinstance(recognize.get("document"), str):
        raise ValueError(f"{path} does not declare a managed document type")
    return {"type": manifest["id"], "folder": manifest["folder"], "document": recognize["document"], "handler": None}


def typed4(packages, cache, problems):
    """RFC 0052's per-part catalog entries, using declarations from this repository and its dependencies."""
    by_package, by_part = {}, {}
    releases = [(r, v, f"packages/{r['id']}/{r['release']}.json") for rs in packages.values() for r, v in rs]
    for r, _, where in releases:
        for part, _, _ in r["_parts"]:
            if part["kind"] != "library":
                continue
            listing = json.loads((cache / part["listing"]["sha256"]).read_bytes())
            own = {}
            for file in listing["files"]:
                path = file["path"]
                if not path.startswith("Types/") or path.count("/") != 2 or not path.endswith(".json"):
                    continue
                if path.split("/")[1] != r["id"]:  # a package declares only its own types, as a device holds it to
                    problems.add(where, f"its declared type {path} is not under its own ID {r['id']}")
                    continue
                try:
                    declared = declared_type(listing, path, cache)
                    own[declared["type"]] = declared
                except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError, zipfile.BadZipFile) as e:
                    problems.add(where, f"its declared type {path} cannot be read: {e}")
            by_part[(r["id"], part["listing"]["sha256"])] = own
            by_package.setdefault(r["id"], {}).update(own)
    for r, version, where in releases:
        for part, _, _ in r["_parts"]:
            if part["kind"] != "library":
                continue
            try:
                allowed = {}
                for need in r["_needs_packages"]:
                    allowed.update(by_package.get(need["id"], {}))
                allowed.update(by_part.get((r["id"], part["listing"]["sha256"]), {}))
                listing = json.loads((cache / part["listing"]["sha256"]).read_bytes())
                typed = []
                for item in part.get("items", []):
                    kind = item.get("kind")
                    if not isinstance(kind, str):
                        raise ValueError("an item kind is not text")
                    declared = allowed.get(kind)
                    if declared is None or not declared.get("document") or kind in ("performance", "sound", "setlist", "sample") or kind.startswith("oscairn."):
                        continue
                    prefix = item["path"] + "/"
                    document = prefix + declared["document"]
                    if item["path"].rsplit("/", 1)[0] != declared["folder"] or document not in {f["path"] for f in listing["files"]}:
                        raise ValueError(f"item {item['path']} is not in the folder and document of {kind}")
                    data = read_part_file(listing, document, cache, MAX_ITEM_DOCUMENT)
                    start, end = info_span(data)
                    summary = data[:start] + data[end:] + b"\n"
                    others = [f for f in listing["files"] if f["path"].startswith(prefix) and f["path"] != document]
                    others.sort(key=lambda f: f["path"][len(prefix):].encode())
                    for file in others:
                        relative = file["path"][len(prefix):]
                        summary += relative.encode() + b" " + hash_part_file(listing, file, cache).encode() + b"\n"
                    typed.append({"type": declared["type"], "id": item["id"], "sha256": sha256(summary)})
                for declared in allowed.values():
                    if not declared.get("handler") or declared["type"].startswith("oscairn."):
                        continue
                    prefix, extension = declared["folder"] + "/", declared["extension"]
                    for file in listing["files"]:
                        path = file["path"]
                        if not path.startswith(prefix):
                            continue
                        name = path[len(prefix):]
                        item_id = name[:-len(extension)] if name.endswith(extension) else ""
                        # RFC 0023's handler archive name is <id><extension>; RFC 0052 uses that ID and the file hash.
                        if "/" in name or len(item_id) != 64 or any(c not in "0123456789abcdef" for c in item_id):
                            raise ValueError(f"a handler file is not <id><extension>: {path}")
                        typed.append({"type": declared["type"], "id": item_id, "sha256": hash_part_file(listing, file, cache)})
                if len(typed) > MAX_TYPED:
                    problems.add(where, f"library part {part['id']} has more than {MAX_TYPED} typed items")
                    continue
                for listed in version["parts"]:
                    if listed["kind"] == "library" and listed["id"] == part["id"] and listed["version"] == part["version"]:
                        listed["typed"] = typed
            except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError, zipfile.BadZipFile, StopIteration) as e:
                problems.add(where, f"library part {part.get('id', '?')} cannot be indexed by hash: {e}")


def read_release4(r, path, publishers, tool, archive, cache, claimed, problems, before):
    """A version 4 release (RFC 0050): checked whole through oscairn-sign verify, every blob it
    leaves out found in --cache, and its blobs stored in --cache by hash."""
    pid, release, publisher = r["id"], r["release"], r["publisher"]
    manifest = manifest4(archive)
    parts = [p for p in manifest.get("parts", []) if isinstance(p, dict)] if isinstance(manifest.get("parts"), list) else []
    builds = [(b.get("format"), b.get("id"), b.get("version"), p.get("platform")) for p in parts if isinstance(p.get("builds"), list) for b in p["builds"] if isinstance(b, dict)]
    plugins = manifest.get("plugins") if isinstance(manifest.get("plugins"), list) else []
    words = [w for b in builds for w in b] + [p.get(k) for p in parts + [q for q in plugins if isinstance(q, dict)] for k in ("id", "version")]
    # The report is lines of words: refuse what could split or forge a line before verifying (#507).
    if not all(plain(w) for w in words if w is not None):
        problems.add(path, "an ID or version holds a space or a control character")
        return None
    report = verify(tool, archive, path, problems, blobs=cache)
    if not report:
        return None
    # Exactly one line for each build and each part the manifest lists (#505).
    wanted_parts = sorted((p["kind"], p.get("id") or "-", p.get("version") or "-", p.get("platform") or "-", p["listing"]["sha256"]) for p in parts)
    if (sorted([tuple(b[:4]) for b in report["builds"]] + [tuple(a) for a in report["absent"]]) != sorted(builds)
            or sorted(report["parts"] + report["absent-parts"]) != wanted_parts):
        problems.add(path, "oscairn-sign verify does not report each build and part the manifest lists")
        return None
    for kind, part_id, version, platform, listing in report["absent-parts"]:  # a submission is whole, but for blobs the repository holds
        problems.add(path, f"the package leaves out its {kind} part {part_id if part_id != '-' else platform} ({listing}), which this repository does not hold; submit it")
    signer = key_id(publishers[publisher]["key"])
    if report["archive"] is None or report["archive"][0] != pid:
        problems.add(path, f"the package's ID is not {pid}")
    elif report["archive"][1] != signer:
        problems.add(path, f"the package is not signed by its publisher's key {signer} (it is {report['archive'][1]})")
    for fmt, plugin, version, platform, signers in report["builds"]:
        if signer not in signers:
            problems.add(path, f"the {platform} build of {fmt} {plugin} {version} is not signed by its publisher's key {signer}")
    if sorted(a[:3] for a in report["apps"]) != sorted(q[1:4] for q in report["parts"] if q[0] == "app"):
        problems.add(path, "oscairn-sign verify does not report each app part the manifest lists")
    for app, version, platform, signers in report["apps"]:
        if signer not in signers:
            problems.add(path, f"the {platform} app {app} {version} is not signed by its publisher's key {signer}")
    for fmt, plugin, version, platform, what in report["outside"]:
        problems.add(path, f"the {platform} build of {fmt} {plugin} {version} loads a library from outside the system and its bundle, which a device does not have: {what}")
    held = {(b[0], b[1], b[2]) for b in report["builds"]}
    for plugin in sorted(held):
        have = {b[3] for b in report["builds"] if b[:3] == plugin}
        for platform in claimed:
            if platform not in have:
                problems.add(path, f"claims {platform} but {plugin[0]} {plugin[1]} {plugin[2]} has no build for it")
    if claimed and not held:
        problems.add(path, "claims platforms but holds no plugin builds")
    if manifest["release"] != release:
        problems.add(path, f"`release` is not the package's ({manifest['release']})")
    for p in parts:
        if "id" in p and not p["id"].startswith(publisher + "."):
            problems.add(path, f"the {p['kind']} part {p['id']} is not under its publisher's ID {publisher}")
    if manifest.get("license") and r.get("license") != manifest["license"]:
        problems.add(path, f"`license` is not the package's ({manifest['license']})")
    if r.get("source") != manifest.get("source"):
        problems.add(path, f"`source` is not the package's ({json.dumps(manifest.get('source'))})")
    needs_packages = manifest.get("dependencies", {}).get("packages", [])
    if r.get("dependencies", {"packages": []}) != {"packages": needs_packages}:
        problems.add(path, f"`dependencies` is not the package's ({json.dumps({'packages': needs_packages})})")
    if len(problems) > before:
        return None

    # Its blobs into --cache by hash, and the index's facts: each part's download and installed sizes.
    blobs, sizes, listings = set(), [], []
    with zipfile.ZipFile(archive) as z:
        def keep(digest, data=None, size=0):
            blobs.add(digest)
            if (cache / digest).is_file():
                return
            partial = cache / (digest + ".partial")
            if data is not None:
                partial.write_bytes(data)
            else:
                with z.open(f"blobs/{digest[:2]}/{digest}") as source, open(partial, "wb") as to:
                    copy_capped(source, to, size)
            partial.replace(cache / digest)

        def read_blob(digest, size):
            return (cache / digest).read_bytes() if (cache / digest).is_file() else read_capped(z, f"blobs/{digest[:2]}/{digest}", size)

        manifest_bytes, signature_bytes = read_capped(z, "library.json", 16 << 20), read_capped(z, "library.sig", 64 << 10)
        keep(sha256(manifest_bytes), manifest_bytes)
        keep(sha256(signature_bytes), signature_bytes)
        for p in parts:
            listing_bytes = read_blob(p["listing"]["sha256"], p["listing"]["size"])
            listing = json.loads(listing_bytes)
            named = {p["listing"]["sha256"]: len(listing_bytes), **part_blobs(listing)}
            for digest, size in named.items():
                keep(digest, size=size)
            listings.append(sorted(named))
            sizes.append({"size": sum(named.values()), "installed": p["installed"]})
    types, platforms, common, index_parts = {}, {}, {"size": 0, "installed": 0}, []
    for p, size in zip(parts, sizes):
        for item in p.get("items", []):
            kind = item["kind"]
            type_id = "oscairn." + kind if kind in ("performance", "sound", "setlist", "sample") else kind
            types[type_id] = types.get(type_id, 0) + 1
        if p["kind"] == "assets":
            types["oscairn.asset"] = types.get("oscairn.asset", 0) + 1
        if p["kind"] == "build":
            into = platforms.setdefault(p["platform"], {"size": 0, "installed": 0})
        elif p["role"] == "required":
            into = common
        else:
            into = {"size": 0, "installed": 0}  # an optional part is listed with its own sizes, never summed
        into["size"] += size["size"]
        into["installed"] += size["installed"]
        if p["kind"] in ("assets", "library"):
            index_parts.append({"kind": p["kind"], "role": p["role"], "id": p["id"], "version": p["version"], **({"items": len(p["items"])} if p["kind"] == "library" else {}),
                                **{k: p[k] for k in ("license", "source") if k in p}, **size})  # a part's own license and source, as its manifest names them
    for plugin in plugins:
        types[plugin["format"]] = types.get(plugin["format"], 0) + 1
    r["name"] = manifest["name"]
    r["_needs_packages"], r["_manifest"], r["_signer"] = needs_packages, manifest, signer
    r["_parts"] = list(zip(parts, listings, sizes))
    r["_blobs"], r["_manifest_bytes"], r["_signature_bytes"] = blobs, manifest_bytes, signature_bytes
    return r, {
        "version": release,
        "channel": r.get("channel", "stable"),
        "manifest": {"sha256": sha256(manifest_bytes), "size": len(manifest_bytes)},
        "signature": {"sha256": sha256(signature_bytes), "size": len(signature_bytes)},
        "packageSignature": True,
        "requires": {**r.get("requires", {}), **({"packages": needs_packages} if needs_packages else {})},
        "types": types,
        "plugins": [{"format": p["format"], "id": p["id"], "version": p["version"], "platforms": sorted({b[3] for b in report["builds"] if b[:3] == (p["format"], p["id"], p["version"])}),
                     **({"opensStateFrom": p["opensStateFrom"]} if "opensStateFrom" in p else {})} for p in plugins],
        "parts": index_parts,
        "platforms": platforms,
        "common": common,
        "estimates": {},
        "yanked": r.get("yanked"),
    }


def check4(packages, problems, excused=lambda r, where, what: False):
    """The rules across a version 4 repository (RFC 0050): one listing per (kind, ID, version)
    forever, a plugin version's builds never changed, each asset library and plugin ID under one
    publisher, and every asset library a plugin needs carried by its package or by one here, unless
    `excused` (a published release whose need was taken down)."""
    listings, builds, owners, carried = {}, {}, {}, {}
    releases = [(r, f"packages/{r['id']}/{r['release']}.json") for rs in packages.values() for r, _ in rs]
    for r, where in releases:
        for p, _, _ in r["_parts"]:
            if p["kind"] in ("assets", "library"):
                key = (p["kind"], p["id"], p["version"])
                first = listings.setdefault(key, (p["listing"]["sha256"], where))
                if first[0] != p["listing"]["sha256"]:
                    problems.add(where, f"its {p['kind']} part {p['id']} {p['version']} is not the one {first[1]} published: a new listing needs a new version")
                if p["kind"] == "assets":
                    owners.setdefault(("asset library", p["id"]), set()).add(r["publisher"])
                    if r.get("yanked") is None:
                        carried.setdefault(p["id"], []).append(p["version"])
            for b in p.get("builds", []):
                key = (b["format"], b["id"], b["version"], p["platform"])
                first = builds.setdefault(key, (b["sha256"], where))
                if first[0] != b["sha256"]:
                    problems.add(where, f"its {p['platform']} build of {b['format']} {b['id']} {b['version']} is not the one {first[1]} published: a plugin version's builds never change")
                owners.setdefault(("plugin", b["id"]), set()).add(r["publisher"])
    for (what, thing), publishers in sorted(owners.items()):
        if len(publishers) > 1:
            problems.add("packages", f"the {what} {thing} is published by {sorted(publishers)}; one ID has one publisher")
    for r, where in releases:
        own = {p["id"]: p["version"] for p, _, _ in r["_parts"] if p["kind"] == "assets"}
        for plugin in r["_manifest"]["plugins"]:
            for need in plugin.get("assets", []):
                have = ([own[need["id"]]] if need["id"] in own else []) + carried.get(need["id"], [])
                what = f"{plugin['id']} needs the asset library {need['id']} {need['version']} or later, which neither its package nor this repository has"
                if not any(version_key(v) >= version_key(need["version"]) for v in have) and not excused(r, where, what):
                    problems.add(where, what)


def assemble4(path, r, platform, cache, revoked_builds=()):
    """A ready-made version 4 archive (RFC 0050) from the blobs: the manifest and its signature,
    every non-revoked part but other platforms' builds and apps, each blob stored once, in hash order."""
    wanted = set()
    for p, named, _ in r["_parts"]:
        if code_digests(p) & revoked_builds:
            continue
        if p["kind"] not in ("build", "app") or p["platform"] == platform:
            wanted.update(named)
    with zipfile.ZipFile(path, "w", zipfile.ZIP_STORED) as out:
        for name, data in (("library.json", r["_manifest_bytes"]), ("library.sig", r["_signature_bytes"])):
            out.writestr(zip_entry(name, len(data)), data)
        for digest in sorted(wanted):
            with open(cache / digest, "rb") as source:
                size = (cache / digest).stat().st_size
                with out.open(zip_entry(f"blobs/{digest[:2]}/{digest}", size), "w") as to:
                    shutil.copyfileobj(source, to, 1 << 20)


def unchanged(previous, root, problems):
    """Published releases never change, but for `yanked`; a publisher's key never changes."""
    for old_path in sorted((previous / "packages").glob("*/*.json")):
        new_path = root / "packages" / old_path.relative_to(previous / "packages")
        old = load(old_path, problems)
        new = load(new_path, problems) if new_path.is_file() else None
        if new is None:
            problems.add(new_path, "a published release was removed; yank it instead")
        elif old is not None and {k: v for k, v in old.items() if k != "yanked"} != {k: v for k, v in new.items() if k != "yanked"}:
            problems.add(new_path, "a published release changed; publish a new version instead")
    for old_path in sorted((previous / "publishers").glob("*.json")):
        new_path = root / "publishers" / old_path.name
        old, new = load(old_path, problems), load(new_path, problems) if new_path.is_file() else None
        if old and (new is None or old.get("key") != new.get("key")):
            problems.add(new_path, "a publisher's key changed or was removed; key replacement is not built yet")


def unrevoked(previous, before, config, revoked, publishers, problems):
    """A device refuses an index key by the last list it kept, so a list must go on naming each one it
    revoked: only a publisher's key may leave it (an appeal granted). And an index key that was
    replaced must be in the list, or whoever holds the old one can still sign."""
    now, theirs = {e["key"] for e in revoked["keys"]}, {p["key"] for p in publishers.values()}
    for e in (before or {}).get("keys", []):
        if e["key"] not in now and e["key"] not in theirs:
            problems.add("revoked.json", f"no longer revokes {e['key']}, which is no publisher's key: an old index key stays revoked, or devices take it again")
    if (previous / "repository-config.json").is_file():
        old, new = index_key(load(previous / "repository-config.json", problems) or {}), index_key(config)
        if old and old != new and old not in now:
            problems.add("revoked.json", f"does not revoke the index key repository-config.json had before, {old}")


def index_key(config):
    return config["indexKey"].get("key") if isinstance(config.get("indexKey"), dict) else None


def read_revocations(path, config, problems):
    """revoked.json, or None when anything in it is wrong. A device (core/control/rust/src/files/repository.rs,
    revocations()) refuses the whole repository over a list it cannot read: the format and version
    1, all three lists, each entry an object with its fields as text of at most 4096 bytes, a
    non-empty reason, a YYYY-MM-DD date, keys and digests 64 lowercase hex digits. This is
    stricter: no unknown or repeated member (a device reads the first of a repeated one, Python
    the last), no repeated entry, ID and version shapes as in a release, real dates, a version
    that is the number 1 (Python takes true and 1.0 for 1, which a device refuses), and no
    revoking this repository's own root or index key, which makes devices refuse the root."""
    where, before = "revoked.json", len(problems)

    def members(pairs):
        names = [name for name, _ in pairs]
        repeated = sorted({name for name in names if names.count(name) > 1})
        if repeated:
            raise ValueError(f"a member is named twice: {', '.join(repeated)}")
        return dict(pairs)

    def constant(name):
        raise ValueError(f"{name} is not JSON")

    try:
        data = path.read_bytes()
        if len(data) > MAX_RECORD:
            raise ValueError("over 1 MiB")
        revoked = json.loads(data.decode("utf-8"), object_pairs_hook=members, parse_constant=constant)
        if not isinstance(revoked, dict):
            raise ValueError("not a JSON object")
    except (OSError, ValueError) as e:
        problems.add(where, f"cannot be read: {e}")
        return None
    if revoked.get("format") != "oscairn.repository-revocations" or type(revoked.get("version")) is not int or revoked["version"] != 1:
        problems.add(where, "not format oscairn.repository-revocations, version 1")
    for name in sorted(set(revoked) - {"format", "version", *REVOCATIONS}):
        problems.add(where, f"unknown member `{name}`")
    own = {config.get("rootKey"): "root key", index_key(config): "index key"}
    for list_name, fields in REVOCATIONS.items():
        entries = revoked.get(list_name)
        if not isinstance(entries, list):
            problems.add(where, f"`{list_name}` is missing or not a list (all three lists are present, empty when nothing is in them)")
            continue
        seen = {}
        for n, entry in enumerate(entries):
            at = f"{where}: {list_name}[{n}]"
            if not isinstance(entry, dict):
                problems.add(at, "not an object")
                continue
            for name in sorted(set(entry) - set(fields) - {"reason", "date"}):
                problems.add(at, f"unknown field `{name}`")
            ok = True
            for name, shape in {**fields, "reason": None, "date": DATE}.items():
                value = entry.get(name)
                try:
                    size = len(value.encode("utf-8")) if isinstance(value, str) else 0
                except UnicodeEncodeError:  # a lone surrogate, as \ud800
                    size = -1
                if name not in entry:
                    problems.add(at, f"`{name}` is missing")
                elif not isinstance(value, str) or size < 0:
                    problems.add(at, f"`{name}` is not text")
                elif value.strip() == "":
                    problems.add(at, f"`{name}` is empty")
                elif size > MAX_TEXT:
                    problems.add(at, f"`{name}` is over {MAX_TEXT} bytes")
                elif shape is HEX64 and not HEX64.match(value):
                    problems.add(at, f"`{name}` is not 64 lowercase hex digits: {value!r}")
                elif shape is DATE and not (DATE.match(value) and valid_date(value)):
                    problems.add(at, f"`date` is not a real date as YYYY-MM-DD: {value!r}")
                elif shape is not None and not shape.match(value):
                    problems.add(at, f"`{name}` is malformed: {value!r}")
                else:
                    continue
                ok = False
            if not ok:
                continue
            what = tuple(entry[name] for name in fields)
            if what in seen:
                problems.add(at, f"repeats {list_name}[{seen[what]}] ({' '.join(what)})")
            seen.setdefault(what, n)
            if list_name == "keys" and entry["key"] in own:
                problems.add(at, f"revokes this repository's own {own[entry['key']]}: every device would refuse the repository")
    return revoked if len(problems) == before else None


def withdrawn(path, revoked, publishers):
    """Whether the list withdraws a release record's version, or revokes its publisher's key."""
    key = publishers.get(str((load(path, Problems()) or {}).get("publisher")), {}).get("key")
    return any((e["id"], e["version"]) == (path.parent.name, path.stem) for e in revoked["versions"]) or any(e["key"] == key for e in revoked["keys"])


def valid_date(value):
    try:
        datetime.date.fromisoformat(value)
        return True
    except ValueError:
        return False


def check_delegation(config, tool, problems):
    """The root key's signature over the index key: oscairn-index-1\\0, the key's hex and a newline."""
    root_key, index = config.get("rootKey", ""), config.get("indexKey", {})
    if not (HEX64.match(root_key) and isinstance(index, dict) and HEX64.match(index.get("key", "")) and HEX128.match(index.get("signature", ""))):
        problems.add("repository-config.json", "`rootKey` and `indexKey` are not set (see README.md, Keys)")
        return
    with tempfile.TemporaryDirectory() as temp:
        key_file, sig_file = Path(temp) / "index-key.pub", Path(temp) / "index-key.sig"
        key_file.write_bytes((index["key"] + "\n").encode())
        sig_file.write_text(json.dumps([{"key": root_key, "signature": index["signature"]}]))
        run = subprocess.run([tool, "verify-file", str(key_file), str(sig_file)], capture_output=True, text=True, timeout=60)
        if run.returncode != 0:
            problems.add("repository-config.json", f"the root key's signature over the index key does not verify: {run.stderr.strip()}")


def write_named(out, folder, data, suffix):
    digest = sha256(data)
    (out / folder).mkdir(parents=True, exist_ok=True)
    (out / folder / (digest + suffix)).write_bytes(data)
    return {"path": f"{folder}/{digest}{suffix}", "sha256": digest, "size": len(data)}


def delta(previous, index, config, tool, out):
    """The change from the last published index to this one, for devices that have it: each
    package record that changed, whole, and the IDs removed. Written only when the previous root
    verifies with this repository's index key and its index is the one it names; otherwise
    devices fetch the whole index, so none is listed."""
    if not previous or not (previous / "repository.json").is_file():
        return []
    try:
        run = subprocess.run([tool, "verify-file", str(previous / "repository.json"), str(previous / "repository.sig")], capture_output=True, text=True, timeout=60)
        root = json.loads((previous / "repository.json").read_bytes())
        if run.returncode != 0 or config.get("indexKey", {}).get("key") not in run.stdout.split():
            raise ValueError("the previous root is not signed by the index key")
        if not HEX64.match(root["index"]["sha256"]) or root["index"]["path"] != f"index/{root['index']['sha256']}.json.gz":
            raise ValueError("the previous root names its index wrongly")
        gz = (previous / root["index"]["path"]).read_bytes()
        if sha256(gz) != root["index"]["sha256"]:
            raise ValueError("the previous index is not the one its root names")
        before = json.loads(gunzip(gz, MAX_INDEX))
    except (OSError, ValueError, KeyError, TypeError) as e:
        print(f"no delta: {e}", file=sys.stderr)
        return []
    if before.get("repository") != index["repository"] or not isinstance(before.get("serial"), int) or before["serial"] >= index["serial"]:
        return []
    old = {p["id"]: p for p in before.get("packages", [])}
    new = {p["id"]: p for p in index["packages"]}
    change = {"format": "oscairn.repository-delta", "version": 1, "repository": index["repository"], "from": before["serial"], "serial": index["serial"],
              "packages": [p for i, p in sorted(new.items()) if old.get(i) != p], "removed": sorted(set(old) - set(new))}
    named = write_named(out, "index", gzip.compress(dumps(change), mtime=0), ".delta.gz")
    return [dict(named, **{"from": before["serial"]})]


def dumps(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--repo", type=Path, default=Path("."), help="the submissions repository (default: here)")
    ap.add_argument("--oscairn-sign", required=True, help="the oscairn-sign tool")
    ap.add_argument("--cache", type=Path, required=True, help="where archives are kept by SHA-256")
    ap.add_argument("--out", type=Path, required=True, help="where the repository's tree is written")
    ap.add_argument("--serial", type=int, required=True, help="the index's serial; higher than any before")
    ap.add_argument("--previous", type=Path, help="the repository before this change, to check nothing published changed")
    ap.add_argument("--previous-site", type=Path, help="the last published root, its signature and index, to write a delta from")
    ap.add_argument("--check", action="store_true", help="for a pull request: the root and index keys need not be set")
    ap.add_argument("--exports", type=Path, help="where the ready-made archives are written (default: made, checked and dropped)")
    args = ap.parse_args()
    root, problems = args.repo, Problems()
    args.cache.mkdir(parents=True, exist_ok=True)

    config = load(root / "repository-config.json", problems) or {}
    text(config, "repository", "repository-config.json", problems, ID)
    blob_base = text(config, "blobBase", "repository-config.json", problems)
    if blob_base and not blob_base.startswith("https://"):
        problems.add("repository-config.json", "`blobBase` is not an https:// address")
    export_download = config.get("exportDownload")  # none: no ready-made archives
    if export_download is not None and not (isinstance(export_download, str) and export_download.startswith("https://") and export_download.endswith("-")):
        problems.add("repository-config.json", "`exportDownload` is not an https:// address ending in `-` (the tag's start, as `blobBase`)")
    mirrors = config.get("mirrors", [])
    if not isinstance(mirrors, list) or not all(isinstance(m, str) and re.match(r"^(https://[^/\s]|http://127\.0\.0\.1[:/])\S*$", m) for m in mirrors):
        problems.add("repository-config.json", "`mirrors` is not a list of https:// addresses")
    elif len(mirrors) > MAX_MIRRORS or len({m.rstrip("/") for m in mirrors}) != len(mirrors):
        problems.add("repository-config.json", f"`mirrors` names one twice, or more than the {MAX_MIRRORS} a device tries")
    if not args.check or config.get("rootKey"):
        check_delegation(config, args.oscairn_sign, problems)
    if args.previous:
        unchanged(args.previous, root, problems)

    publishers = read_publishers(root, problems)
    revoked = read_revocations(root / "revoked.json", config, problems)
    before = None  # the list published last
    if args.previous and (args.previous / "revoked.json").is_file():
        before = read_revocations(args.previous / "revoked.json", {}, problems)
    if args.previous and revoked is not None:
        unrevoked(args.previous, before, config, revoked, publishers, problems)
    packages, gone = {}, set()
    for path in sorted((root / "packages").glob("*/*.json")):
        # A withdrawn release whose archive was taken down too: devices still report it installed, by the
        # list, and there is nothing to list. Withdrawn first while the archive is there, so that
        # removed.txt names its blobs; when it never was, they are deleted by hand.
        if revoked is not None and withdrawn(path, revoked, publishers) and fetch(load(path, Problems()) or {}, path, args.cache, Problems()) is None:
            print(f"note: {path.relative_to(root)}: withdrawn, and its archive is gone; left out of the index", file=sys.stderr)
            if not (before and withdrawn(path, before, publishers)):
                print(f"warning: {path.relative_to(root)}: its archive went before it was withdrawn, so its blobs are not known here; delete them from the releases by hand", file=sys.stderr)
            gone.add((path.parent.name, path.stem))
            continue
        got = read_release(path, root, publishers, args.oscairn_sign, args.cache, problems)
        if got:
            packages.setdefault(got[0]["id"], []).append(got)
    # A package keeps its publisher: a second publisher owning the prefix could otherwise publish
    # a newest release and take the package over on devices that trust by publisher key.
    for pid, releases in sorted(packages.items()):
        owners = {r["publisher"] for r, _ in releases}
        if len(owners) > 1:
            problems.add(f"packages/{pid}", f"a package keeps its publisher; these releases name {sorted(owners)}")

    def excused(r, where, what):  # a takedown must not stop publishing over a release that needed it
        ok = bool(gone) and args.previous is not None and (args.previous / "packages" / r["id"] / f"{r['release']}.json").is_file()
        if ok:
            print(f"warning: {where}: {what}; allowed, since releases were taken down", file=sys.stderr)
        return ok

    check4(packages, problems, excused)
    typed4(packages, args.cache, problems)
    # Dependencies: every package a release needs is here, at the version it needs or later.
    for pid, releases in sorted(packages.items()):
        for r, _ in releases:
            for need in r["_needs_packages"]:
                have = [x for x, _ in packages.get(need.get("id"), []) if x.get("yanked") is None]
                where, what = f"packages/{pid}/{r['release']}.json", f"needs the package {need.get('id')} {need.get('version')} or later, which this repository does not have"
                if not any(version_key(x["release"]) >= version_key(need.get("version", "")) for x in have) and not excused(r, where, what):
                    problems.add(where, what)

    if revoked is not None:
        releases = [r for rs in packages.values() for r, _ in rs]
        # A revoked publisher key: devices list every version it signed as withdrawn (by the
        # index's publisher key ID) and never install one, and report installed copies. So its
        # published releases stay listed, which is how devices say why; a release not yet
        # published (not in --previous; every release without it) is refused.
        revoked_keys = {e["key"]: n for n, e in enumerate(revoked["keys"])}
        for pid, publisher in sorted(publishers.items()):
            n = revoked_keys.get(publisher["key"])
            if n is None:
                continue
            for r in releases:
                if r["publisher"] == pid and not (args.previous and (args.previous / "packages" / r["id"] / f"{r['release']}.json").is_file()):
                    problems.add(f"packages/{r['id']}/{r['release']}.json", f"its publisher's key is revoked (revoked.json: keys[{n}]); no new release signed by it is accepted")
            print(f"note: publishers/{pid}.json: its key is revoked (revoked.json: keys[{n}]); its published releases stay listed, and devices show them withdrawn and never install them", file=sys.stderr)
        published = {(r["id"], r["release"]) for r in releases} | gone
        for n, e in enumerate(revoked["versions"]):
            if (e["id"], e["version"]) not in published:
                print(f"warning: revoked.json: versions[{n}]: {e['id']} {e['version']} is not a release in this repository", file=sys.stderr)

    if problems:
        print("\n".join(problems), file=sys.stderr)
        return 1

    out = args.out
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as temporary:
        exports_dir = args.exports or Path(temporary)
        exports_dir.mkdir(parents=True, exist_ok=True)
        index_packages, blobs, removed, exported = publish(packages, publishers, revoked, export_download, args, exports_dir, problems)
    if problems:
        print("\n".join(problems), file=sys.stderr)
        return 1
    index = {"format": "oscairn.repository-index", "version": 2, "repository": config["repository"], "serial": args.serial, "packages": index_packages}
    # Each ready-made archive's stable address, a page that sends the browser on to the file
    # (GitHub Pages sends no redirects of its own): exports/<package ID>/<version>/<file name>/.
    for pid, version, name in exported:
        page = out / "exports" / pid / version / name / "index.html"
        page.parent.mkdir(parents=True, exist_ok=True)
        target = html.escape(f"{export_download}{pid}/{name}", quote=True)
        page.write_text(f'<!doctype html>\n<html lang="en"><meta charset="utf-8"><meta name="robots" content="noindex">\n'
                        f'<meta http-equiv="refresh" content="0; url={target}">\n<title>{html.escape(name)}</title>\n'
                        f'<p>Downloading <a href="{target}">{html.escape(name)}</a>, a ready-made Oscairn archive. If nothing happens, follow the link.</p>\n')
    if export_download:
        (out / "exports.txt").write_text("".join(f"{pid} {name}\n" for pid, _, name in exported))
    root_file = {
        "format": "oscairn.repository",
        "version": 1,
        "repository": config["repository"],
        "name": config.get("name", config["repository"]),
        "serial": args.serial,
        "rootKey": config.get("rootKey", ""),
        "indexKey": config.get("indexKey", {}),
        "index": write_named(out, "index", gzip.compress(dumps(index), mtime=0), ".json.gz"),
        "revocations": write_named(out, "revocations", dumps(revoked), ".json"),
        "deltas": delta(args.previous_site, index, config, args.oscairn_sign, out),
        "blobBase": blob_base,
        "mirrors": mirrors,
    }
    (out / "repository.json").write_bytes(dumps(root_file) + b"\n")
    (out / "blobs.txt").write_text("".join(b + "\n" for b in sorted(blobs)))
    (out / "removed.txt").write_text("".join(b + "\n" for b in sorted(removed)))
    print(f"serial {args.serial}: {len(index_packages)} packages, {sum(len(p['versions']) for p in index_packages)} versions, {len(blobs)} blobs, {len(exported)} ready-made archives")
    return 0


def publish(packages, publishers, revoked, export_download, args, exports_dir, problems):
    """Each release's blobs, and its ready-made archives assembled from them into exports_dir, each
    checked with `oscairn-sign verify` (RFC 0031). Returns the index's packages, every blob, those
    only something withdrawn has (not among them) and the archives made."""
    revoked_builds = {e["sha256"] for e in revoked["builds"]}
    withdrawn = {(e["id"], e["version"]) for e in revoked["versions"]}
    revoked_keys = {e["key"] for e in revoked["keys"]}
    index_packages, blobs, removed, exported = [], set(), set(), []
    for pid in sorted(packages):
        releases = sorted(packages[pid], key=lambda g: version_key(g[0]["release"]))
        for r, v in releases:
            publish4(pid, r, v, publishers[r["publisher"]]["key"] in revoked_keys or (pid, r["release"]) in withdrawn, revoked_builds, export_download, args, exports_dir, problems, blobs, removed, exported)
        newest = releases[-1][0]
        publisher = publishers[newest["publisher"]]
        index_packages.append({
            "id": pid,
            "name": newest["name"],
            "summary": newest["summary"],
            "publisher": {"id": publisher["id"], "name": publisher["name"], "key": key_id(publisher["key"])},
            "license": newest["license"],
            "tags": newest.get("tags", []),
            "versions": [v for _, v in releases],
        })
    return index_packages, blobs, removed - blobs, exported


def code_digests(p):
    """The digests a revocation list's `builds` may name in a part: each build's, and an app part's own."""
    return {b["sha256"] for b in p.get("builds", [])} | ({p["sha256"]} if p.get("kind") == "app" and p.get("sha256") else set())


def publish4(pid, r, v, withdrawn, revoked_builds, export_download, args, exports_dir, problems, blobs, removed, exported):
    """A version 4 release's blobs (stored when it was read) and its ready-made archives, one per
    platform with builds or one for a package with none, each checked with `oscairn-sign verify`."""
    # What nothing may install is not served: all of a withdrawn release, and a revoked build's part.
    kept = set() if withdrawn else {sha256(r["_manifest_bytes"]), sha256(r["_signature_bytes"])}.union(
        *(named for p, named, _ in r["_parts"] if not code_digests(p) & revoked_builds))
    blobs.update(kept)
    removed.update(set(r["_blobs"]) - kept)
    targets = sorted(v["platforms"]) or [None]
    shared = sum(size["size"] for p, _, size in r["_parts"] if p["kind"] != "build")
    if not export_download or withdrawn or any(shared + (v["platforms"][t]["size"] if t else 0) > MAX_ARCHIVE for t in targets):
        v["noExport"] = True
        return
    digests = {}
    any_revoked = False
    for p, _, _ in r["_parts"]:
        if p.get("platform"):
            digests.setdefault(p["platform"], set()).update(code_digests(p))
        if code_digests(p) & revoked_builds:
            any_revoked = True
    if targets == [None] and any_revoked:
        v["noExport"] = True
        return
    missing = [t for t in targets if t and digests.get(t, set()) & revoked_builds]  # a revoked build's platform alone (decided 2026-11-12)
    for t in targets:
        if t in missing:
            continue
        name = f"{pid}-{r['release']}-{t}.olib" if t else f"{pid}-{r['release']}.olib"
        assemble4(exports_dir / name, r, t, args.cache, revoked_builds)
        where = f"packages/{pid}/{r['release']}.json: its ready-made archive {name}"
        report = verify(args.oscairn_sign, exports_dir / name, where, problems, t)
        have = sum(len(p["builds"]) for p, _, _ in r["_parts"] if p["kind"] == "build" and p["platform"] == t)
        if report and (report["archive"] != (pid, r["_signer"]) or any(b[3] != t for b in report["builds"]) or len(report["builds"]) != have
                       or any(a[0] not in ("build", "app") for a in report["absent-parts"])):
            problems.add(where, "is not the release's archive for that platform: " + json.dumps(report))
        exported.append((pid, r["release"], name))
    if missing:
        v["noExport"] = missing


if __name__ == "__main__":
    sys.exit(main())

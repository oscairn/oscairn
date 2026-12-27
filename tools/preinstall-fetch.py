# SPDX-License-Identifier: AGPL-3.0-or-later
"""Fetches the packages a release ships (RFC 0031, "Preinstalled packages") and lays them out as
a repository snapshot: the official repository's signed root, index key and index exactly as
published, and as blobs only what --platform needs of the listed packages (RFC 0050): each one's
manifest and signature, and the listings and blobs of every part but other platforms' builds. It
needs oscairn-sign (core/package/rust, built as package-cargo/release/oscairn-sign). The engine
installs from it on first run through the normal installer, which checks every signature and hash
again.

usage: python3 -I tools/preinstall-fetch.py --oscairn-sign PATH --out DIR --platform macos-arm64
           [--list tools/preinstalled.txt] [--licenses DIR] [--repository URL --root-key HEX]

Everything is checked here first, and any failure stops it with a nonzero exit: the root is the
official root key's (the index key it signed, and the index key signed the root, both checked with
`oscairn-sign verify-file`); the index is the one the root names by hash; each listed version is in
the index, stable and not yanked, with a build for --platform when it brings code; each blob
is the size and SHA-256 the index's chain gives, the manifest the one the index names, and
`oscairn-sign verify --platform` passes on the package the blobs make for that platform, with
the archive and every build signed by the publisher key the index gives; each asset library a
listed package needs is listed at the version a device would pick. --licenses writes each package's
license texts, license and source there, one folder per package. --repository and --root-key read
another repository (a file:// address for a folder), for testing.
"""
import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
import urllib.request
import zipfile
import zlib
from pathlib import Path, PurePosixPath

OFFICIAL = 'https://packages.oscairn.org'
OFFICIAL_KEY = '6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841'  # official in core/package/rust/src/signing.rs
REPOSITORY, ROOT_KEY = OFFICIAL, OFFICIAL_KEY
MAX_INDEX = 256 << 20  # a device's bound on an index, unpacked (core/control/rust/src/files/repository.rs)
NAMED = re.compile(r'(index|revocations)/[0-9a-f]{64}(\.json|\.json\.gz|\.delta\.gz)')  # what a root may name
HEX64 = re.compile(r'[0-9a-f]{64}')
ID = re.compile(r'[A-Za-z0-9_-]+(\.[A-Za-z0-9_-]+)+')  # a package ID, reverse-DNS


def fail(why):
    sys.exit('preinstall-fetch: ' + why)


def fetch(url, limit):
    request = urllib.request.Request(url, headers={'User-Agent': 'oscairn-preinstall-fetch'})
    with urllib.request.urlopen(request, timeout=120) as response:
        data = response.read(limit + 1)
    if len(data) > limit:
        fail(f'{url} is larger than {limit} bytes')
    return data


def gunzip(data, limit=MAX_INDEX):
    """A gzip file's content, refused past `limit` bytes as it is unpacked, never all at once."""
    out = zlib.decompressobj(16 + zlib.MAX_WBITS)
    try:
        data = out.decompress(data, limit + 1)
    except zlib.error as e:
        fail(f'a gzip file is damaged: {e}')
    if len(data) > limit or out.unconsumed_tail or not out.eof:
        fail(f'a gzip file is cut short or unpacks to more than {limit} bytes')
    return data


def read_capped(z, name, limit):
    """A zip entry's bytes, read to at most `limit` whatever its header says."""
    with z.open(name) as source:
        data = source.read(limit + 1)
    if len(data) > limit:
        fail(f'{name} is larger than {limit} bytes')
    return data


def sign(tool, *args):
    out = subprocess.run([str(tool), *map(str, args)], capture_output=True, text=True, timeout=600)
    if out.returncode:
        fail(f'oscairn-sign {args[0]} {args[-1]}: {out.stderr.strip()}')
    return out.stdout


def older(a, b):
    """Dotted versions compared part by part, numbers as numbers, as the device does."""
    def parts(v):
        return [(0, int(p), '') if p.isdigit() else (1, 0, p) for p in v.split('.')]
    return parts(a) < parts(b)


def checked_root(tool, repository, root_key):
    """The root and its signatures as published, and the root read: signed by the index key, which the root key signed."""
    root_bytes, signature_bytes = fetch(repository + '/repository.json', 1 << 20), fetch(repository + '/repository.sig', 64 << 10)
    root = json.loads(root_bytes)
    if root.get('format') != 'oscairn.repository' or root.get('version') != 1:
        fail('repository.json is not format oscairn.repository, version 1')
    if root['rootKey'] != root_key:
        fail(f'the root names root key {root["rootKey"]}, not {root_key}')
    index_key = root['indexKey']['key']
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        (work / 'repository.json').write_bytes(root_bytes)
        (work / 'repository.sig').write_bytes(signature_bytes)
        (work / 'index-key').write_bytes((index_key + '\n').encode())
        (work / 'index-key.sig').write_text(json.dumps([{'key': root_key, 'signature': root['indexKey']['signature']}]))
        if sign(tool, 'verify-file', work / 'index-key', work / 'index-key.sig').split()[2:] != [root_key]:
            fail('the index key is not signed by the root key')
        if index_key not in [line.split()[2] for line in sign(tool, 'verify-file', work / 'repository.json', work / 'repository.sig').splitlines()]:
            fail('the root is not signed by its index key')
    return root_bytes, signature_bytes, root


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--oscairn-sign', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--list', type=Path, default=Path(__file__).resolve().parent / 'preinstalled.txt')
    parser.add_argument('--platform', required=True)
    parser.add_argument('--licenses', type=Path)
    parser.add_argument('--repository', default=OFFICIAL)
    parser.add_argument('--root-key', default=OFFICIAL_KEY)
    a = parser.parse_args()
    global REPOSITORY, ROOT_KEY
    REPOSITORY, ROOT_KEY = a.repository.rstrip('/'), a.root_key
    if a.out.exists():
        fail(f'{a.out} exists; give a folder that does not')
    wanted = []
    for line in a.list.read_text().splitlines():
        line = line.split('#')[0].split()
        if line:
            if len(line) != 2:
                fail(f'{a.list}: each line is a package ID and a version')
            wanted.append(tuple(line))
    a.out.mkdir(parents=True)

    def keep(path, data):
        file = a.out / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(data)
        return file

    root_bytes, signature_bytes, root = checked_root(a.oscairn_sign, REPOSITORY, ROOT_KEY)
    keep('repository.json', root_bytes)
    keep('repository.sig', signature_bytes)

    # Every file the root names, by its hash and size: the index, revocations and deltas.
    def named(entry):
        if not isinstance(entry.get('path'), str) or not NAMED.fullmatch(entry['path']):
            fail(f'the root names an unexpected path: {entry.get("path")!r}')
        data = fetch(REPOSITORY + '/' + entry['path'], entry['size'])
        if len(data) != entry['size'] or hashlib.sha256(data).hexdigest() != entry['sha256']:
            fail(f'{entry["path"]} is not the one the root names')
        keep(entry['path'], data)
        return data
    index = json.loads(gunzip(named(root['index'])))
    for entry in [root[k] for k in ('revocations',) if root.get(k)] + root.get('deltas', []):
        named(entry)
    if index.get('repository') != root['repository'] or index.get('serial') != root['serial']:
        fail('the index is not the root\'s')
    packages = {p['id']: p for p in index['packages']}
    listed = dict(wanted)

    def newest(package, least):
        best = None
        for v in package['versions']:
            if not v.get('yanked') and v.get('channel', 'stable') in ('', 'stable') and not older(v['version'], least) and (not best or older(best['version'], v['version'])):
                best = v
        return best

    for package_id, version in wanted:
        package = packages.get(package_id)
        if not package:
            fail(f'no package {package_id} in the repository')
        if not ID.fullmatch(package_id):
            fail(f'{package_id!r} is not a package ID')
        release = next((v for v in package['versions'] if v['version'] == version), None)
        if not release:
            fail(f'no version {version} of {package_id} in the repository')
        what = f'{package_id} {version}'
        if release.get('yanked') or release.get('channel', 'stable') not in ('', 'stable'):
            fail(f'{what} is yanked or not stable')
        code = any(release.get('types', {}).get(t) for t in ('clap', 'lv2'))
        if code and a.platform not in release.get('platforms', {}):
            fail(f'{what} has no build for {a.platform}')
        for need in release.get('requires', {}).get('packages', []):
            pick = newest(packages.get(need['id'], {'versions': []}), need['version'])
            if not pick or listed.get(need['id']) != pick['version']:
                fail(f'{what} needs {need["id"]} {need["version"]} or later; list it at {pick["version"] if pick else "(none in the repository)"}')

        # Its blobs, each from the blob base, else the repository's own blobs/, by the size and SHA-256 named.
        def blob(sha, size):
            if not isinstance(sha, str) or not HEX64.fullmatch(sha):
                fail(f'a blob of {what} is named {sha!r}, not by a SHA-256')
            path = f'blobs/{sha[:2]}/{sha}'
            data = None
            for url in ([root['blobBase'] + f'{sha[:2]}/{sha}'] if root.get('blobBase') else []) + [REPOSITORY + '/' + path]:
                try:
                    data = fetch(url, size)
                    break
                except OSError as e:
                    print(f'preinstall-fetch: {url}: {e}; trying the next place', file=sys.stderr)
            if data is None or len(data) != size or hashlib.sha256(data).hexdigest() != sha:
                fail(f'a blob of {what} is missing or not the one the index names: {path}')
            return keep(path, data)
        fetch4(a, root, package, release, what, blob, keep)
    print(f'{len(wanted)} packages from {root["name"]} serial {root["serial"]} in {a.out}')


def fetch4(a, root, package, release, what, blob, keep):
    """A package with parts (RFC 0050): its manifest and signature, the listings of the parts a device
    of --platform installs (every part but other platforms' builds: optional parts are on for a first
    install), then every pack, file blob and chunk they name, each by its size and SHA-256; then
    oscairn-sign verifies the package those blobs make for the platform, and its licenses part
    gives the license texts (a license text over 16 MiB, chunked, is not read here)."""
    manifest_bytes = blob(release['manifest']['sha256'], release['manifest']['size']).read_bytes()
    blob(release['signature']['sha256'], release['signature']['size'])
    manifest = json.loads(manifest_bytes)
    size = 0
    for part in manifest['parts']:
        if part['kind'] == 'build' and part['platform'] != a.platform:
            continue
        listing = json.loads(blob(part['listing']['sha256'], part['listing']['size']).read_bytes())
        for pack in listing.get('packs', []):
            size += blob(pack['sha256'], pack['size']).stat().st_size
        for f in listing['files']:
            if 'pack' in f:
                continue
            if 'chunks' not in f:
                size += blob(f['sha256'], f['size']).stat().st_size
                continue
            left = f['size']
            for chunk in f['chunks']:
                size += blob(chunk, min(left, 16 << 20)).stat().st_size
                left -= min(left, 16 << 20)
    publisher = package['publisher']['key']
    with tempfile.TemporaryDirectory() as work:
        # The package as a folder of the snapshot's blobs, verified for the platform as a device reads it.
        folder = Path(work) / 'package'
        folder.mkdir()
        (folder / 'library.json').write_bytes(manifest_bytes)
        sig = release['signature']['sha256']
        (folder / 'library.sig').write_bytes((a.out / 'blobs' / sig[:2] / sig).read_bytes())
        (folder / 'blobs').symlink_to((a.out / 'blobs').resolve(), target_is_directory=True)
        lines = [l.split() for l in sign(a.oscairn_sign, 'verify', '--platform', a.platform, folder).splitlines()]
        signed = [l for l in lines if l[0] == 'archive']
        builds = [l for l in lines if l[0] == 'build' and l[4] == a.platform]
        if signed != [['archive', package['id'], publisher]] or any(l[-1] != publisher for l in builds):
            fail(f'{what} is not signed throughout by its publisher\'s key {publisher}: ' + '; '.join(' '.join(l) for l in signed + builds))
        print(f'{what}: {size} bytes in parts for {a.platform}, signed by {publisher}')
        if a.licenses:
            out = a.licenses / package['id']
            out.mkdir(parents=True)
            for part in manifest['parts']:
                if part['kind'] != 'licenses':
                    continue
                # Its texts from the blobs verify checked: a packed file from its pack, another from its own blob.
                sha = part['listing']['sha256']
                listing = json.loads((a.out / 'blobs' / sha[:2] / sha).read_bytes())
                for f in listing['files']:
                    name = PurePosixPath(f['path']).name
                    if name in ('', '.', '..') or '\\' in name or ':' in name:
                        fail(f'{what} has a license file named {f["path"]!r}')
                    if 'pack' in f:
                        pack = listing['packs'][f['pack']]['sha256']
                        with zipfile.ZipFile(a.out / 'blobs' / pack[:2] / pack) as z:
                            data = read_capped(z, f['path'], f['size'])
                    else:
                        data = (a.out / 'blobs' / f['sha256'][:2] / f['sha256']).read_bytes()
                    (out / name).write_bytes(data)
            source = manifest.get('source') or {}
            (out / 'PACKAGE.txt').write_text(
                f'{package["name"]} ({package["id"]}) {release["version"]}, published by {package["publisher"]["name"]} at {REPOSITORY}\n'
                f'License: {manifest.get("license") or package.get("license", "")}\n'
                + (f'Source: {source["url"]} at {source["revision"]}\n' if source.get('url') else 'Source: not named in the package\n'))


if __name__ == '__main__':
    main()

#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Copies a package repository whole, to serve as one of its mirrors (RFC 0031, "Mirrors").

usage: python3 -I tools/package-repository/mirror.py --oscairn-sign PATH --out DIR
           [--repository URL --root-key HEX]

DIR becomes the repository's static tree: repository.json and repository.sig, index/,
revocations/ and blobs/<ab>/<sha256>, for any static host to serve at the address the repository's
configuration names in `mirrors`. Run it again, on a schedule or after each publish, to bring DIR up
to date: a blob there already is checked and kept, only what is new is fetched.

The root is checked first (its index key signed by the root key, itself by the index key; both
with `oscairn-sign verify-file`) and every file by the size and SHA-256 the chain from it gives.
Whatever fails stops it with a nonzero exit before the root is replaced, so DIR stays the whole
repository it was; a root older than the one in DIR is refused. The root is written last, and then
what it no longer names is deleted. What the revocation list withdraws (a version, a revoked key's
packages, a revoked build) is not copied, and is deleted from DIR: a mirror follows a takedown by
running this. The pages under exports/ are not copied; those links stay on the repository's address.
"""
import argparse
import hashlib
import importlib.util
import json
import re
import sys
from pathlib import Path

spec = importlib.util.spec_from_file_location('preinstall_fetch', Path(__file__).resolve().parents[1] / 'preinstall-fetch.py')
base = importlib.util.module_from_spec(spec)
spec.loader.exec_module(base)
CHUNK = 16 << 20  # RFC 0050


def fail(why):
    sys.exit('mirror: ' + why)


def write(file, data):
    file.parent.mkdir(parents=True, exist_ok=True)
    partial = file.with_name(file.name + '.partial')
    partial.write_bytes(data)
    partial.replace(file)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--oscairn-sign', required=True, type=Path)
    parser.add_argument('--out', required=True, type=Path)
    parser.add_argument('--repository', default=base.OFFICIAL)
    parser.add_argument('--root-key', default=base.OFFICIAL_KEY)
    a = parser.parse_args()
    repository = a.repository.rstrip('/')
    root_bytes, signature_bytes, root = base.checked_root(a.oscairn_sign, repository, a.root_key)
    here = a.out / 'repository.json'
    if here.is_file() and json.loads(here.read_bytes())['serial'] > root['serial']:
        fail(f'{repository} is at serial {root["serial"]}, older than the copy in {a.out}')
    wanted, fetched = set(), 0

    def have(path, sha, size, places):
        """The file at `path` in DIR, fetched from the first of `places` that has the one named."""
        nonlocal fetched
        file = a.out / path
        wanted.add(file)
        if file.is_file() and file.stat().st_size == size:
            data = file.read_bytes()
            if hashlib.sha256(data).hexdigest() == sha:
                return data
        for url in places:
            try:
                data = base.fetch(url, size)
            except OSError as e:
                print(f'mirror: {url}: {e}', file=sys.stderr)
                continue
            if len(data) == size and hashlib.sha256(data).hexdigest() == sha:
                write(file, data)
                fetched += 1
                return data
            print(f'mirror: {url}: not the file its listing names', file=sys.stderr)
        fail(f'no place has {path}; {a.out} is left as it was')

    def named(entry):
        if not re.fullmatch(r'(index|revocations)/[0-9a-f]{64}(\.json|\.json\.gz|\.delta\.gz)', entry['path']):
            fail(f'the root names an unexpected path: {entry["path"]!r}')
        return have(entry['path'], entry['sha256'], entry['size'], [f'{repository}/{entry["path"]}'])

    def blob(sha, size):
        if not re.fullmatch(r'[0-9a-f]{64}', sha):
            fail(f'a blob is named {sha!r}, not by a SHA-256')
        path = f'{sha[:2]}/{sha}'
        return have(f'blobs/{path}', sha, size, ([root['blobBase'] + path] if root.get('blobBase') else []) + [f'{repository}/blobs/{path}'])

    index, revoked = json.loads(base.gunzip(named(root['index']))), json.loads(named(root['revocations']))
    if index.get('repository') != root['repository'] or index.get('serial') != root['serial']:
        fail("the index is not the root's")
    for entry in root.get('deltas', []):
        named(entry)
    versions = {(e['id'], e['version']) for e in revoked['versions']}
    keys = {hashlib.sha256(bytes.fromhex(e['key'])).hexdigest()[:16] for e in revoked['keys']}
    builds = {e['sha256'] for e in revoked['builds']}
    for package in index['packages']:
        for v in package['versions']:
            if (package['id'], v['version']) in versions or package['publisher']['key'] in keys:
                continue
            manifest = json.loads(blob(v['manifest']['sha256'], v['manifest']['size']))
            blob(v['signature']['sha256'], v['signature']['size'])
            for part in manifest['parts']:
                if any(b['sha256'] in builds for b in part.get('builds', [])) or part.get('sha256') in builds:
                    continue
                listing = json.loads(blob(part['listing']['sha256'], part['listing']['size']))
                for pack in listing.get('packs', []):
                    blob(pack['sha256'], pack['size'])
                for f in listing['files']:
                    if 'chunks' in f:
                        for n, chunk in enumerate(f['chunks']):
                            blob(chunk, min(CHUNK, f['size'] - n * CHUNK))
                    elif 'pack' not in f:
                        blob(f['sha256'], f['size'])

    write(a.out / 'repository.sig', signature_bytes)
    write(here, root_bytes)
    gone = [f for folder in ('index', 'revocations', 'blobs') for f in (a.out / folder).rglob('*') if f.is_file() and f not in wanted]
    for f in gone:
        f.unlink()
    print(f'{root["name"]} serial {root["serial"]} in {a.out}: {len(wanted)} files, {fetched} fetched, {len(gone)} deleted')


if __name__ == '__main__':
    main()

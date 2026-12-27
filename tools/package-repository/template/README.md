# Oscairn packages

Submissions to Oscairn's official package repository
([RFC 0031](https://github.com/oscairn/oscairn/blob/main/docs/rfcs/0031-package-repository-and-distribution.md)).
A pull request is a submission. GitHub Actions checks it, and on merge builds and signs the index,
puts package files in this repository's releases and the signed index on GitHub Pages. There is
no server.

## Downloading a package by hand

Each version of each package has a ready-made archive per platform, to download in a browser and
install from Oscairn's Library (Install..., File), or to carry to a device with no network:

```
https://packages.oscairn.org/exports/<package ID>/<version>/<package ID>-<version>-<platform>.olib
```

such as `https://packages.oscairn.org/exports/com.example.organ/2.1.0/com.example.organ-2.1.0-macos-arm64.olib`,
the platform one of `linux-arm64`, `linux-x86_64`, `macos-arm64`, `macos-x86_64` and
`windows-x86_64`. A package with no plugin builds (a library of Sounds, an asset library) has one,
`<package ID>-<version>.olib`. That address is a page that sends the browser on to the file, a
release asset of this repository (`exports-<package ID>`); link to the address, not to the asset,
so the link survives a move of the hosting. It holds the release's own manifest and signature,
what every platform shares and that platform's builds, and installs with every check an archive
gets. There is none for a version over 1,900 MiB, a withdrawn one, or a platform whose build was
revoked; the Catalog offers only those that exist. Devices never need them: they fetch each
release's blobs by hash.

## Submitting a package

You need `oscairn-sign`, built with Oscairn (`cmake --build build --target oscairn_package_sign`,
which makes `build/package-cargo/release/oscairn-sign`).

1. **Make a key**, once, and keep it safe. It never leaves your machine:

   ```sh
   oscairn-sign key ~/oscairn/publisher.key
   ```

   It prints your key's ID (its fingerprint) and public key.

2. **Sign each plugin build**, then the whole archive. A repository requires both:

   ```sh
   oscairn-sign build ~/oscairn/publisher.key clap com.example.organ 2.1.0 linux-arm64 Organ.clap
   # a plugin alone: pack the signed builds into a plugin package, signed whole
   oscairn-sign plugin-package --key ~/oscairn/publisher.key --license GPL-3.0-or-later --license-file COPYING \
       --source https://github.com/example/organ v2.1.0 \
       com.example.organ-2.1.0.olib clap com.example.organ 2.1.0 "Example Organ" linux-arm64=Organ.clap
   # or export the library archive (it carries Organ.clap.sig), then:
   oscairn-sign archive ~/oscairn/publisher.key com.example.organ-2.1.0.olib
   oscairn-sign verify com.example.organ-2.1.0.olib
   ```

   `plugin-package` refuses a build that loads libraries from outside the system and its own
   bundle, such as Homebrew's in `/opt/homebrew`: a device does not have them, and the checks
   refuse such a build too. Bundle them or link them statically.

   A plugin package names its license (`--license`, an SPDX expression) and carries its license
   texts and notices (`--license-file`, each into `Licenses/`). Under the GPL, LGPL or AGPL it
   must also name its source, the exact commit or tag (`--source <url> <revision>`), or it is
   refused: that is the license's "directions next to the object code".

   An asset library (samples, patches, wavetables a plugin reads) is its own package, packed
   from a folder; a plugin package that needs it names it with `--asset-dependency`:

   ```sh
   oscairn-sign asset-package --key ~/oscairn/publisher.key --license GPL-3.0-or-later --license-file NOTICE \
       com.example.factory-1.0.olib com.example.factory 1.0 "Example factory content" factory/
   ```

   A bundle holding several plugins is signed for each of them at once and packed once, each
   plugin named with `--plugin` (a preset-discovery provider in it is not listed or signed):

   ```sh
   oscairn-sign build ~/oscairn/publisher.key clap com.example.organ,com.example.leslie 2.1.0 linux-arm64 Organ.clap
   oscairn-sign plugin-package --key ~/oscairn/publisher.key --license GPL-3.0-or-later --license-file COPYING \
       --source https://github.com/example/organ v2.1.0 --plugin com.example.organ "Example Organ" \
       --plugin com.example.leslie "Example Leslie" com.example.organ-2.1.0.olib clap com.example.organ 2.1.0 "Example Organ" linux-arm64=Organ.clap
   ```

3. **Open a pull request** adding:

   - on your first submission, `publishers/<your publisher ID>.json` ([below](#publishers)), and
     `https://<your domain>/.well-known/oscairn-publisher.json` naming your public key;
   - `packages/<package ID>/<version>.json` ([below](#packages)), with a link to the archive
     (your own release page, for example), or the archive itself beside it as
     `packages/<package ID>/<version>.olib` if it is under 100 MiB, which is the largest file
     GitHub accepts in a repository.

   The archive is the whole release, signed once: every platform's builds in one archive. On
   merge, publishing stores its blobs by their hash ([below](#package-format-4)), so a device
   downloads what all platforms share and its own platform's builds only, and assembles from the
   blobs the
   [ready-made archives](#downloading-a-package-by-hand). Nothing is signed again: an archive
   made for one device carries your manifest and signature unchanged. Such an archive (one that
   leaves out builds its manifest lists, which this repository does not hold) is not a submission.

The checks report on the pull request. A maintainer reviews a publisher's first submission and
any package that newly brings plugin or app code; other submissions are merged once the checks
pass.

**A version never changes once merged.** Publish a fix as a new version. To withdraw one, set its
`yanked` to a reason: it is no longer offered, but Performances that use it still get it.

## The layout

### Publishers

`publishers/com.example.json`, one per publisher, named by its ID:

```json
{
  "format": "oscairn.repository-publisher",
  "version": 1,
  "id": "com.example",
  "name": "Example Audio",
  "key": "<your public key, 64 hex digits>",
  "verification": "https://example.com/.well-known/oscairn-publisher.json"
}
```

A publisher's key cannot be changed by a pull request yet.

### Packages

`packages/com.example.organ/2.1.0.json`, one per version. The package ID is under the
publisher's ID:

```json
{
  "format": "oscairn.repository-release",
  "version": 1,
  "id": "com.example.organ",
  "release": "2.1.0",
  "publisher": "com.example",
  "summary": "A tonewheel organ and rotary speaker",
  "license": "GPL-3.0-or-later",
  "tags": ["organ", "keys"],
  "channel": "stable",
  "platforms": ["linux-arm64", "macos-arm64"],
  "requires": { "oscairn": "1.4" },
  "source": { "url": "https://github.com/example/organ", "revision": "v2.1.0" },
  "archive": { "url": "https://example.com/releases/organ-2.1.0.olib", "sha256": "<64 hex digits>", "size": 21534720 },
  "yanked": null
}
```

- `source`: the archive's own `source`, exactly (`url` and the commit or tag as `revision`);
  leave it out, or `null`, only when the archive names none. A GPL, LGPL or AGPL plugin
  package always names one.
- `dependencies`: `{"assets": [{"id", "version"}]}`, the asset libraries the archive needs
  (`oscairn-sign plugin-package --asset-dependency <id> <least version>`), exactly as the
  archive names them; leave it out when it needs none. Each must be an asset package in this
  repository, or in the same pull request, at that version or later.
- `archive`: an `https://` `url`, or a `path` naming the archive beside this file; its SHA-256
  and size in bytes. Under 1,900 MiB, since release assets must be under 2 GiB.
- `platforms`: each platform the package has plugin builds for; every plugin must have a build
  for each. Leave it out for a package with no plugins.
- `channel`: `stable` (the default) or `beta`.
- `license`: an SPDX expression; the archive's own when it names one (above).

### Revocations

`revoked.json` lists revoked publisher keys, plugin build digests and withdrawn package versions,
each with a `reason` and a `date`. Maintainers change it, following the takedown policy (below).
The format, as devices read it ([RFC 0031](../../../docs/rfcs/0031-package-repository-and-distribution.md#the-revocation-list)):

```json
{
  "format": "oscairn.repository-revocations",
  "version": 1,
  "keys": [{"key": "<64 hex digits>", "reason": "Its private key was published", "date": "2026-11-11"}],
  "versions": [{"id": "com.example.organ", "version": "2.1.0", "reason": "Its build deletes user files", "date": "2026-11-11"}],
  "builds": [{"sha256": "<64 hex digits>", "reason": "Malware found by a scanner", "date": "2026-11-11"}]
}
```

- `keys`: publisher keys revoked, each a whole public key (not its 16-digit ID). Every package
  the key signed is withdrawn on devices: from this repository's listing, and from every
  repository's when this is the official one. An old index key goes here too when it is
  replaced, and stays: a device refuses a root whose own list revokes its root key or the index key
  that signed it, and an index key revoked by a list it has read, whatever a later root says. The
  checks refuse an index key replaced and not listed, and one taken off the list.
- `versions`: package versions withdrawn (`id` and `version`), in this repository only.
- `builds`: plugin builds revoked by their digest, as the archive's manifest lists it. Only its
  own platform is affected: a device on that platform never installs it (from any repository,
  when this is the official one), that platform's ready-made archive is no longer made, and the
  other platforms keep the version.
- Every entry has a non-empty `reason`, shown to users, and the `date` it was decided
  (`YYYY-MM-DD`). All three lists are present, empty when there is nothing in them.

**Withdrawn is not yanked.** A yanked version is the publisher's advice, set in its release
record: it is not offered, but a Performance whose lock names it still gets it. A withdrawn
version (by `versions`, a revoked key or a revoked build) is the maintainers' decision: it is
never offered or installed, even when named.

**What devices do.** A device reads the list with the signed root on every refresh. The Catalog
shows a withdrawn version as "withdrawn by <repository>: <reason>" and never offers it. A copy
already installed (its version withdrawn, signed by a revoked key, or holding a revoked build) is
reported to its user with the reason, with Update when a newer version exists and how to remove
it; it is never deleted or disabled, and nothing interrupts. An archive installed from a file
(a ready-made archive, say) is checked against the list each repository a device has on gave it
last, with no network. A revoked build is named by its digest: a plugin build's or an app part's.
A withdrawn version's files and ready-made archives, and a revoked build's
platform's, are removed from the releases at the next publish, but for files another version uses.

**Adding an entry.** Open a pull request that adds the entry to `revoked.json` with its reason
and today's date; `CODEOWNERS` requires a maintainer's review. The check runs
`scripts/build-index.py`, which refuses a list a device could not read, and more: a list
missing, an entry without its fields or with an unknown one, a key or digest not 64 lowercase
hex digits, a package ID or version not shaped as a release's, a date that is not a real
`YYYY-MM-DD` day, an empty reason, a repeated entry or member, text over 4096 bytes, an
entry revoking this repository's own root key or current index key, and an old index key missing. Each problem names the entry
(`revoked.json: keys[0]: ...`). A withdrawn version that names no release here is a warning, not
a refusal. When a key in `publishers/` is revoked, the releases it signed that are already
published stay listed, so devices can say why they are withdrawn, and a new release signed by it
is refused. On merge, publish puts the list in the signed root.

The index builder publishes the file as `revocations/<sha256>.json`, named in the signed root by
its path, SHA-256 and size, so the index key's signature over the root covers it and it comes
with the root's serial: no older list can be served without its older root, which devices
refuse. A root without one, or with one a device cannot read, makes that repository unusable on
devices until fixed.

**Takedown policy.** [POLICY.md](POLICY.md): when a package is taken down, who decides, how to report one, how
a publisher appeals, and the steps to carry one out.

## For maintainers

### What the checks do

`.github/workflows/check.yml` builds `oscairn-sign` at a pinned commit of Oscairn and runs
`scripts/build-index.py --check` from the base branch: every record's schema, each archive's
hash, archive safety and every signature through `oscairn-sign verify`, the archive and every
build and app part signed by the publisher's key, each claimed platform's build, that no build loads a
library from outside the system and its bundle (a Homebrew library, say), that each item type a
package declares is under its own ID, that the record's
`license`, `source` and `dependencies` are the archive's, that each asset library a release
needs is in its package or here at that version or later, that a package keeps the
publisher of its other releases and that publisher IDs do not nest, and no published version or
publisher key changed. It stores each release's blobs and assembles each ready-made archive
from them, checking each with `oscairn-sign verify --platform`, as publishing does; publish then
uploads new blobs to the `blobs-<ab>` releases and the archives to `exports-<package ID>`, and
removes archives no longer made. Each check RFC 0031 lists that is not built yet is its own step that says
so with a warning. Changes outside `publishers/`, `packages/` and `revoked.json` need a
maintainer's review: a pull request can change the workflows it runs under, so `CODEOWNERS`
requires a maintainer for `.github/`, `scripts/`, `revoked.json`, `repository-config.json` and
any `.gitattributes`, and publish re-checks that no published release or publisher key changed
since the commit tagged `published`, whatever the pull request's own check said. It reads that
commit's records as raw blobs, so no `.gitattributes` can hide or rewrite them, and fails when
the tag is missing once any release or publisher is recorded: if the tag is lost, put it back on
the last published commit. `CODEOWNERS` holds only while `main`'s branch protection requires
review from Code Owners.

### Package format 4

Version 4 packages ([RFC 0050](https://github.com/oscairn/oscairn/blob/main/docs/rfcs/0050-packages-with-multiple-part-types.md))
carry a release's plugin builds, asset libraries, init library, optional example libraries and
license texts as parts of one signed package. A repository holds these alone: a package of an
earlier format is refused. `plugin-package` and `asset-package` above write one part; `package`
writes several:

```sh
oscairn-sign package --key ~/oscairn/publisher.key --id com.example.organ --name "Example Organ" --release 2.1.1 \
    --license GPL-3.0-or-later --license-file COPYING --source https://github.com/example/organ v2.1.1 \
    --plugin com.example.organ@2.1.0 "Example Organ" \
    --build linux-arm64=linux/Organ.clap --build macos-arm64=macos/Organ.clap \
    --assets com.example.organ.voicings 1.0.1 "Organ voicings" voicings/ \
    --library com.example.organ.init 2.1.1 "Organ init" init/ \
    --library com.example.organ.examples 2.1.1 "Organ examples" examples/ --optional \
    com.example.organ-2.1.1.olib
```

`scripts/build-index.py` checks
each release with `oscairn-sign verify --blobs <cache>`: a submission may leave out the blobs the
repository already holds, such as unchanged builds. It also checks:

- each build and part has its line in the report;
- every part ID is under the publisher's ID;
- one asset or library ID and version has one listing in the whole repository, and a plugin
  version's builds never change;
- each asset library and plugin ID has one publisher;
- each asset library a plugin needs is carried by its package or by a package here;
- the record's `release` is the manifest's.

It stores each blob by its hash and writes the index as version 2: each version names its
`manifest`, `signature` and `parts`. It assembles each platform's ready-made archive from the
blobs.

### Keys

- **The root key** is made offline and stays offline with the maintainers. It signs only the
  index key.
- **The index key** is in the `OSCAIRN_INDEX_KEY` Actions secret. It signs the root
  (`repository.json`) on every publish.

[KEYS.md](KEYS.md) is how they are made (the root key ceremony), kept, replaced, and what to do when
one is lost or stolen. Replacing the index key also puts the old one in `revoked.json`'s `keys`.

### Mirrors

A mirror is the repository's static tree at another address, on another host, so that devices go on
when this one is down. Devices check everything they read, so a mirror needs no trust and no key.

1. **Make it**, on any machine with Python, an Oscairn checkout and `oscairn-sign`:

   ```sh
   python3 -I tools/package-repository/mirror.py --oscairn-sign <path> --out mirror/
   ```

   It reads the live repository, checks it, and writes `repository.json`, `repository.sig`, `index/`,
   `revocations/` and `blobs/<ab>/<sha256>` for every platform. Run again, it fetches only what is
   new, and deletes what was withdrawn or replaced. When anything fails, `mirror/` stays as it was.
2. **Serve it** from any static host over `https://`. Uploading to object storage, send `blobs/`,
   `index/` and `revocations/` first, then `repository.sig` and `repository.json`, then delete what is
   no longer there. Run both on a schedule.
3. **List it** here: add its address to `repository-config.json`'s `mirrors` (`https://` addresses, at most eight,
   in the order devices try them) and merge. Every device that then reads the repository remembers its mirrors.

What a device does with them: package files come from the mirrors in turn, then `blobBase`, then this
repository's address. The root and index come from this repository's address, and when that fails, from
each mirror in turn, held to the same root key and to a serial no lower than any the device has seen. A device that has
never read the repository knows no mirrors, unless its system image or app came with a snapshot of it.

What a mirror does not cover: the pages under `exports/` (downloads by hand), and publishing.

### Setting up

See RFC 0031, "Hosting and cost". Protect `main`: pull requests only, with review from Code
Owners required, the Check workflow required, and no force pushes.

In `repository-config.json`, `blobBase` is where the blobs are (`<blobBase><ab>/<sha256>`, the
`blobs-<ab>` releases) and `exportDownload` where the ready-made archives are
(`<exportDownload><package ID>/<file>`, the `exports-<package ID>` releases); without
`exportDownload` none is made, and each version says so (`noExport`).

# RFC 0050: Repository packages with multiple part types

Status: accepted by the owner on 2026-12-06, from the design he approved that day; built as RFC 0049's step 2. The owner answered its
questions and added part roles the same day ([decided](#decided-by-the-owner-2026-12-06)); being built ([progress](#progress)).
Tracker: #541.
Builds on the library archive ([format](../library-archive.md)), packages and signatures
([RFC 0006](0006-packages-and-portability.md)), sound assets
([RFC 0009](0009-sound-assets-and-dependencies.md)), item types
([RFC 0023](0023-item-types.md)), the package repository and its pieces
([RFC 0031](0031-package-repository-and-distribution.md)) and the publisher's claim
([RFC 0043](0043-moving-sounds-to-newer-plugin-versions.md)). It replaces RFC 0031's
[pieces](0031-package-repository-and-distribution.md#pieces-the-format) and the archive format's
version 3. RFC 0031 keeps the repository, the index chain, mirrors, revocation and the ready-made
archives, which this RFC changes only as said here.

## Progress

Checked when built and tested; the sections below say how.

- [ ] 1. The format: `docs/library-archive.md` rewritten as version 4 (manifest, part listings,
      packs, chunks, the container), and a shared corpus of test packages with expected verdicts (#541)
- [ ] 2. The host reader: `readPackage` reads version 4 from an archive, a folder or a repository;
      the version 3 reader removed (#541)
- [ ] 3. The host installer: each part kind installed by its own rule, required and optional parts,
      shared asset libraries and their holders, rollback across parts, `packages.json` version 2 and
      its migration (#541)
- [ ] 4. Downloads: parallel and resumable per blob, chunks, reuse of what the device already has,
      the download cache, free space (#541). Built, with byte progress, `packages.cancel` and a
      profile's lower number of fetches at once (`repositories.downloads`), in the Rust control layer.
      The C++ one (deleted in RFC 0049's step 5) had all but the parallel fetches and the reuse of
      chunks and files. Not built: reuse of a
      pack's small files.
- [ ] 5. `oscairn-sign`: `package`, the `part` lines in `verify`, and the one-kind commands writing
      version 4 (#541)
- [ ] 6. Rust: the package reader of #24 reads version 4; the Rust Library app shows parts and the
      optional parts' checkboxes (#541). Built: the reader, and the checkboxes when installing from a file and on
      a package's page in the Catalog. Not built: what an update downloads part by part, and why an asset
      library stays.
- [ ] 7. Repository tooling: `build-index.py`, the index's version 2, ready-made archives from parts (#541)
- [ ] 8. `oscairn/packages`: the release schema's parts, the import workflow, the rebuild (#541)
- [ ] 9. Engine release tooling: the organ's voicings as the first assets part, then the other forks (#541)
- [ ] 10. Exports write version 4 (#541)
- [ ] 11. The cutover: preinstalled packages, the device build, an install on the FANTOM (#541)

## Problem

A package holds one kind of content today. The archive's `kind` is `plugin`, `asset` or `library`
(or an exported item), and the reader refuses mixtures: "a plugin package holds plugins and no
items", "an asset package holds assets and no items or plugins"
(`readPackage` in the C++ `core/control/src/package.cpp`, deleted in RFC 0049's step 5). So one engine release becomes several packages:

- The Sampler is `org.oscairn.sampler` (plugin builds) plus `org.oscairn.sampler.init` (its init
  library), tied by `dependencies.packages`. The release schema's `init` field says so: "the library
  is a package of its own, `<package id>.init`, … and the repository's import publishes it with the
  plugin" (`schemas/plugin-release.schema.json` in `oscairn/packages`). Both are listed apart in
  `tools/preinstalled.txt`.
- The organ's voicing models are an asset library, `org.oscairn.organ.voicings`, packed by
  `tools/voicings-package.sh` in `oscairn/organ` as a separate asset package with its own signature,
  record and import.

Each extra package is one more submission, signature, record, index entry and install, and nothing
installs them together: a failure between them leaves the plugin without its content. A package
also has no version of its own (a plugin package's is its first plugin's), so a content-only update
cannot be told apart from a plugin update.

Downloads have limits too. RFC 0031 splits a release into pieces when it publishes, but the pieces
are derived by the repository, not listed by the publisher. They are fetched one at a time
(`restore` in the C++ `core/control/src/packages.cpp`). A large sample is one piece of up to 2 GiB that
must be fetched whole again when one byte changes. A sample shared by two packages is downloaded
once per package (RFC 0031 step 1: "Not yet: … samples kept by hash across packages on a device").

## Outcome

- **One package, many typed parts.** A package is one signed manifest that lists its parts: plugin
  builds per platform, asset libraries, libraries of Sounds and Performances (init content), license
  texts, and later apps. Each part is listed with its own hash, size and, where it has them, its own
  ID and version.
- **A device fetches only what it lacks.** It fetches what every platform shares and its own
  platform's builds (`linux-arm64`, `linux-x86_64`, `macos-arm64`, `windows-x86_64`; the format
  keeps `macos-x86_64` too). A part it already has at that ID, version and hash is neither
  downloaded nor installed again.
- **Downloads in parallel that resume.** Every part is made of separately hashed blobs, fetched in
  parallel and checked as they arrive. A large file is split into fixed-size chunks: a dropped
  connection loses at most a chunk in flight, and an update fetches only the chunks that changed.
- **One signature.** The publisher signs the manifest. Every part, file and chunk is reached from it
  by hashes, and each is checked against its hash on arrival.
- **Install rules per kind.** Plugin builds go side by side per plugin version, as now. An asset
  library is installed at one version at a time and shared between the packages that carry it.
  Dependency checks stay.
- **Required and optional parts.** What the plugin needs always installs. Example libraries are
  optional: offered with a checkbox, and added or removed later without touching the plugin.
- **Exports have the same shape.** An export, a ready-made archive and a submission are the same
  container with the same manifest.

## What exists today

Read for this RFC (2026-12-06, `main` at 9932fe88). This is the C++ as it was then, kept as the record;
RFC 0049's step 5 deleted it, and the Rust that replaced it is `core/package/rust` and
`core/control/rust/src/session/packages_*.rs`:

- **The reader**, `readPackage` (`core/control/src/package.cpp`): manifest version 3, one `kind`, every
  file's SHA-256 in `files`, builds under `Plugins/` checked by `bundleDigest`, and limits
  (`maxEntries` 1,048,576, 2 GiB per entry, 8 GiB in all, a 64 MiB manifest). It accepts an archive
  made for one device: other platforms' builds may be absent (RFC 0031's decision 1). Plugin IDs and
  versions must pass `plainToken`: no whitespace or control character (#492, #505, #507). Package and
  item IDs must pass `plainId`. Its callers: `Session::archiveContents` and `Session::installArchive`
  (`core/control/src/performance.cpp`), `restore` (`packages.cpp`), `signPackage`, and
  `oscairn-sign`'s `plugin-package`, `asset-package`, `library-package` and `verify`.
- **The installer**, `Session::installUnpacked` (`performance.cpp`): an asset package goes into the
  asset store and its tree `AssetLibraries/<id>/<version>/` (`assets_.installLibrary`, one version
  at a time). Plugin builds go into the store at `Plugins/<format>/<id>@<version>/<platform>/`
  (`storeBuild`, side by side, with the signer rule). Items go into a locked library or the user's
  storage. `Session::recordPackage` writes `packages.json` version 1, one record per package and
  kind. `Session::packageRemoval` works out who still needs what.
- **The repository install**, `Session::installFromRepository` and `restore` (`packages.cpp`): the
  pieces list, then the manifest and its signature, then free space, then the pieces one at a time.
  Dependencies are found depth first, and each package is moved into place on the control thread
  (`Session::packageJob`). Preinstalled packages go through the same path from the snapshot folder
  (`core/control/src/preinstall.cpp`, `tools/preinstalled.txt`).
- **The export**, `Session::exportArchive` (`performance.cpp`): the items, every sample they use
  loose under `Assets/<16 hex digits>/<file>`, handler-kept samples and waveforms, license texts,
  and every build the store has of each CLAP plugin they use.
- **The Rust side.** The Rust package reader is the experiment of #24 (`experiments/rust-package`
  on the branch `experiment/rust-package`, not on `main`): it agreed with the C++ reader on 91 of
  97 corpus cases. The Rust Library app (`ui/src/library/install.rs`, `catalog.rs`) does not read
  archives. It reads the control API: `library.contents`, `packages.list`, `packages.installed` and
  `packages.job`.
- **The repository tooling.** `tools/package-repository/template/scripts/build-index.py` checks each
  release through `oscairn-sign verify` and needs one `build` or `absent` line per manifest build
  (#505). It splits releases into pieces (each item folder and each build zipped, samples of 1 MiB and more
  and handler-kept files alone, the rest zipped by top folder),
  writes the index, deltas and ready-made archives, and caps a submitted archive at 1,900 MiB.
- **`oscairn/packages`.** `import.yml` and `scripts/import-release.py` fetch a fork's release
  (`oscairn-release.json`), check it and play each build on its own platform (macOS arm64, Linux arm64
  and x86_64 rows; there is no Windows row yet). They run the RFC 0043 state check when a plugin claims
  `opensStateFrom`, re-derive the candidate before signing, sign it in the `publisher-signing`
  environment and open a pull request, which a maintainer merges.
- **The engines' release tooling**, such as `oscairn/organ`'s `tools/release`: `release.conf`,
  `build.sh` per platform, and `manifest.py` writing `oscairn-release.json` with one row per
  `<NAME>-<platform>.clap`.

## Design

### Parts and their kinds

A **part** is a set of files installed together, by one rule, in one place. Each kind has its own
install rule:

| Kind | What it holds | Platform | Its own ID and version | Installed |
| --- | --- | --- | --- | --- |
| `build` | One plugin build: a `.clap` or `.lv2` file or bundle, for one platform. A bundle holding several plugins is one part | one | none: the plugins it holds have them | Side by side per plugin version, into the plugin store |
| `assets` | One asset library ([RFC 0009](0009-sound-assets-and-dependencies.md)): files plugins read, such as voicings, wavetables and factory patches | none | yes | One version at a time, shared, into the asset store |
| `library` | Items of any known [type](0023-item-types.md) (Sounds, Performances, setlists), the item types the package declares (`Types/`), and files of handler-kept types (`Samples/<id>.osp`, `Waveforms/<id>.owf`): today's library archive tree, without `Plugins/` | none | yes | One version at a time, as a locked library, or copied into the user's storage |
| `licenses` | The package's license texts and notices | none | none | Beside each part it covers |
| `app` | One platform's build of one of [RFC 0022](0022-apps-and-requests.md)'s apps: the folder its `app.json` is in, signed over its ID, version and digest ([library-archive.md](../library-archive.md#version-4)) | one | yes | Into `Apps/<id>@<version>/<platform>/` ([RFC 0022](0022-apps-and-requests.md#packaging)); not installed yet (#156) |

A device that meets a kind it does not know refuses the whole package. It names the kind and says a
system update may read it ([decision 6](#decided-by-the-owner-2026-12-06)). Skipping the part
could leave a package installed without something it needs.

### Part roles

Added by the owner, 2026-12-06. Every part has a **role**:

- **`required`:** the plugin builds (a device installs its own platform's), the `licenses` part,
  every `assets` part (the asset libraries the plugins need, such as the organ's voicings), and the
  init library: a `library` part with the engine's init patch and init Sounds. Required parts always
  install.
- **`optional`:** an example library, a `library` part of example Performances and Sounds. Only a
  `library` part may be optional. The samples and waveforms only its items use go in that part too.

**Rules.**

- **A required part never needs an optional one.** A Performance or setlist in a required library
  that names an item only an optional library holds is refused by `oscairn-sign package` and by the
  reader. A plugin's `assets` are always required parts or other packages.
- **Optional parts are opt-in on a repository install.** The install screen lists each one with a
  checkbox, its name, item count and size. They are on by default for a first install. The choice is
  remembered in `packages.json` and applied to each update: a chosen part is updated with the
  package, and a part not chosen stays out. An optional part that first appears in an update is
  listed in the update's question, off. An archive installed from a file shows the same list, all
  on by default.
- **Added or removed later** from the package's page in the Catalog, without touching the plugin or
  the other parts (`packages.addPart`, `packages.removePart`). Adding one fetches only that part, at
  the installed release.
- **Removing an example library removes only that library** (`Libraries/<id>/`). Items the user
  copied or edited are the user's and stay, as the locked library rule has it: saving over a locked
  item makes a new one in the user's storage.

### The manifest

`library.json`, format `oscairn.package`, version 4. It is small: the file lists live in the
[part listings](#part-listings), which the manifest names by hash.

```json
{
  "format": "oscairn.package",
  "version": 4,
  "id": "org.oscairn.organ",
  "name": "Oscairn Organ",
  "release": "0.4.0",
  "license": "AGPL-3.0-or-later",
  "source": {"url": "https://github.com/oscairn/organ", "revision": "oscairn-v0.4.0"},
  "dependencies": {"packages": [{"id": "org.oscairn.sample-types", "version": "1.0.0"}]},
  "plugins": [
    {"format": "clap", "id": "org.oscairn.organ", "version": "0.4.0", "name": "Oscairn Organ",
     "opensStateFrom": "0.1.0",
     "assets": [{"id": "org.oscairn.organ.voicings", "version": "1.0.0"}]}
  ],
  "parts": [
    {"kind": "build", "role": "required", "platform": "linux-arm64",
     "listing": {"sha256": "…", "size": 312}, "installed": 9821004,
     "builds": [{"format": "clap", "id": "org.oscairn.organ", "version": "0.4.0",
                 "path": "oscairn-organ.clap", "sha256": "<the build's digest>",
                 "signatures": [{"key": "…", "signature": "…"}],
                 "estimate": {"cpu": 0.08, "memory": 41943040}}]},
    {"kind": "build", "role": "required", "platform": "macos-arm64", "…": "…"},
    {"kind": "assets", "role": "required", "id": "org.oscairn.organ.voicings", "version": "1.0.0",
     "name": "Oscairn Organ voicings", "license": "AGPL-3.0-or-later",
     "listing": {"sha256": "…", "size": 401}, "installed": 5909},
    {"kind": "library", "role": "required", "id": "org.oscairn.organ.init", "version": "0.4.0",
     "name": "Organ init", "listing": {"sha256": "…", "size": 690}, "installed": 18211,
     "items": [{"kind": "sound", "id": "init", "name": "Init", "path": "Sounds/Init",
                "signatures": []}]},
    {"kind": "library", "role": "optional", "id": "org.oscairn.organ.examples", "version": "0.4.0",
     "name": "Organ examples", "listing": {"sha256": "…", "size": 2304}, "installed": 402113,
     "items": ["…"]},
    {"kind": "licenses", "role": "required", "listing": {"sha256": "…", "size": 520}, "installed": 51388}
  ]
}
```

| Field | Meaning |
| --- | --- |
| `format`, `version` | Exactly `oscairn.package` and the integer `4` |
| `id` | The package's ID, `plainId` as today (1 to 64 letters, digits, `.`, `-`, `_`; it starts with a letter or digit and does not end in `.`). In a repository it is also reverse-DNS under its publisher's ID |
| `name` | Its name, at most 128 characters |
| `release` | **New:** the package's own version. It is `plainId`, and in a repository the record's `release` must equal it. Until now a plugin package's version was its first plugin's |
| `license`, `source` | As in version 3. A part under the GPL, LGPL or AGPL needs `source` and a `licenses` part (the copyleft rule moves from the package to each part) |
| `dependencies.packages` | The packages this one needs, each `{id, version, repository?}`, as in version 3 ([package dependencies](../library-archive.md#package-dependencies)). `dependencies.assets` is gone: a plugin names its asset libraries itself (`plugins[].assets`) |
| `plugins` | One entry per plugin, as today minus `builds`: `format`, `id`, `version`, `name`, the RFC 0043 claim (`opensStateFrom`, `soundChanges`) under today's rules, and `assets`, the asset libraries it needs, each `{id, version}` (the least version). The `assets` field replaces the package-wide `dependencies.assets` and becomes the store's `assets.tsv`. Optional `ui`: the plugin's own UI, its modes and modules ([RFC 0048](0048-plugin-sdk.md#screen-sizes-and-fallback), [the porting guide](../plugin-porting.md#the-plugins-screen)) |
| `parts` | Each part, in install order within its kind. Every part has `kind`, `role` (`required` or `optional`, [part roles](#part-roles)), `listing` (`{sha256, size}` of its [listing](#part-listings)) and `installed` (the bytes its files take). A `build` part has `platform` and `builds`, one entry per plugin the bundle holds: `format`, `id`, `version` (a plugin in `plugins`), `path` (the bundle within the part), `sha256` (the build's digest, `bundleDigest`, exactly as a Performance's lock records it), `signatures` and the optional `estimate` (both as in version 3). An `assets` or `library` part has `id`, `version` and `name`. An `assets` part also has `license`. A `library` part also has `items`, each as in version 3 |

**Rules a reader enforces,** refusing the package otherwise:

- Each plugin in `plugins` appears once (format, ID, version). Each build entry names a plugin in
  `plugins`. A plugin has at most one build per platform, which may be absent (below).
- At most one part per (`kind`, `id`) for `assets` and `library`, one `licenses` part, and one
  `build` part per (platform, `path`). Two parts never share a listing hash.
- `platform` is one of the five known platforms. An `assets` or `library` part has no platform.
- Every part has a `role`, `required` or `optional`, and only a `library` part may be `optional`.
- Part IDs pass `plainId`. In a repository they are also under the publisher's ID, so
  `org.oscairn.organ.voicings` may be carried by any `org.oscairn` package. Part versions pass `plainId`.
- Plugin IDs and versions pass `plainToken` and today's lengths (#507), because they become words in
  `oscairn-sign verify`'s lines.
- A plugin's `assets` entries are `{id, version}`, at most 256, with no ID named twice.

### Part listings

Each part's files are listed in a small JSON file, stored as a blob and named in the manifest by
its hash:

```json
{
  "format": "oscairn.part",
  "version": 1,
  "files": [
    {"path": "Voicings/hammond-b3.json", "sha256": "…", "size": 2084, "pack": 0},
    {"path": "Voicings/setbfree.json", "sha256": "…", "size": 869, "pack": 0},
    {"path": "Samples/3f…a1.osp", "sha256": "…", "size": 7340032},
    {"path": "Samples/9c…07.osp", "sha256": "…", "size": 52428800,
     "chunks": ["…", "…", "…", "…"]}
  ],
  "packs": [{"sha256": "…", "size": 3311}]
}
```

- `files`: every file the part installs, at least one. Each has a `path` relative to the part's root, its `sha256`
  and its `size`. Paths follow the archive's rules (`safeArchivePath`): no file is listed twice, no
  two paths differ only in case, and no path is both a file and a folder.
- **How each file travels**, exactly one of three ways:
  - `pack`: it is in that pack. A pack is a zip of small files, built as RFC 0031's zip pieces are
    (entries in name order, dated 1980-01-01, stored or deflated, no folders, links, encryption or
    data descriptors), so the same files make the same bytes.
  - neither `pack` nor `chunks`: the file is one blob, named by its own SHA-256.
  - `chunks`: the file is the concatenation of these blobs, in order ([chunks](#chunks)).
- `packs`: each pack's blob, by `sha256` and `size`. A pack holds exactly the files that name it:
  nothing more, each at its listed size and hash.
- **The packing rule,** for the tools (a device checks only consistency): a file under 1 MiB goes
  in a pack. A library part has one pack per item folder. Other small files are packed by their
  top folder, in path order, with a new pack after 64 MiB. A file of 1 MiB up to the chunk size is
  one blob, and a larger file is chunked. So one changed small file changes one pack, and a sample
  file is the same blob in every package and version that has it.
- **Identity.** A part's listing hash is its identity: same files, same listing, same hash. The ID
  and version are in the manifest, not in the listing. The rule that ties them together: **one
  (kind, ID, version) has one listing hash, forever.** A repository refuses a submission that gives
  an `assets` or `library` part a known ID and version with another listing. A device keeps what it
  has and refuses the new part ([install rules](#install-rules-per-kind)).
- **A build part's** listing holds the bundle's files under its `path`. After install the device
  recomputes `bundleDigest` over them and compares it with the build's `sha256` as today, so locks
  and build signatures are unchanged.

### Chunks

- **Fixed size: 16 MiB** (16,777,216 bytes). Each chunk is exactly that size except the last, which
  is 1 byte to 16 MiB. Only a file larger than one chunk is chunked. A file is at most 4,096 chunks
  (64 GiB).
- **Each chunk is a blob named by its SHA-256.** So a chunk shared by two versions of a file, or by
  two files, is stored once in the repository and fetched once.
- **Updates fetch only changed chunks.** An unchanged file keeps its chunks. A file changed in place,
  or appended to, keeps every chunk before the change. Sample packs are appended to by their format's
  protocol, so this covers them. An insertion near the start changes every later chunk: a fixed size
  does not survive inserts ([ruled out](#ruled-out)).
- **On a device, chunks are reused from what is installed.** The device keeps the listing of each
  part it has installed (`Parts/<sha256>.json` in the data folder; a few kilobytes each). For a
  chunked file of a new version, a chunk whose hash the old listing gives for a file still installed
  is read from that file at its offset, hashed again and used, not downloaded.
- **Why 16 MiB.** It keeps blob counts within GitHub's releases (256 releases of 1,000 assets, RFC
  0031's [hosting](0031-package-repository-and-distribution.md#github-first)): a 20 GB piano is 1,280
  chunks. It keeps each request large enough that per-request costs do not dominate, and a chunk cut
  short still resumes by a range request inside it. Smaller chunks dedup finer at the cost of more
  blobs and requests. The owner chose 16 MiB ([decision 2](#decided-by-the-owner-2026-12-06)).

### The container: archive, folder and submission

A version 4 `.olib` is a zip whose entries are named by hash, the same layout as a folder
repository's blobs:

```
library.json               the manifest
library.sig                the publisher's signature (optional outside a repository)
blobs/<ab>/<sha256>        each part listing, pack, file blob and chunk, stored (not deflated again)
```

- **One layout everywhere.** An unpacked `.olib` is the same tree as a folder, so a package folder on
  a USB drive and a folder repository share the blob layout. A device installs from any of them with
  one code path, the repository install's: blobs are read through `repository::Source`, from a zip,
  a folder or HTTPS.
- **An archive made for one device** leaves out the listings and blobs of other platforms' `build`
  parts. Its manifest and signature are unchanged, as decided for version 3 (RFC 0031, decision 1):
  a build for the reading device's own platform must be there and whole. A blob that is there must
  match its hash.
- **A submission** is the same container. It may leave out blobs the repository already holds (an
  unchanged voicings part, an unchanged build), so a content-only update uploads only what changed.
  The index builder checks that every blob is either in the submission or in its blob store.
- **The cost:** an unzip tool shows blobs named by hash, not Sounds and samples. A person installs an
  archive with Oscairn; nobody browsed archives for their contents before, since they are installed,
  not opened ([risks](#risks)).

### Signing and verification

**What is signed.** Unchanged in kind:

| Signature | Over | Covers |
| --- | --- | --- |
| `library.sig`, the publisher's | `oscairn-archive-1\0` and `library.json`'s exact bytes, as today | The manifest, so every part's listing hash, so every file, pack and chunk hash, and each build's digest and signatures, the RFC 0043 claim and every ID and version |
| A build's `signatures` | `oscairn-build-1\0` and format, ID, version, platform and digest, as today | That build, wherever it travels |
| An item's `signatures` | `oscairn-item-1\0` and its content hash, as today | That item |

The message prefix is kept. A version 4 manifest cannot be read as version 3, since each reader
refuses the other's `format` and `version`, so the old prefix cannot be replayed across formats.
Nobody signs anything new: the repository's index key and root key sign only what they sign today,
and the publisher's key never leaves the publisher's machine
([publishing](0031-package-repository-and-distribution.md#the-command)).

**The chain a device checks,** in order, refusing at the first break:

1. **The root and index**, as today: the index names the version's `manifest` and `signature` by
   hash and size. From a file, the manifest is read from the container.
2. **The manifest:** at most 16 MiB, preflighted as JSON (depth 16) before it is parsed, every rule
   above. `library.sig` is at most 4 KiB and verifies over the manifest. In a repository it is by
   the publisher key the index names. From a file, the trust store judges it as today.
3. **Each listing** the device needs: its size and hash are the manifest's, it is at most 64 MiB with
   at most 1,048,576 files and 64 MiB of names, and it follows every listing rule.
4. **Each blob:** its size and SHA-256 are what the listing gives, checked as it arrives, before it
   is used. A pack's entries are exactly its files, each extracted to its listed size, never more,
   and hashed. A chunked file is assembled in order and its whole SHA-256 checked. A file blob is its
   file.
5. **Each part, whole:** every file is present with its hash. A build's `bundleDigest` equals its
   `sha256`, and its signatures verify. Items' signatures verify, and setlists name items the part
   holds, as today.

**Trust decisions carry over.** Builds are judged against the trust store before anything is
installed (`acceptUnsignedCode`). A plugin version already in the store stays its signers': a build
signed by another key is not installed beside it. The **RFC 0043 claim** is kept only when
`library.sig`'s key also signed that plugin's builds in this manifest and a build of it is in the
store after the install, as the [archive format](../library-archive.md) says for `plugins`
today. Build signatures are in the manifest, so this is checked for every platform without
fetching other platforms' parts. Revocation lists apply by build digest, publisher key and version,
from a repository or a file, as today.

**The per-platform build lines carry over.** `oscairn-sign verify` keeps one
`build <format> <id> <version> <platform> <signers>` or `absent <format> <id> <version> <platform>`
line per build entry, and adds one `part <kind> <id or -> <version or -> <platform or -> <listing
sha256>` line per part. `build-index.py` keeps #505's rule: exactly one line per manifest entry, or
the release is refused. It also keeps #507's rule: every ID and version is checked `plainToken`
before `verify` runs, since a value holding a space or a line break could split or forge a line.

**Malformed input** is refused with a reason, never half-read. Examples: a missing field or a field
of the wrong type, an unknown kind, an unknown platform, a duplicate part, a path that is unsafe or
outside its part, a listing that lists a file twice or in two packs, a pack holding an extra entry
or a link, a chunk count that does not match the file's size, a size over a limit, or a JSON
document nested deeper than 16.

### Download behavior

On a device, from a repository (the same steps read blobs from a folder or archive in place):

1. **The manifest and its signature,** checked as above, before anything large is fetched.
2. **What this device needs:** every required part with no platform, the `build` parts for its own
   platform, and the optional parts chosen ([part roles](#part-roles)). A part is **skipped** when the device has it already: an `assets` or `library` part
   installed at the same ID, version and listing hash, or a `build` part whose every build is in the
   store with the same digest. A skipped part is neither fetched nor installed. It is recorded as
   held by this package too.
3. **The needed listings,** small, fetched and checked.
4. **What must be fetched:** for each file, nothing if a file with its SHA-256 is already in the
   asset store (`assets/store/<sha256>`; it is linked or copied from there). This closes RFC 0031
   step 1's "samples kept by hash across packages". Otherwise, for each chunk, nothing if an installed
   file's kept listing has that chunk ([chunks](#chunks)). Otherwise each pack, file blob or chunk
   left.
5. **Free space,** before any of it: the bytes of the files to be written, plus the blobs that can be
   in flight at once (parallel fetches times the chunk size, or the largest pack if larger), plus
   what an asset library update builds beside its old version (only its new files: unchanged ones
   are links). Not enough: refused naming the MiB needed, nothing fetched. This replaces the
   current check of "installed size plus the largest piece".
6. **Fetch in parallel:** up to 4 blobs at once from HTTPS (a profile can lower it; one at a time
   from a folder or drive, where seeking costs more than it gains). Each comes from the mirrors, the
   blob base and the address in turn, as today. A blob is written to
   `.download/<sha256>.partial` in the data folder, hashed as it arrives, resumed by a range request
   when cut short, and renamed to `.download/<sha256>` once whole and matching. A pack is unpacked
   entry by entry with a fixed buffer, and chunks are appended to their file in order. Memory is a
   fixed buffer per fetch, never a blob's size.
7. **When every needed part of the package, and of each package it needs, is staged and checked,**
   the job hands them to the control thread, which installs them ([install rules](#install-rules-per-kind)).

**Threads and timeouts.** Fetchers run on the package job's own threads, never on the audio thread
or the control thread. Each writes only its own `.partial` file. The job's shared state (progress,
the cancel flag, the list of staged blobs) is guarded by the job's mutex, as `PackageWork` is now.
A connection that delivers no bytes for 30 seconds is dropped and the blob is tried at the next
source. Cancel stops every fetch.

**Partial failure.**

- **Before installing,** a failure (a bad hash, a dropped connection with no source left, a
  cancel) installs nothing. Whole, checked blobs stay in `.download/`, so the next attempt fetches
  only what is missing: the download resumes per blob across attempts and restarts. The cache is
  cleared when the install succeeds, when the user cancels, after 7 days unused, and before
  another install that needs the room. It is bounded: never more than one package's blobs.
- **While installing,** each part moves into place by renames, in order (below). A failure undoes
  this package's parts already moved: a new store folder removed, an asset library's old tree moved
  back, a locked library's items put back as `installUnpacked` does now. Then nothing is recorded.
  Packages it needs that installed first stay installed and recorded, since each is whole on its own,
  as today.

**Offline and USB.** A version 4 archive or folder on a drive is read in place, each blob hashed as
it is read, since a drive can change underneath. A desktop preparing a drive for a device (RFC 0031
step 7) writes that device's platform's parts and the optional parts chosen for it. The preinstalled snapshot is a folder repository
of the release platform's blobs, installed by the same path (`core/control/rust/src/session/preinstall.rs` is unchanged by it).

### Install rules per kind

Order within a package: the library parts' `Types/` (so their items' types are known), then
`assets` parts, then `build` parts, then the required library parts' items, then the chosen
optional ones, then the record, with the optional parts chosen. Before any of it, every
build to be added is judged against the trust store (the `checkOnly` pass, as now).

**A repository's package belongs to its signer.** `packages.json` records each installed package
with the key that signed it and the repository it came from: who may update it, and what the user
trusted. A package whose ID is installed here from a repository is held to that key before any of
its parts is looked at, whether it comes as a file or from a repository:

- **The same signer** installs as an update. Its file leaves the record under the repository the
  package came from, so the rule holds after it too.
- **Another key's package, or an unsigned one,** is refused, naming the installed package's key and
  repository. Nothing is installed and the record stays as it was. The user removes the installed
  package first; then the ID is free. Choosing to replace (`packages.install`'s `replace`) does not
  change this.
- **A package installed from a file** is held to no one: an export has the same ID whoever exports
  and signs it, and users share freely. Its libraries, asset libraries, builds and apps keep their
  own owner rules, below.
- A record that names no signer (a different build kept, `otherBuild`, or one older than recorded
  signers) holds no one to one.

A key is compared by its ID, as for a library and an asset library below.

- **`build`:** into `Plugins/<format>/<id>@<version>/<platform>/` for each plugin it holds, side by
  side per plugin version, with its `<bundle>.sig`, `estimate.json` and `plugin.json` (license, claim)
  as `storeBuild` writes them now. A build already there with the same digest is left. A different
  build of that plugin version is kept and reported, or replaced with `replace`, as now. The
  `licenses` part's files are copied into each plugin's folder, as `Licenses/` is now. The plugin's
  `assets` entries become its `assets.tsv`.
- **`assets`:** into the asset store by hash, and its tree `AssetLibraries/<id>/<version>/` of links,
  one version at a time, built beside the old one and moved into place (`installLibrary`, as now).
  Its own `Licenses/` files, when its listing has them, go to `.licenses/`, and `.terms` records its
  license and that a package brought it.
- **`library`:** as a locked library in `Libraries/<id>/`, one version at a time, replacing items whose
  files differ and removing those it no longer has (today's locked library update). An export's
  library part can instead be copied into the user's storage, as `library.install` offers now.
  Handler-kept samples and waveforms are appended to the device's packs as now. An optional library
  is installed and removed alone ([part roles](#part-roles)).

**Shared asset libraries: who keeps one when two packages carry it.**

- **The signer owns the ID on a device.** An asset library is installed under the key that signed
  the manifest of the package that first installed it, recorded in `.terms`. A later part with the
  same ID from another key is not installed: the install fails, naming both keys
  ([decision 5](#decided-by-the-owner-2026-12-06)). This is the plugin store's signer rule and
  RFC 0023's "the first package to declare a type keeps it". In a repository, an ID is under one
  publisher, so this cannot happen within one repository.
- **The same ID and version with another listing hash** is refused, keeping what is installed. It
  breaks the one-listing rule.
- **Newer wins, never older.** An asset part satisfies the packages that carry or need it at its
  version or later, as a dependency does. A package carrying a newer version updates the shared
  library. A package carrying an older one leaves the newer one in place, and its part counts as
  present. No install downgrades a shared asset library ([decision 7](#decided-by-the-owner-2026-12-06)).
- **Holders.** `packages.json` records each package's parts. An asset library is kept while any
  installed package lists it as a part, any stored plugin needs it (`assets.tsv`), or any of
  RFC 0009's roots uses it (library items, the open Performance, saved Performances in
  `assets/roots.tsv`). Uninstalling one of two packages that carry it keeps it. Uninstalling the
  last one removes it unless a root uses it. `packages.removal` names what keeps it, and
  `assets.collect` treats a part a package brought as collectible, as a dependency is now.
- **Plugin builds** held by two packages (a plugin package and a library export carrying the same
  build) stay while either is installed, as builds a library archive carried do now.

### Dependencies

- **Between parts of one package:** a plugin's `assets` entry is satisfied by an `assets` part in the
  same package (installed first, in the same install) or by an asset library already installed at
  that version or later.
- **Between packages:** `dependencies.packages` is unchanged. A plugin's `assets` entry that the
  package does not carry is resolved from the repository through the index's `parts`
  ([below](#the-repository-index)): the newest stable version of a package carrying that asset ID at
  that version or later, from the same repository. One the repository lacks refuses the install, as
  now. The depth-first resolution, its cycle refusal and its depth of 16 stay.
- **Models for a plugin:** a package of model items for another package's plugin names it in
  `modelsFor`, not in `dependencies.packages`; its install never fetches that package and warns when
  it is missing ([RFC 0052](0052-models-as-library-items.md#model-packages)).
- **From a file,** missing dependencies come from the repositories that are on, before the archive;
  those that cannot are named in the notes ([package dependencies](../library-archive.md#package-dependencies), #892).

### The repository index

The index's format version becomes 2, so a device with the old reader refuses it plainly, saying
it needs an update. Per version:

```json
{
  "version": "0.4.0",
  "manifest": {"sha256": "…", "size": 2210},
  "signature": {"sha256": "…", "size": 218},
  "packageSignature": true,
  "requires": {"oscairn": "1.4", "packages": [{"id": "org.oscairn.sample-types", "version": "1.0.0"}]},
  "types": {"oscairn.sound": 1, "clap": 1},
  "plugins": [{"format": "clap", "id": "org.oscairn.organ", "version": "0.4.0",
               "platforms": ["linux-arm64", "macos-arm64"], "opensStateFrom": "0.1.0"}],
  "parts": [
    {"kind": "assets", "role": "required", "id": "org.oscairn.organ.voicings", "version": "1.0.0", "size": 3712, "installed": 5909},
    {"kind": "library", "role": "required", "id": "org.oscairn.organ.init", "version": "0.4.0", "items": 1, "size": 9104, "installed": 18211},
    {"kind": "library", "role": "optional", "id": "org.oscairn.organ.examples", "version": "0.4.0", "items": 24, "size": 120380, "installed": 402113}
  ],
  "platforms": {"linux-arm64": {"size": 9821004, "installed": 24117248}},
  "common": {"size": 61140, "installed": 75508},
  "yanked": null
}
```

- **`manifest`** and **`signature`**, by hash and size. `pieces` is gone: the manifest and its
  listings, signed by the publisher, are now what a device fetches, not a list the repository makes.
- **`parts`:** each `assets` and `library` part's kind, role, ID, version, sizes and, for a library,
  its item count (no hashes: the manifest has them), about 60 bytes compressed each. With them the
  Catalog can say what an update downloads ("Organ voicings 1.1.0, 4 KB"), list the optional parts
  with their item counts and sizes, and find which package carries an asset library, before
  fetching anything. `build` parts are summed in `platforms`, as now.
- **`platforms`** and **`common`:** as now, summed from the parts.
- **`plugins`**, **`types`**, **`requires`**, **`estimates`**, **`noExport`**, **`yanked`**: as now.
- **Blobs:** every listing, pack, file blob and chunk at `blobs/<ab>/<sha256>` (on GitHub, the
  `blobs-<ab>` releases), deduplicated across every package and version. The root, deltas,
  revocation list and mirrors are unchanged.

**What `build-index.py` checks,** beyond today's checks:

- Every manifest and listing rule, through `oscairn-sign verify` and its line counts (#505), with IDs
  and versions checked `plainToken` first (#507).
- One listing hash per (kind, ID, version) across the whole repository, every package and version.
- Each part ID under the package's publisher, and each asset ID and plugin ID under one publisher in
  the repository.
- Every blob a listing names is in the submission or already in the blob store, with its hash and
  size.
- The record's `release` equals the manifest's.

**Ready-made archives** stay as RFC 0031 decided, assembled from the blobs: a version 4 container
per platform with the same manifest and signature, holding the shared parts' blobs and that
platform's build parts' blobs. A package with no builds has one. The 1,900 MiB limit and `noExport`
are unchanged.

### Submissions, the import workflow and engine releases

- **`oscairn-sign package`** packs a version 4 package from its parts and signs it:
  `--build <platform>=<bundle>` (with its `.sig`), `--plugin <id>[@<version>] <name>`,
  `--assets <id> <version> <name> <folder>` (with `--license`), `--library <id> <version> <folder>`
  (with `--optional` for an example library),
  `--license-file`, `--package-dependency`, the claim and estimate flags as now, and the package's
  ID, name and release. It writes the listings, packs and chunks by the rules above and reads the
  result back with the reader before keeping it, as the current commands do. `plugin-package`,
  `asset-package` and `library-package` stay as short forms that write a version 4 package with one
  kind of part, so forks' scripts keep working until they move.
- **`oscairn/packages`:** `schemas/plugin-release.schema.json` gains `assets`, a list of
  `{id, version, name, license?, file, sha256, size}`, each a zip of the library's tree shipped as a
  release file. The `init` field's library becomes a required `library` part of the same package,
  not a `<package id>.init` package. A new `examples` list, each `{id, version, name, file, sha256,
  size}`, becomes optional `library` parts. `import-release.py verify` checks each file. The `plugin-check` and
  `state-check` jobs are unchanged: they play each platform's build with the package's assets and
  init library installed (`oscairn-plugin-check` has `--asset` and `--library` already). `sign.sh`
  signs each build, then runs `oscairn-sign package` once. The re-derive and compare step before
  signing, the record and the pull request are unchanged. `check.yml` runs `build-index.py --check`
  as now. The import's `PLATFORMS` needs a `windows-x86_64` row before Windows builds are imported
  (RFC 0041).
- **Engine release tooling** (`tools/release` in each fork, starting with `oscairn/organ`):
  `release.conf` gains `ASSET_PARTS`, lines of `<id> <version> <folder>`, and `EXAMPLE_LIBRARIES`
  in the same form. `manifest.py` zips each folder as `<id>-<version>.zip` and lists it under
  `assets` or `examples`. The fork's CI refuses a release whose
  asset folder differs from the last release's at the same asset version ("bump the voicings
  version"), so the one-listing rule fails in the fork, not at import.

### Exports

An export (`Session::exportPerformance`, `exportLibraryItem` and `exportLibrary`, setlists
included) writes a version 4 container holding **only what the exported items need** (amended by
the owner, 2026-12-06):

- one required `library` part, holding the items, the types they need, handler-kept samples and
  waveforms, and the loose samples under `Assets/<16 hex digits>/<file>`, exactly the tree
  `Session::exportArchive` stages now, minus `Plugins/`;
- from the packages whose plugins the items use, as installed here: each `build` part per bundle
  per platform the store has, every platform's, as now (CLAP only; LV2 is still left out and said),
  and the init library, which is small and which the engine needs to work. They are copied with
  their kept listings, so their listing hashes are the source package's and a device that has them
  skips them. Their `assets` parts do not go whole: from a required asset library (the organ's
  voicings) only the files the items use go, loose, as below;
- a `licenses` part with each asset library's license texts, under `Licenses/<library ID>/` as now.

**Never optional parts, never whole asset libraries.** An example library the exporter has
installed does not go, unless an exported item is in it, and then only that item, in the export's
own library part. Asset files go only where the items use them, loose, as now, from any asset
library, a plugin's required one included. An `assets` part claims to be a library at a version, so
it must be whole, and an export does not carry one ([decision 4](#decided-by-the-owner-2026-12-06)).
A device that has the library already keeps it, and the loose files it holds are not stored again.
A recipient without it installs the full library from the repository through the recorded source
package (below).

**The export records its source packages.** `dependencies.packages` names each package whose parts
it carries or whose plugins its items use, at the release installed here, with the repository it
came from when that is an `https://` address (the entry RFC 0031's
[package dependencies](../library-archive.md#package-dependencies) specified and left unbuilt). The
recipient can then install that package from the repository later, which brings its full asset
libraries, and add its examples: its page in the Catalog lists the optional parts, whether or not
the package came from the repository.

**Installing an export on a device that has the plugin** installs only its items and the asset files
it lacks: each carried `build` part whose plugin version is in the store is skipped, as is the
carried init library of a package installed here, and a loose asset file already in the asset store
is not stored again. Signing an export stays optional and the exporter's choice (`ExportSigning`). An
export's ID and release are its item's or library's, with a release made from the export's time.

### Migration

Formats break freely before the first public release
([policy](../developer-guide.md#initial-development-compatibility-policy)), so there is no
dual reader. What happens to what exists:

- **Installed content on devices stays and keeps working.** The plugin store, the asset store,
  `AssetLibraries/`, `Libraries/` and `Types/` keep their layouts. Build digests are unchanged, so
  every Performance's lock still finds its build.
- **`packages.json` goes to version 2** at the first start of the new build: each version 1 record
  becomes a package with one part of its kind (a plugin record's plugins as build parts for this
  platform, an asset record as an `assets` part with the package's ID, a library record as a
  `library` part, required). The listing hash is marked unknown. Such a part is never "the same" as a new one,
  so the next update fetches it whole (chunks cannot be reused without a kept listing). The
  Catalog's Installed for a migrated record compares versions, since its manifest hash is from the
  old format.
- **The version 3 reader and writers are removed** in the step that lands version 4 (as version 2's
  was): `readPackage`'s version 3 path, the pieces list (`repository::pieces`, `unpackPiece`) and
  the version 3 output of `oscairn-sign`. A version 3 `.olib` no longer installs and says so ("an
  archive from an older Oscairn: export it again"). Exports made before must be made again.
- **The official repository is rebuilt.** The template's builder reads only version 4. Every package
  now published gets a version 4 release at a **new** version through the import, since a merged
  version never changes ([versions](0031-package-repository-and-distribution.md#versions-and-yanking))
  ([decision 3](#decided-by-the-owner-2026-12-06)). Releases that came as separate packages fold
  into their plugin's package: `org.oscairn.sampler.init` becomes the Sampler package's required
  `library` part, and its ID goes into the repository's `removed.json`. **Init libraries become
  required parts, and example content becomes optional parts:** a fork's Performances and Sounds
  beyond the init patch move from the init library into an optional `library` part. The index (version 2) lists only
  version 4 releases. The old blobs stay in the `blobs-<ab>` releases, harmless, until pruned.
- **Order:** the device reader, installer and tooling land together. Then the packages repository
  is rebuilt with each fork's new release, and the preinstalled snapshot is regenerated
  (`tools/preinstalled.txt` loses `org.oscairn.sampler.init`). Then a device build and an install on
  the FANTOM. A device on an older build refuses the new index, saying it needs an update.

### The organ's voicings, the first user

`oscairn/organ` ships its voicing models (`Voicings/*.json`, about 6 KB today: `hammond-b3`,
`hammond-c3`, `hammond-xk`, `setbfree`) as the asset library `org.oscairn.organ.voicings`
(`docs/models.md`, "Packaging"). Under this RFC its release is one package:

- four `build` parts (`linux-arm64`, `linux-x86_64`, `macos-arm64`, and `windows-x86_64` once the
  import has its row), each about 10 MB;
- one `assets` part, `org.oscairn.organ.voicings` at its own version, one pack;
- a required `library` part with its init Sound, when it has one (each engine's package is to carry
  an init patch), and an optional example library if the organ ships example Performances;
- a `licenses` part.

The plugin entry names `{"id": "org.oscairn.organ.voicings", "version": "1.0.0"}` in `assets`.
`tools/voicings-package.sh` stays for the user's own voicings (`org.oscairn.organ.user-voicings`, and
the firmware import of organ#3): a package with one `assets` part, made and installed on a desktop
or device, never published. **What it proves:** a voicings-only change ships as a new package
release in which the build parts are unchanged, so a device fetches a few kilobytes and reinstalls
nothing else. A package's `release` moves without its plugin's version for this
([decision 1](#decided-by-the-owner-2026-12-06)).

Since 2026-12-19 the voicings are to move from this `assets` part into `library` parts of items of the
type `org.oscairn.organ.voicing`, which the organ lists by type ([RFC 0052](0052-models-as-library-items.md));
the part roles above apply to them unchanged.

### Security and resource limits

A device enforces these, refusing the package with a reason:

| What | Limit |
| --- | --- |
| Manifest | 16 MiB (down from 64: file lists moved to listings), JSON depth 16 |
| Signature file | 4 KiB |
| Parts per package | 4,096 |
| Plugins per package | 1,024; build entries per part 64 |
| Listing | 64 MiB, 1,048,576 files, 64 MiB of names, paths at most 1,024 bytes |
| Listings per package | 64 MiB together, by the sizes in the manifest, before any is read |
| Pack | 64 MiB as stored, 65,536 entries, each entry at most its listed size |
| File | 64 GiB (4,096 chunks of 16 MiB) |
| Chunks per package | 262,144 |
| Package, installed | 256 GiB, and never more than the free space check allows |
| Dependencies | 256 per package, chains at most 16 deep, as now |

- **Path traversal:** every path is checked by the archive's rules before use, relative to its
  part's root. That root is chosen by the device from the kind, ID and version (for plugins,
  `pluginFolderName`), never from a path in the package. Blob names are 64 lowercase hex digits,
  checked before they become a file name.
- **Zip bombs:** a pack's entries are extracted only up to their listed sizes, and the listed sizes
  are bounded above. A compressed entry that would produce more is refused when the limit is reached.
- **Links, devices and special files** are refused in packs and folders, as now.
- **No code runs during an install.** Builds are scanned later, as now.
- **Hashes:** SHA-256 for everything. Ed25519 signatures, as now.

## Risks

- **Four implementations must agree:** the C++ reader, the Rust reader (#24), `oscairn-sign` and the
  Python tools (`build-index.py`, `import-release.py`, `manifest.py`). The pack, chunk and listing
  rules must give the same bytes in each. The shared corpus (step 1) is the guard, as #24's 97 cases
  were for version 3.
- **Blob counts on GitHub** grow with chunks and packs. Object storage comes sooner (RFC 0031's
  trigger: more blobs than 256 releases of 1,000 assets hold comfortably).
- **The download cache on a small device:** bounded to one package and cleared, but a large package
  briefly needs its in-flight blobs on top of what it installs.
- **Downloads while playing:** parallel fetching and hashing take CPU and Wi-Fi. They run on the
  job's threads only, never near audio, and a profile can lower the parallelism. Whether an
  instrument should pause downloads while a Performance plays is RFC 0027's to say.
- **Shared asset libraries add states:** an asset library kept by one package after another goes,
  or newer than a package carries. `packages.removal` must say why something stays.
- **A package version apart from its plugins' versions** ([decision 1](#decided-by-the-owner-2026-12-06))
  can confuse: the Catalog shows both.
- **Optional parts add a remembered choice** per package. An update must apply it, and the
  package's page must show which parts are in and let each be added or removed.
- **Archives are no longer browsable** with an unzip tool. Oscairn's contents dialog
  (`library.contents`) and `oscairn-sign verify` show what is inside.
- **The migration drops old archives** and needs every published package re-released before the
  new build is usable with the official repository.

## Ruled out

- **One zip per part.** Simpler, but a changed file anywhere changes the whole part. Shared samples
  are not deduplicated across parts or packages, and resuming loses per-file granularity.
- **Content-defined chunking** (such as FastCDC). It survives insertions, but its rolling hash and
  cut rule must be bit-identical in C++, Rust and Python. The large files here are samples and
  binaries that change whole or are appended to, which fixed chunks cover. Revisit if a measured
  update fetches far more than it changed.
- **A signature per part.** More signatures, no more trust: the manifest's one signature covers
  every part by hash.
- **The repository deriving parts or pieces.** The publisher's listings are signed, and a device
  needs nothing the repository made except the index's sizes.
- **Keeping separate packages tied by dependencies** (today's `org.oscairn.sampler` and
  `org.oscairn.sampler.init`). It means more submissions, signatures and records, and no single
  install.
- **Installing the known parts of a package with an unknown part kind.** It could leave a package
  installed without something it needs.

## Implementation plan

Each step is one reviewable pull request with its tests, and steps 2 to 5 land together
behind no flag (one correct behavior). Device-affecting steps need the Buildroot build before
merge.

1. **The format.** `docs/library-archive.md` rewritten as version 4: the manifest, listings, packs,
   chunks, the container and the limits. A corpus directory of small packages (valid ones and each
   refusal), with expected verdicts, used by every implementation's tests. `docs/plugin-porting.md`
   updated where it shows packaging.
2. **The host reader** (`core/package/rust/src/read.rs`): `read` reads a version 4
   container from a zip, a folder or a `repository::Source`. It checks the manifest, listings and
   blobs and stages parts into a folder. The version 3 path, `unpackPiece` and `repository::pieces`
   are removed. Tests: `core/package/rust/tests` and `core/control/rust/tests/archives.rs`,
   `item_types.rs` and `setlist_change.rs` against the corpus.
3. **The host installer** (`core/control/rust/src/session/packages_install.rs`): the install per part kind and
   in order, rollback across parts, shared asset libraries (signer, newer wins, holders), optional
   parts chosen, remembered, added and removed (`packages.install`'s `optional`, `packages.addPart`,
   `packages.removePart`), `recordPackage` and `packages.json` version 2 with its migration,
   `packageRemoval`. `library.contents` and `packages.installed` gain `parts` with their roles, and
   `packages.job` reports bytes done and total. `docs/control-protocol.md` updated. Tests: `core/control/rust/tests/archives.rs`, `packages_install.rs`,
   `packages_read.rs`.
4. **Downloads** (`core/control/rust/src/session/packages_fetch.rs`): the old `restore` replaced by the parallel fetcher with
   the download cache, resume, chunk assembly, reuse from the asset store and kept listings, and the
   new free space check. Tests: `control-repository` and `control-preinstall` (`repository.py` and `preinstall.py` in
   `core/control/tests`); the plan's cases were a blob cut short and resumed, parallel fetches, a tampered chunk and a
   dropped source.
5. **`oscairn-sign`** (`core/package/rust/src/bin/oscairn-sign.rs`): `package`, `verify`'s `part` lines, and
   the one-kind commands writing version 4.
6. **Rust:** #24's reader (`experiments/rust-package`) ported to version 4 before it becomes the
   reader. Its differential corpus is step 1's. The Rust Library app (`ui/src/library/install.rs`,
   `catalog.rs`) shows a package's parts, the optional parts' checkboxes (name, item count, size) on
   the install screen and the package's page, what an update downloads, and why an asset library
   stays.
7. **Repository tooling** (`tools/package-repository`): `build-index.py` reads version 4, checks parts
   and listings, stores blobs, writes the index's version 2 with `parts`, and builds ready-made
   archives from blobs. `test_build_index.py` and the template README are updated.
   `tools/preinstall-fetch.py` is updated.
8. **`oscairn/packages`:** the release schema's `assets`, `examples` and folded `init`, `import-release.py`,
   `sign.sh`, `README.md`. Then the rebuild with each fork's version 4 release, and `removed.json`
   for retired IDs.
9. **Engine release tooling:** `oscairn/organ`'s `tools/release` with the voicings as an `assets`
   part, then the VA, FM, Sampler, effects and arpeggiator forks.
10. **Exports:** `export_archive` in `core/control/rust/src/session/export.rs` writes version 4 with only what the items need and the
    source packages recorded. Tests: `core/control/rust/tests/archives.rs` (export, then install on a second home with
    and without the plugin).
11. **The cutover:** `tools/preinstalled.txt`, the macOS release snapshot, the device image, and an
    install, update and removal on the FANTOM.

## Decided by the owner 2026-12-06

The owner's answers to the eight questions of the first draft, all as recommended (#541):

1. **A package's release version moves independently of its plugin's version.** Unchanged parts keep
   their hash. A voicings-only update is a new package release whose build parts are unchanged. The
   import's rule that the tag's version equals the plugin's becomes: a plugin version's builds never
   change once published, whatever release carries them.
2. **Fixed 16 MiB chunks** ([chunks](#chunks)).
3. **The official repository migrates by re-releasing every package at new versions.** Merged
   versions stay unchanged ([migration](#migration)).
4. **Exports keep carrying only the asset files the items use, loose,** not whole asset libraries,
   a plugin's required ones included; the plugins' builds and init library do go ([exports](#exports)).
5. **A second publisher shipping the same asset library ID is refused**
   ([shared asset libraries](#install-rules-per-kind)).
6. **A package with an unknown part kind is refused whole** ([parts](#parts-and-their-kinds)).
7. **Shared asset libraries never downgrade on their own.**
8. **Old version 3 `.olib` files stop installing** (pre-release). There is no converter.

And an amendment of the same day: **part roles**, required and optional, with optional parts opt-in
on install, remembered for updates, added or removed later, and never in exports
([part roles](#part-roles), [exports](#exports), [migration](#migration)).

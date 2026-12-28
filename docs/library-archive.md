# Library archive format, version 3

Version 4, packages with several part types ([RFC 0050](rfcs/0050-packages-with-multiple-part-types.md)),
is the format in use: it is [below](#version-4), read and written by `core/package/rust`. Version 3, which most
of this document describes, is no longer read (#541); version 4 still refers to its rules.

A library, an exported Performance, Sound or setlist, or a plugin package is one archive file
([RFC 0021](rfcs/0021-sounds-performances-and-library.md#libraries)): a zip holding

| Entry | What it is |
| --- | --- |
| `library.json` | The manifest (below) |
| `library.sig` | Optional: the whole archive's signature, `{key, signature}` over `oscairn-archive-1\0` and the manifest's exact bytes ([signatures](#signatures)) |
| `Performances/<folder>/` | Each Performance as the library keeps it: `performance.json` ([format](performance-format.md)) and `nodes/` |
| `Sounds/<folder>/` | Each Sound the same way, `sound.json` and `nodes/` |
| `Setlists/<folder>/` | Each setlist, `setlist.json` ([format](setlist-format.md), [below](#setlists)) |
| `<type folder>/<folder>/` | Each item of any other [item type](rfcs/0023-item-types.md) the reading device knows, in its type's folder, as the library keeps it |
| `Assets/<first 16 hex digits of the SHA-256>/<file>` | Each sample file the items' plugins use, once; in an [asset package](#asset-packages), `Assets/<path>`, the library's files at their paths |
| `<type folder>/<id><extension>` | Each item of a type kept by a handler that the items use: with the sample pack types, `Items/org.oscairn.sample-types.sample/<id>.osp` and `Items/org.oscairn.sample-types.waveform/<id>.owf` ([samples and waveforms](#samples-and-waveforms)) |
| `Plugins/<format>/<id>@<version>/<platform>/<bundle>` | Each plugin build the items use ([RFC 0006](rfcs/0006-packages-and-portability.md)), a file or a bundle folder as installed; characters other than letters, digits, `.`, `-`, `@` and `_` in the ID and version are `_` |
| `Licenses/<file>` | Its license texts and notices ([license and source](#license-and-source)) |
| `Types/<package ID>/<file>.json` | A library's: each [item type](rfcs/0023-item-types.md#the-manifest) it declares, its ID under that package ID, or the type of an exported item a package declared; installed with it ([RFC 0023](rfcs/0023-item-types.md) step 3) |

No name in the archive may be both a file and a folder (`Assets/x` and `Assets/x/y`): the archive is refused. So is one with two names that differ only in case (`Assets/A` and `Assets/a`), on every platform, as a case-insensitive filesystem would unpack them as one file.

The manifest:

| Field | Meaning |
| --- | --- |
| `format`, `version` | Exactly `oscairn.library` and integer `3` |
| `id` | The library's ID: its folder's name when installed as a library, and what imported copies record as their `origin`; 1 to 64 letters, digits, `.`, `-` and `_`, the first one a letter or digit and the last not a `.` |
| `name` | Its name |
| `kind` | `library`, `performance` for an exported Performance, `sound` for an exported Sound, or another item type's kind for one exported item of that type (its ID and name are that item's), `plugin` for a [plugin package](#plugin-packages): plugin builds and no items, or `asset` for an [asset package](#asset-packages). Any other kind is refused |
| `assets` | An asset package's library: its `version` and `files` ([asset packages](#asset-packages)); `null` for every other kind |
| `dependencies` | `{"assets": [...]}`: the asset libraries a plugin package needs, each `{id, version}`, the least version; empty for every other kind. `packages`, beside it: the packages a library, Performance or Sound needs ([below](#package-dependencies)). Not built: no reader takes it yet |
| `license` | Its license, an SPDX expression (at most 256 bytes); empty when it names none. A plugin package names one |
| `source` | `null`, or where its source is: `{url, revision}`, an `https://` address and the exact commit or tag (at most 2048 and 128 bytes, no spaces or control characters) |
| `items` | Each item's `kind` (its [item type](rfcs/0023-item-types.md)'s: `performance`, `sound`, or another type's), `id` (as plain as the library's: an exported item's ID is its archive's), `name`, `path`, its folder in the archive, and `signatures` (optional) |
| `plugins` | Each plugin's `format`, `id`, `version`, `name` and `builds`: each build's `platform` (such as `macos-arm64` or `linux-arm64`), `path` in the archive, `sha256`, its digest as a [Performance's lock](performance-format.md) gives it, `signatures` (optional) and `estimate` (optional, [RFC 0025](rfcs/0025-resource-budgets.md#status): `{cpu,memory}`, its busiest block's share of the block's time, 0 to 64, and the bytes it holds, at most 1 TiB, as `oscairn-plugin-check` measures it on that platform; installing keeps it beside the build as `estimate.json`, and a device that has not measured the plugin counts it at this); and the publisher's claim ([RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md#the-publishers-claim)), both optional: `opensStateFrom`, the oldest version of the same format and ID whose saved state this version opens (it loads, the same audio and note ports, every parameter keeps its ID, value and meaning), and `soundChanges`, at most 1,000 bytes of plain text saying what may sound different from those versions (absent: the same sound). With a claim, the version and `opensStateFrom` are both one to four dot-separated numbers and `opensStateFrom` is not newer; `soundChanges` needs `opensStateFrom`. An archive breaking these is refused. Only `library.sig` signs the claim: an install keeps it only when the archive is signed whole by a key that also signed that plugin's builds in it and a build of it that is in the store after the install (a build already there from another signer is kept, and so is not this key's) |
| `files` | Every other entry's SHA-256, by its path |
| `pluginRepositories` | Optional: where the plugins its items use are published ([below](#where-plugins-are-published)). Not built: no reader takes it yet |

An export holds the Performance, the library Sound of each part that is still that Sound (the
part unedited since it was loaded or saved, and the library holding that revision), and with
**edited Sounds**, the Sound of each part edited since, as the library has it. Every sample their
plugins list goes in once, by its hash, whatever [asset library](#asset-packages) it came from: no
library's files are kept out; every sample and waveform of the sample pack types they list goes
in by its id, a waveform with the samples it names ([below](#samples-and-waveforms)). The license texts of each asset
library whose files go in go with them, under `Licenses/<library ID>/`. Each model item their
`dependencies.items` name ([RFC 0052](rfcs/0052-models-as-library-items.md#exports-and-imports))
goes in whole, under its type's folder, with its type under `Types/` and, when an installed library
holds it, that library's license texts under `Licenses/<library ID>/` (a library installed locked
keeps its package's license texts for this). The item is the one a load would pick: the same id and
hash, else the same hash, else the same id, which the export's notes name as changed; one with
none here is named as not here and the export goes on. Each plugin they use goes in with every build there is:
this device's from its `pathHint` while that build still has the document's locked digest (the exported
documents give each `pathHint` as the build's name alone), else
from the plugin store, and the store's builds for other platforms (installed from archives, or
added with `plugins.addBuild`). Only CLAP plugins go in: LV2 plugins are installed on each device (many need libraries
outside their bundles), so an LV2 plugin, like one not on this device, is left out, and
the export says which.

## Setlists

A setlist ([format](setlist-format.md)) goes in an archive as the library keeps it: its folder,
named anything ending in `.osetlist`, under `Setlists/`, holding `setlist.json`, and an entry in the
manifest's `items`:

```json
{"kind": "setlist", "id": "7d0c5e2a9b13f4c8", "name": "Friday", "path": "Setlists/Friday.osetlist", "signatures": []}
```

`id` is the one in the setlist's info block, `name` its name, `path` its folder. Every Performance a
slot names goes in the same archive, as an item of kind `performance` whose `id` is the slot's; a
reader refuses the archive otherwise. A slot for a Performance that cannot go in is written as a
placeholder: `id` empty, `name` the Performance's.

**A setlist exported** (`library.export`) is an archive of kind `setlist`, its ID and name the
setlist's, holding the setlist, each Performance its slots name (once, however many slots name it),
each of their parts' Sounds by the rule for an exported Performance, and every sample, plugin build
and license text they all need, as above. A slot whose Performance is no longer in the library goes
as a placeholder, and the export's notes say so. **A library exported** (`library.exportLibrary`) is
of kind `library`. Its own items are the user's own of every type but setlists, and the setlists
the exporter chose. With them goes everything they use, from any library, installed ones
included: the Performances the setlists name, each Performance's parts' Sounds by the rule for an
exported Performance, and every sample, plugin build and license text they all need, as above.
Only what they use goes, never the rest of the library it came from.

**Installed into the user's own storage**, each slot points at the copy of its Performance, made
by the same install or, when one is still as imported, the copy already there. **As a library**,
every ID is kept, so the slots need nothing. A setlist chosen alone (`items`) brings the
Performances it names. Two items with one ID are handled as for Performances.

**Written by hand**, an archive holding one setlist and the one Performance it names:

```text
library.json
Performances/Bass Split.oscairn/performance.json   (and its nodes/, as the library keeps it)
Setlists/Friday.osetlist/setlist.json
```

```json
{"format": "oscairn.library", "version": 3, "id": "friday-set", "name": "Friday set", "kind": "library",
 "license": "", "source": null,
 "items": [
  {"kind": "setlist", "id": "7d0c5e2a9b13f4c8", "name": "Friday", "path": "Setlists/Friday.osetlist", "signatures": []},
  {"kind": "performance", "id": "3f9c0a1b2d4e5f60", "name": "Bass Split", "path": "Performances/Bass Split.oscairn", "signatures": []}
 ],
 "plugins": [], "assets": null, "dependencies": {"assets": []},
 "files": {
  "Performances/Bass Split.oscairn/performance.json": "<SHA-256 of the file, 64 lowercase hex digits>",
  "Setlists/Friday.osetlist/setlist.json": "<SHA-256 of the file>"
 }}
```

`files` lists every file in the archive but `library.json` and `library.sig`, each by its SHA-256;
a file it does not list, or one that is not what it says, refuses the archive. Its slots may name
only `3f9c0a1b2d4e5f60`, or be placeholders or empty. With `kind` `setlist` instead, `id` and `name`
are the setlist's (`7d0c5e2a9b13f4c8`, `Friday`).

## Plugin packages

A plugin package carries plugins without Sounds or Performances: `kind` is `plugin`, `items`
is empty and `plugins` lists at least one plugin, each with its builds as in any archive, under
the same signature rules. Its ID and name are the package's, given to `oscairn-sign
plugin-package`:

```sh
oscairn-sign plugin-package --key author.key --license MIT Organ.olib clap com.example.organ 2.1.0 "Example Organ" \
    macos-arm64=build/mac/Organ.clap linux-arm64=build/linux/Organ.clap
```

It packs each build with the signatures in `<build>.sig` beside it, refusing one that is not
over that build, and with `--key` signs the whole archive. Installing one puts every build of
each of its plugins into the [plugin store](#the-plugin-store), whether or not anything uses
them yet, and adds no items: there is no choice of a locked library or the user's own storage.

**A bundle holding several plugins** (Oscairn's Splitters: Split and Join in
`oscairn-splitters.clap`) goes in once, at its first plugin's path, and every plugin it holds
is listed in `plugins` with a build at that same path, each with its own signatures. A
manifest listing one plugin (the same format, ID and version) twice is refused. Each plugin is
named with `--plugin <id> <name>`, and the bundle is signed for all of them at once
(`oscairn-sign build` takes the IDs comma-separated, and replaces that key's earlier signatures
in the `.sig`, so signing them one at a time would keep only the last):

```sh
oscairn-sign build author.key clap org.oscairn.split,org.oscairn.join 0.1.0 macos-arm64 oscairn-splitters.clap
oscairn-sign plugin-package --key author.key --license AGPL-3.0-or-later --license-file LICENSE \
    --source https://github.com/oscairn/oscairn v0.1.0 --plugin org.oscairn.split "Oscairn Split" \
    --plugin org.oscairn.join "Oscairn Join" Splitters.olib clap org.oscairn.splitters 0.1.0 \
    "Oscairn Splitters" macos-arm64=oscairn-splitters.clap
```

Each plugin keeps its own version, the package's unless named as `<id>@<version>`, to both
`build` and `--plugin` (setBfree's organ is 0.4.4 and its Leslie 0.2.1); the bundle still goes
in once, at its first plugin's path, and each plugin installs into its own store folder:

```sh
oscairn-sign build author.key clap org.oscairn.setbfree,org.oscairn.setbfree.leslie@0.2.1 0.4.4 macos-arm64 setBfree.clap
oscairn-sign plugin-package --key author.key ... --plugin org.oscairn.setbfree setBfree \
    --plugin org.oscairn.setbfree.leslie@0.2.1 "setBfree Leslie" setBfree.olib clap org.oscairn.setbfree 0.4.4 \
    setBfree macos-arm64=setBfree.clap
```

Installing it puts the bundle into the store under each plugin's own folder, so `plugins.list`
shows each and each can be removed alone. **Preset-discovery providers are not plugins:** a
provider in the bundle (setBfree's `org.oscairn.setbfree.programs` beside its organ and Leslie)
is neither listed nor signed. Each plugin's signature is over the bundle's digest, which covers
every byte of the provider too, and the host finds the provider by scanning the installed
bundle. A signature in `<build>.sig` over an ID that is not packed, such as a provider's, is
refused like one over another build.

**Libraries a build loads.** A plugin build must load nothing from outside the platform's system
libraries and its own bundle: a device has neither Homebrew nor the author's other libraries.
`oscairn-sign` reads each Mach-O (thin or fat) and ELF file in a build itself, with no `otool`
or `readelf`, so a macOS build is checked on Linux too:

- **macOS:** every `LC_LOAD_DYLIB`, `LC_LOAD_WEAK_DYLIB`, `LC_REEXPORT_DYLIB`,
  `LC_LAZY_LOAD_DYLIB` and `LC_LOAD_UPWARD_DYLIB` names a library under `/usr/lib/` or
  `/System/`, or one in the bundle through `@loader_path` or `@rpath` (an `@rpath` library is
  the system's when an rpath is a system folder), and every `LC_RPATH` is a system folder or
  under `@loader_path`. `@executable_path` is the host application's folder, never the plugin's
  bundle, so it is outside; so are `/opt/homebrew`, `/usr/local` and every other path.
- **Linux:** every `DT_NEEDED` is one of the libraries every Oscairn image carries, or a file in
  the bundle found through an `$ORIGIN` rpath, and every `DT_RPATH` and `DT_RUNPATH` entry starts
  with `$ORIGIN`. The libraries: glibc's (`libc.so.6`, `libm.so.6`, `libmvec.so.1`,
  `libdl.so.2`, `libpthread.so.0`, `librt.so.1`, `ld-linux-aarch64.so.1`,
  `ld-linux-x86-64.so.2`), GCC's
  (`libgcc_s.so.1`, `libstdc++.so.6`), `libasound.so.2` (the host does audio and MIDI, but JUCE
  plugins link ALSA through `juce_audio_devices` even when they never open a device), and the
  desktop's windowing and font libraries the image builds with it (`libX11.so.6`,
  `libXext.so.6`, `libXrandr.so.2`, `libXinerama.so.1`, `libXcursor.so.1`, `libXrender.so.1`,
  `libfreetype.so.6`, `libfontconfig.so.1`). Not `libGL`: the image has none. And no symbol
  version it needs (`DT_VERNEED`) is newer than every image has: up to `GLIBC_2.44` and
  `GLIBCXX_3.4.34`, and no `GLIBC_PRIVATE`
  ([the Linux allowlist](plugin-porting.md#the-linux-allowlist)). A sanitizer build of Oscairn
  (tests, never a release) also accepts its sanitizer's runtime (`libtsan.so`, `libasan.so`,
  `libubsan.so`, `liblsan.so`, `libclang_rt.*`) and the rpaths macOS adds to find it, since it
  links that runtime into every binary it makes; a normal build refuses them.
- A Mach-O or ELF file that does not parse is a problem too; other files (resources, scripts)
  are not checked, and Windows builds are not checked yet.

`oscairn-sign plugin-package` refuses such a build, listing each library, unless given
`--allow-outside-libraries`, which packs it and says what it packed anyway; `oscairn-sign
verify` lists each as an `outside` line, the package repository's checks refuse it, and
`oscairn-plugin-check` reports it.

Apps are packaged in version 4 ([below](#version-4)): an `app` part per platform, each the folder
its `app.json` is in, signed as [RFC 0006](rfcs/0006-packages-and-portability.md#signatures)
describes. The installer puts this device's build into the app store, and updates and removes it
as the [control protocol](control-protocol.md) says under "Apps in packages".

## Asset packages

An asset package carries an asset library ([RFC 0009](rfcs/0009-sound-assets-and-dependencies.md)):
files plugins read, such as a synth's factory patches and wavetables, and nothing else. `kind`
is `asset`, `items` and `plugins` are empty, its `id` is the library's ID, it names a `license`,
and the manifest's `assets` gives the library's `version` (a plain name, as an ID is) and each
file under `Assets/` by its `path` there, `sha256` and `size`:

```json
"assets": {"version": "1.9.0", "files": [{"path": "wavetables/basic.wt", "sha256": "<64 hex digits>", "size": 16384}]}
```

**Exports** ([RFC 0009](rfcs/0009-sound-assets-and-dependencies.md#where-files-live)): an export
made on a device carries the library's files it uses, whatever the library's license, with its
license texts. A package (plugin or asset) whose license names a `LicenseRef-` must carry its
text under `Licenses/`. An `assets.redistribute` member, which older tools wrote, is read and
ignored.

Every other kind has `"assets": null`. `oscairn-sign asset-package` packs every file in a
folder, hidden ones aside:

```sh
oscairn-sign asset-package --key author.key --license GPL-3.0-or-later --license-file NOTICE \
    --license-file AUTHORS Factory.olib org.oscairn.sampler.init 1.9.0 "Factory content" factory/
```

Installing one keeps each file once, by its SHA-256, in the asset store (`assets/store/<sha256>`
in the data folder), and builds a real folder of the library from it,
`AssetLibraries/<id>/<version>/<path>`: hard links to the stored files (a copy where a link
cannot be made), read-only, registered as the library `<id>` so references resolve by its ID and
path. Beside the version folder, `.terms` keeps its license and whether a plugin package brought
it (a line `license<TAB>1|0`; the flag is the line's last field, as older installs wrote a field
before it that is now ignored), and `.licenses/` its
license texts. Preset discovery crawls folders, so a library needs that tree. One version of a library is
installed at a time: a new one is built beside the old one, moved into place, and the old one
removed. A plugin finds the folder through `oscairn.assets`' `library_root`, from its preset
provider too ([plugin porting](plugin-porting.md)).

**Dependencies.** A plugin package names the asset libraries it needs, each by ID and the least
version, in `dependencies.assets` (every kind has `"dependencies": {"assets": [...]}`; only a
plugin package's may list any), packed with `oscairn-sign plugin-package --asset-dependency
<id> <version>`. Installed from a file, a plugin package whose library is missing, or older,
says so in its notes. Installed from a package repository, it brings the newest stable version of
each it lacks that is at least the one named, from the same repository, installed first; the
install fails when the repository has none. The plugin store keeps the libraries a plugin
package needs in `assets.tsv` (`id<TAB>version` lines) in each of its plugins' folders.

**Removal** ([RFC 0009](rfcs/0009-sound-assets-and-dependencies.md) step 4, from explicit roots):
an installed asset library is used by a library item (Sound or Performance) whose document
references it, by ID or by bytes it holds; by the open Performance; by a Performance saved with
`performance.save` outside the library (the engine keeps each such folder in `assets/roots.tsv`
with the references it had when saved, so one on a drive that is away still counts, until its
folder is gone from a folder that is there); or by a plugin package in the store that needs it.
`assets.uninstall` removes one only when nothing uses it, naming what does otherwise.
`assets.collect` removes each library a plugin package brought (not one installed by hand) that
nothing uses, and the stored files no library's tree links. Anything else on the device, such
as a copy of a Performance made by hand or an archive on a USB drive, cannot be seen, so a
library installed by hand is never collected.

## Samples and waveforms

Built 2026-11-14. Samples in [Oscairn Sample Packs](https://github.com/oscairn/samplepack)
(`.osp`, its `docs/format.md`) and waveforms (`.owf`, its `docs/waveform.md`) are items of two
[item types](rfcs/0023-item-types.md) kept by handlers: code in Oscairn, built on the samplepack
library, that verifies such an item, stores it and finds it. A type names its handler in its
manifest; the package `org.oscairn.sample-types` declares both (its manifests are in
`core/control/types/org.oscairn.sample-types/`, packed with `oscairn-sign library-package`), a
package of those two manifests and no code. The Sampler, any other plugin that plays these
samples and every sample content package name it in `dependencies.packages`
([below](#package-dependencies)); a device that has installed neither it nor an archive declaring
the types knows neither, and refuses their files naming the package. It is a few hundred bytes and
lets a fresh device accept sample content, so it is to be preinstalled once published
(`tools/preinstalled.txt` lists only published packages, so it is not there yet):

```json
{"format": "oscairn.type", "version": 1, "id": "org.oscairn.sample-types.sample", "name": "Sample", "plural": "Samples",
 "recognize": {"extensions": [".osp"]}, "storage": "content", "folder": "Items/org.oscairn.sample-types.sample", "identity": "content", "handler": "sample", "fields": []}
```

The waveform type is the same with `waveform`, `Waveforms`, `Items/org.oscairn.sample-types.waveform`, `.owf` and handler `waveform`.
A type not Oscairn's own keeps its items in `Items/<type id>`; only the built-in types keep
`Performances`, `Sounds` and `Setlists`. `Assets` holds an archive's loose files and is no type's.

- **Identity.** A sample's id is the SHA-256 the format defines over its decoded audio, a
  waveform's the one its format defines over its body: 64 lowercase hex digits, computed and
  checked only by the library. The host never parses audio.
- **In an archive.** Each is a file in its type's folder named by its id: a sample as a
  one-record pack, `Items/org.oscairn.sample-types.sample/<id>.osp`, the record copied byte for byte; a waveform as its file,
  `Items/org.oscairn.sample-types.waveform/<id>.owf`. They are listed in `files` and covered by the archive's signature like
  any file, the types' manifests under `Types/` beside them. Nothing else may be in such a folder.
  Their order in the archive is the order an install appends them in: an export writes each
  sound's together, in the order its plugins list them.
- **References.** A plugin lists `sample:<id>` or `waveform:<id>` in its asset dependencies,
  `library` empty and `sha256` the id (the digest of such a reference is its item's id by its
  kind's rule, not a file's hash). `oscairn.assets` resolves a waveform to its file once every
  sample it names is installed, and `resolve_sample` (draft 4) a sample to its pack and the
  record's offset, length and preload span. A Performance or Sound records these references as
  it records any other, and does not open while one is missing.
- **Exported.** An export carries every sample and waveform its sounds' plugins list, a
  waveform with each sample it names, and only those, whatever archive or package they came
  from.
- **Installed.** Before anything else of the archive, each waveform passes the library's check
  and its id recomputed is its file name's, and each sample file opens as a pack as it is (never
  recovered), holds one live record, which passes the library's full verification, and is named
  by its id; one that does not refuses the install, naming it, with nothing kept. Then each
  sample this device does not have is appended to the device's own packs in the archive's order
  and each waveform copied in; one already here is skipped.
- **On the device** (`assets/` in the data folder): the samples' records sit in packs of the
  device's own, `samples/pack-000001.osp` and on, each at most 1 GiB, appended to by the
  format's protocol and never rewritten; `waveforms/<id>.owf` one file each. The index of where
  each sample is lives in memory, 56 bytes a sample (5.6 MB for 100,000), rebuilt at each start
  from the packs' trailers; a pack whose last append was cut short is cut back to its last commit.
  A type kept by a handler is not forgotten while its store holds anything.

## License and source

A package carries its license texts and notices under `Licenses/` (`COPYING`, `NOTICE`,
`AUTHORS`...) and names its license and source in the manifest. A plugin package must name a
license. Object code under the GPL, LGPL or AGPL, any version, must go with its source or
directions to it next to it (their §6, and the AGPL's §13), so a plugin package whose license
expression names any of them is refused unless it gives its `source` and holds at least one
file under `Licenses/`:

```sh
oscairn-sign plugin-package --key author.key --license GPL-3.0-or-later --license-file COPYING \
    --license-file NOTICE --source https://github.com/example/organ v2.1.0 \
    Organ.olib clap com.example.organ 2.1.0 "Example Organ" linux-arm64=Organ.clap
```

A build, assets or library part of a version 4 package may name its own `license` and `source`. A
package whose plugins come from different repositories names each build part's source. A build part
that names neither takes the manifest's; an assets or library part's `source` is its own, else the
manifest's. An export copies each build part's license and source from the package its plugin came
from. It refuses a build part under the GPL, LGPL or AGPL that has no source (or whose builds name
two sources, which one part cannot name); a build under no copyleft license exports without a
source, so a local development build exports as it is. An export's copyleft build parts carry each
plugin's license texts in its licenses part, under the plugin's ID.

`library.contents` gives the license and source, and the desktop's install dialog shows them
under **License**, the source as a link. Installing a plugin package copies `Licenses/` into
each of its plugins' folders in the [plugin store](#the-plugin-store), beside the builds. A
package repository's release record repeats the archive's `source`, and its checks refuse a
record whose `source` or `license` is not the archive's.

## Where plugins are published

Specified 2026-11-11 ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#the-repository-hint)).
**Not built:** no reader takes it yet. Today's archive reader looks up only the manifest fields it
knows and passes over others (`core/package/rust/src/manifest.rs`), so an archive carrying it installs,
and nothing reads it.

`pluginRepositories` names, for each plugin the archive's items use, the package repository it is
published in, so a device that lacks the plugin can offer to install it from there. It is advice:
it adds no repository and installs nothing on its own, and a device asks before fetching anything
from the address. The same field, with the same shape, goes in a Performance and a Sound
([format](performance-format.md#where-plugins-are-published)); an export writes the union of its
items' entries, and an install keeps each item's own.

```json
"pluginRepositories": [
  {
    "format": "clap",
    "id": "com.example.organ",
    "repository": {
      "address": "https://packages.example.com",
      "key": "9f2c4e81a07b3d5566e1f0c2b8a94d37e6015cfa28b4d9e3a7c1f60b52d8e4a9"
    }
  }
]
```

| Field | Meaning |
| --- | --- |
| `pluginRepositories` | Absent, or a list of at most 4096 entries; at most one per `format` and `id` |
| `format` | `clap`, the only format repositories carry |
| `id` | The plugin's ID exactly as the items' nodes name it, at least 1 byte |
| `repository.address` | The repository's `https://` address, as `packages.repositories` lists it: at most 2048 bytes, the host in lowercase ASCII letters, digits, `.` and `-` (an internationalized name as `xn--`), an optional `:port`, then optional path segments; no user info, query, fragment, spaces or `/` at the end |
| `repository.key` | The repository's root key: 64 lowercase hex digits, the Ed25519 public key itself, as the repository's `repository.json` gives it in `rootKey`. Not the 16-digit fingerprint, which a device shows people and derives from it |

No version: the version is each node's. No name: a device names a repository by its signed root.
No package ID: the repository's index says which package holds the plugin. The pattern for the
address and key is in [performance.schema.json](performance.schema.json)'s `$defs`,
`PluginRepositories`, which this field shares.

Once built, a reader refuses the archive, as for any malformed field, when an entry is not this
shape, a plugin is named twice, or there are more than 4096.

### For converters

A converter writing libraries that use published, signed packages:

- Write `pluginRepositories` in `library.json`, one entry per plugin the items use that is
  published, with the format, ID, address and key above. Today's reader passes over it.
- Copy `key` from the repository's own `repository.json` (`rootKey`) after checking it against the
  key the repository's owner publishes, or from `packages.repositories` on a device that uses it.
- Do **not** write it in `performance.json` or `sound.json` yet. Those readers refuse a field they
  do not know (`core/control/rust/src/session/performance.rs`), so a version 13 Performance or
  version 8 Sound carrying it does not open. It goes there from Performance version 14 and Sound
  version 9, when built.
- Do not write an `http://` address, a folder path, a mirror or blob base instead of the
  repository's address, a `/` at the end, a fingerprint instead of the key, a name, a package ID
  or a version.
- Do not write entries for plugins the items do not use, or two for one plugin.
- Do not change a plugin's ID or version to match what is published: write those the saved state
  is from.
- Do not write a lock entry (`lock` in a document) for a build the converter has not hashed
  itself; write none rather than guess. A device compares a locked digest with the published
  build before installing it.

## Package dependencies

Specified 2026-11-11 ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#the-starter-library)),
for the starter library of Performances that comes with Oscairn and any library whose items use FM,
the VA or another published plugin; widened 2026-11-14 to every kind, so that a plugin package can
need a types package (the Sampler needs `org.oscairn.sample-types`), a sample package the types package,
and a Performance pack a sample package. **Built 2026-11-14:** reading, installing from a
repository, recording and removal, below (a dependency comes from the repository the install is from,
`repository` or not). **Built 2026-12-24:** a file's install fetches them too, by `repository` (#892). No format version
change: an older reader passes over it.

Any package, of any kind, names the packages it needs, plugin packages, asset libraries, libraries
and types packages alike, each by package ID and the least version:

```json
"dependencies": {
  "assets": [],
  "packages": [
    {"id": "org.oscairn.fm", "version": "0.4.8"},
    {"id": "org.oscairn.sampler.init", "version": "1.0.0",
     "repository": {"address": "https://packages.oscairn.org", "key": "6a7eceba0a34104fea44e99e8c904fc53f410b4ad7ee615bbb51bf6876630841"}}
  ]
}
```

| Field | Meaning |
| --- | --- |
| `packages` | Absent, or a list of at most 256 entries, one per `id`, not the package's own; any kind (a plugin package's asset libraries may stay in `assets`, which a device treats the same way) |
| `id` | The package's ID in its repository, as plain as a library's ID |
| `version` | The least version that works, as plain as an asset library's version. The items' own plugin versions stay in their documents; this says which package brings them |
| `maxVersion` | Optional, version 4 (#976): the newest version that works. With it, both it and `version` are `x.y.z` (three numbers, no leading zeros, no pre-release), `version` not past it. An install takes the newest the repository has within the two, and one installed past it does not count as present |
| `repository` | Optional: where the package is published, with the shape and rules of `pluginRepositories`' `repository` (an `https://` address and the root key). Absent: the repositories the device knows, in `packages.repositories`' order |

A reader refuses the archive, as for any malformed field, when an entry is not this shape, an ID is
named twice or is the package's own, or there are more than 256.

**Installing from a repository** (`packages.install`): before anything is installed, the device
finds every package the chosen one needs that it lacks (or has older than named), and what those
need in turn, depth first, in the same repository, each at its newest stable version this device
can install that is at least the one named. One the repository does not have, a cycle (named:
`a -> b -> a`) or a chain deeper than 16 refuses the install with nothing installed. Then each is
installed after the ones it needs, the chosen one last, and each recorded at its own version. An
item type one of them declares counts for those after it, before any is installed (#892). A
package recorded without a version (a library installed from a file, whose manifest has none)
counts as any version.

**Installed from a file** (`library.install` of a whole archive), a package brings the ones it needs
that the device lacks (or has older than named), found and checked as above and installed before it
(#892). Each comes from the repository its `repository` names when the device has that one on, and
from no other; else from the first repository that is on, in `packages.repositories`' order, that
has it. A repository the device does not know is never asked. Any that cannot come is left out with
what only it needs, and the archive installs all the same: its notes name each missing one and why
(the repository could not be read or lacks it, a cycle, a chain too deep). Code from an unknown source
keeps its package out, whatever the user said of the archive's own code. A choice of items or
programs fetches nothing: the archive does not say which of its packages an item needs. An entry in a folder of no item type this device knows is refused as
before, the refusal naming the packages the archive needs, which may declare that type.

**Removing one.** `packages.json` records what each installed package needs. A package another
installed package needs is not removed: `library.uninstall`, `assets.uninstall` and removing this
device's build of a plugin package's plugin (`plugins.remove`) refuse, naming the dependents, as an
asset library in use is refused today. Remove the dependents first. `packages.removal` says what
needs a package of any kind and which of its dependencies nothing else would use, and
`packages.uninstall` removes it, with those if asked ([control protocol](control-protocol.md)).

**Packing it.** `oscairn-sign plugin-package`, `asset-package` and `library-package` take
`--package-dependency <id> <least-version>`. `library-package` packs a tree into a library with no
items: the item types it declares and the files of types a handler keeps, with `--type` naming a
type manifest of the package it needs, for packing and checking only:

```sh
oscairn-sign library-package --key author.key --license MIT org.oscairn.sample-types.olib \
    org.oscairn.sample-types "Sample types" types-tree/   # Types/org.oscairn.sample-types/{sample,waveform}.json
oscairn-sign library-package --key author.key --license CC-BY-4.0 \
    --type core/control/types/org.oscairn.sample-types/sample.json \
    --package-dependency org.oscairn.sample-types 1.0.0 Piano.olib com.example.piano "Piano" piano/   # piano/Items/org.oscairn.sample-types.sample/<id>.osp
```

**Writing it** (not built). `library.export` writes one entry for each package recorded in `packages.json`
that holds a plugin the items use (by format, ID and version) or the asset library their documents
reference, at the version installed, with the repository it was recorded from when that is an
`https://` address. A plugin or library not installed from a package gets no entry; its plugin is
still named in the items, as now.

**Installing with it.** `library.contents` lists the entries, each with the version installed
here, if any (`packages.installed`; a plugin package at that version or later, an asset library at
that version or later). `library.install` of the whole archive brings what is missing (above); what
could not come opens as a stand-in until it is there. A package repository's index builder writes the entries
into the release's `requires.packages`, so the Catalog shows what a library needs before it is
installed and the Dependencies check covers it. In a preinstalled snapshot the starter library's
packages are in the same snapshot, and libraries are installed after the packages they need.

## Reading one

An archive is untrusted. Reading extracts it into a new folder of its own, refusing, and leaving
nothing behind:

- an entry outside `library.json`, `library.sig`, the folders of the item types the device knows
  (`Performances/`, `Sounds/`, `Assets/` and each other type's, [RFC 0023](rfcs/0023-item-types.md)),
  `Plugins/` and `Licenses/`, and an item of a type the device does not know;
- a plugin package naming no license, or under the GPL, LGPL or AGPL without its `source` or a
  file under `Licenses/`, and a `source` that is not an `https://` address and a revision;
- a plugin or asset package whose license names a `LicenseRef-` without a file under
  `Licenses/`;
- an asset package naming no license, with items or plugins, whose version is not plain, that
  lists no file, a file twice, one whose path is not safe or that is not under `Assets/`, or
  holds a file under `Assets/` it does not list; a file whose SHA-256 or size is not the one it
  lists; `assets` in any other kind; and asset dependencies anywhere but in a plugin package, or
  whose ID or version is not plain;
- a path that is absolute, climbs out (`..`), names a drive (`:`), uses a backslash, is hidden
  (a component starting with `.`), has a control character, or is longer than 1024 bytes; on Windows, also one with a
  component Windows takes for a device (`NUL`, `aux.wav`) or whose end it drops (a `.` or space);
- a link, or an entry twice;
- more than 1,048,576 entries or 64 MiB of their names, more than 8 GiB in all, an entry over 2 GiB or a manifest over
  64 MiB, as declared; and a
  file that extracts to another size than it declares;
- a manifest that is not version 3 (there is no reader for version 2), whose ID or an item's
  is not plain (as `id` above says), whose kind is not one above, a plugin package that lists an
  item or no plugin, or that names an item whose folder or document is not there, or
  whose document's ID is not the one listed, or a plugin build not under `Plugins/`, not there
  when it is for this device's platform (below), or for a platform other than `linux-arm64`,
  `linux-x86_64`, `macos-arm64`, `macos-x86_64` and `windows-x86_64`, or whose path is not a
  `.clap` bundle (the store finds builds by that extension), or a plugin whose format is not `clap`: an LV2 plugin runs
  inside the engine, not in a sandboxed worker, so it is installed on each device by hand;
- a file whose SHA-256 is not the one `files` lists, a file `files` does not list or one it
  lists that is not there (but under an absent build, below), and a plugin build whose digest is
  not its own;
- a signature that does not verify, at any level, or a malformed one;
- an item type under `Types/` that is not `Types/<package ID>/<file>.json` (at most 64 KiB), whose
  manifest does not read, whose ID is not under that package ID, that takes the folder or ID of
  Oscairn's own types or of another package's type on the device, or that two manifests declare;
  and one in a plugin or asset package. A type under another package's ID (an exported item's) is
  installed only where no type of that ID is: it never replaces the one its owner installed;
- a setlist that does not read as its [format](setlist-format.md) says, or one of whose slots names a
  Performance the archive does not list as an item of kind `performance` (a placeholder, with no
  ID, names none);
- in the folder of a type kept by a handler, anything but files named `<64 lowercase hex
  digits><the type's extension>`; and, when installing, such a file the handler refuses
  ([samples and waveforms](#samples-and-waveforms)).

**An archive made for one device** (decided 2026-11-12,
[RFC 0031](rfcs/0031-package-repository-and-distribution.md#ready-made-archives-per-platform)):
a build the manifest lists for **another** platform may be absent, and so may every file `files`
lists under its path. Such an archive keeps the release's manifest and `library.sig` unchanged,
listing every platform's builds, so its identity and signatures are the release's. A build for
the reading device's own platform that the manifest lists must be there and match, and a build
that is there must match whatever its platform: one half there (some of its files) is refused as
a file missing. An archive whose manifest lists no build for this device's platform installs its
items as before, its plugin said to have no build for this device. Installing reports nothing
about the absent builds and puts none in the store; `oscairn-sign verify` lists each as an
`absent <format> <id> <version> <platform>` line, and with `--platform` requires that platform's
builds. A package repository's submissions hold every build their manifest lists.

Reading only the manifest (an archive's contents, before installing) checks the archive's and
the builds' signatures, an absent build's too; items' signatures are checked when the archive is
extracted.

## Signatures

Every signature is optional, and what is signed is the publisher's choice
([RFC 0006](rfcs/0006-packages-and-portability.md#signatures)). Each is `{key, signature}`:
the signer's Ed25519 public key (64 hex digits) and the signature (128), over a message that
says what it signs:

| Where | Signs | Message |
| --- | --- | --- |
| `items[].signatures` | The item: a Sound or a Performance | `oscairn-item-1\0` and its content hash, the library's `hash` (its document without `info`, and its `nodes/` files) |
| `plugins[].builds[].signatures` | A plugin build, by its publisher | `oscairn-build-1\0` and the plugin's format, ID, version, the build's platform and digest, each followed by `\0` |
| `library.sig` | The whole archive | `oscairn-archive-1\0` and `library.json`'s exact bytes, which list every file's SHA-256 and every build's digest |

A key is shown by its ID, the first 16 hex digits of the SHA-256 of its 32 bytes. An export
signs its items, the whole archive, or both, only when the exporter asks, with a key of theirs
from the data folder's `Keys/`. A build's signatures travel with it: an export carries those in
`<bundle>.sig` beside the build it takes (a JSON list of `{key, signature}`, as
`oscairn-sign build` writes it), whether at the plugin's own path or in the store, leaving out
and noting any that is not over that build; an install, and `plugins.addBuild`, keep them in the
store the same way, beside the build. A signature that does not verify is refused like a wrong
hash. Who signed is reported; whether that is
trusted is the installing device's [trust store](rfcs/0006-packages-and-portability.md#signatures).

## As a folder

A package can also be an unpacked folder
([RFC 0031](rfcs/0031-package-repository-and-distribution.md#installing-in-little-space)): the
same tree as inside the zip, with `library.json` and every file it lists by hash. It is a second
form of this format, read by the same rules, except that hidden files a desktop adds are
skipped. Each file is copied into the install's folder in the data folder and hashed there, so
a drive that changes underneath is caught. An archive on a USB drive or a share is read in place,
never copied first. Before anything is written, the install checks that the data folder's file
system has room for every entry and the largest once more; what it unpacked is then moved into
place by renames, so an install needs room for the installed files plus one entry, not twice
that. A pulled drive or a bad hash leaves nothing behind.

## Installing one

- **As a library:** locked, in `Libraries/<id>/` in the data folder with its manifest. Items
  keep their IDs, every one in the library's folder, one another library has too included, so
  the library stays whole when that one is uninstalled (listed once, [below](#the-plugin-store)).
  Installing again copies only the items that are missing. Uninstalling removes
  the folder; deleting an item removes its folder, and installing again brings it back. An ID
  that differs from an installed library's only in letter case names the same folder on a
  case-insensitive file system (macOS's and Windows's by default), so there it is refused: two
  libraries never share a folder.
- **Into the user's own storage:** each item is copied into its type's folder (`Performances/`, `Sounds/`...) under a
  new ID and a new revision, its info's `origin` recording the archive's ID, the item's ID there
  and the copy's content hash. A Performance's parts that came from a Sound in the archive point
  at that Sound's copy. Installing again skips an item whose copy is still there with that hash;
  one edited or deleted since is copied again. An item the device already has, whatever brought
  it (an installed library, the user's own, a copy from another archive), is not added twice:
  one with the archive item's ID, or a copy imported from it, whose content hash is the archive
  item's once its references point at the items here is skipped, and what refers to it points at
  the one here. One with the same ID but other content is copied in as a new item beside it.
- **All of it or chosen items.**
- **Samples** go into the user's sample library (RFC 0009) by their hash either way, one the
  device already has (from another archive, an asset library or a repository) not stored again, so they stay
  when a library is uninstalled. A sample an item needs that is in neither the archive nor the
  device is reported. Samples and waveforms of the sample pack types go into the device's own
  packs and waveform folder ([above](#samples-and-waveforms)), verified first.
- **Plugins:** every build of each plugin the installed items use, or of each plugin in a
  plugin package, goes into the plugin store,
  each whole or not at all, so this device can pass the others on in its own exports (a desktop
  carrying a device's builds). A Performance whose plugin is not at its `pathHint` finds this
  device's build there. A build already there with the same digest is left; a different one is
  kept and reported; a plugin with no build for this device is reported.
- **Signatures** ([RFC 0006](rfcs/0006-packages-and-portability.md#signatures)): before anything
  is installed, each plugin build that would go into the store is judged against the device's
  trust store. One unsigned or signed by an unknown key refuses the install, listing them, until
  the user says yes (`acceptUnsignedCode`); one signed by a revoked key is never installed, and
  is noted. A plugin version already in the store is its signers' (RFC 0031): a build the
  archive would add beside it, for any platform (an export carries every platform's,
  so a build that cannot run here would still be passed on inside that package), must be signed
  by a key that signed a build installed here; another key's, or an unsigned one where those
  are signed, is not installed whatever the user said, and is noted naming the plugin, the
  platform and both signers. The rest of the archive installs and nothing in the store is
  replaced. Sounds, Performances and samples install whether signed or not.

## The plugin store

`Plugins/<format>/<id>@<version>/` in the data folder (characters other than letters, digits,
`.`, `-`, `@` and `_` made `_`) holds `plugin.json`, `{format, id, version, name, license}`, as the folder
name cannot say them exactly, with the publisher's claim when an install kept one
(`opensStateFrom`, `soundChanges` and `claimKey`, the public key that signed it; a later install
of the same version with a kept claim replaces it only under the same key, one without leaves it; a
claim whose key signed no build in the store is listed as none), `kept` when the musician marked the
version to keep (`plugins.keep`), and a folder per
platform with its build: `macos-arm64/Odin2.clap`.
The desktop's plugin scan looks in each plugin's folder for its own platform, so what an
archive installed is found there.
`plugins.list` shows each plugin with the library items that use it; removing one is refused
while the open Performance plays it, and what used it opens with a stand-in until it is back.

Two items with one ID are listed once, the user's own first: so a Performance exported and
installed as a library on the device it came from shows the original, not the locked copy.
Installed into the user's own storage (the default for an export) it is a new copy.

Not yet: a Sound from a locked library exported as that library's item, and grouped cleanup of plugins nothing uses (RFC 0006).

## Backups

A backup ([RFC 0038](rfcs/0038-diagnostics-backup-and-reset.md#backup-and-restore), `core/package/rust/src/backup/`) is a
folder in version 4's container form, `library.json` and `blobs/<first two digits>/<sha256>`, but no package: its manifest's
format is `oscairn.backup`, and no installer takes it.

```json
{"format": "oscairn.backup", "version": 1, "profile": "fantom-07", "platform": "linux-aarch64",
 "files": {"sha256": "...", "size": 1234},
 "packages": [{"id": "...", "name": "...", "version": "...", "repository": "..."}],
 "leftOut": ["..."], "secrets": {"sha256": "...", "size": 210}}
```

`files` names a blob of text, a line for each file in path order: its SHA-256, a space, its size, a space and its path. The
paths are those of the data folder, and no others are read:

| Path | What |
| --- | --- |
| `Performances/`, `Sounds/`, `Setlists/`, `Items/<type>/`, `recordings/` | The user's own items and takes, a folder each |
| `assets/user/`, `assets/samples/`, `assets/waveforms/` | The user's sample library, sample packs and waveforms |
| `AppData/<id>/`, `AppOwners/<id>` | Apps' data, and whose app it is |
| `themes/<id>/`, `Settings/<file>` | Themes, and the settings files by name, `trust.json` (the user's entries), `repositories.json` and `user.json` (favorites, recent, tags) among them |

**Not in it:** installed packages (listed under `packages`; code comes back only through an install, which checks who signed
it), caches, logs, links and hidden files. What was found and not taken is named in `leftOut`: folders used in place, and
files this version does not know.

**Secrets.** `secrets` is there only when a passphrase was given: a blob of `oscairn-secrets-1` and a NUL, Argon2id's memory
(KiB), passes and lanes (three little-endian 32-bit numbers: 65536, 3 and 4), a 16-byte salt and a 24-byte nonce, then the
signing keys sealed with XChaCha20-Poly1305, all before them authenticated too. A reader refuses costs over 262144, 10 and 16.
Everything else in a backup is readable by anyone who has it, unless all of it is encrypted.

**Encrypted.** When the user asks, the whole backup is encrypted. Its `library.json` then says only this:

```json
{"format": "oscairn.backup", "version": 1, "sealed": {"sha256": "...", "size": 1234}}
```

`sealed` is a blob in the form of `secrets`, whose contents are `{"key": "<64 hex digits>", "manifest": {...}}`: the backup's
own random 32-byte key, and the manifest above, which always has `secrets`. Every other blob is sealed with that key:

- Its name is the SHA-256 of the key, `name` and the 64 hex digits of its contents' SHA-256, so the same file has the same
  blob, a later backup writes only what changed, and no hash of the contents shows.
- Its own key is the SHA-256 of the key, `blob` and the same digits. Its contents are cut in chunks of 64 KiB (an empty file is
  one empty chunk), each sealed with XChaCha20-Poly1305, 16 bytes longer; the nonce is the chunk's number (64 bits,
  little-endian), a byte that is 1 for the last chunk, and zeros. A chunk moved, dropped or cut off is refused, and the opened
  contents must still have their size and SHA-256.

What still shows is how many blobs there are, their sizes and the files' dates. An encrypted backup is brought up to date only
encrypted and with its own passphrase, and keeps its key. One that was not encrypted becomes so, its plain blobs deleted; a
drive may keep traces of deleted files.

**Written** with the manifest last, replaced whole, so an earlier backup brought up to date stays whole until the new one is.
Only blobs it lacks are written, and those no longer named are removed.

**Read as untrusted:** the manifest is at most 1 MiB, the listing 64 MiB and 500,000 files, a settings file 4 MiB; a path not
in the table, one twice, a sample not in the folder its hash names, or any byte that differs from its hash refuses the whole
backup before anything changes.

**Restored** in two steps. `system.restore` checks everything and copies what is not here into `<data>/.restore`, whose
`ready.json`, written last, is what makes it a restore. The engine's next start moves it into place before it reads
anything, by renames that each take their file out of `.restore`, so a start cut short is finished by the next; the UI takes
its own settings and themes the same way before it draws. Nothing the user made is overwritten:

- An item, take or sample that is here the same is not copied. An item changed since comes back beside it as "NAME
  (restored)" with an ID of its own, and a take or a signing key beside the one of its name with a number.
- Settings, themes and app data that are here are replaced only when asked; those that fit one model (`audio.json`,
  `controllers.json`, `controller-profiles.json`, `measurements.json`, `top-bar.json`) only from the same device profile.
- Trusted keys, repositories, favorites and tags are added to the ones here; a key either side revoked stays revoked.
- Sample packs pass the sample store's full verification first; a damaged one is left out and logged.
- The packages the backup names that are not here are kept in `restored-packages.json` until each is installed or the user
  forgets them. Settings, Available, Restore packages installs them (`system.restorePackages`, `packages.install`): each only
  from the repository it came from, at the backup's version or, when that is no longer offered, the newest stable one.

## Version 4

The format of [RFC 0050](rfcs/0050-packages-with-multiple-part-types.md), read and written by
`core/package/rust` (the reader, `read.rs`; the writer, `write.rs`). The RFC says why; this says what.

**The container.** A `.olib` is a zip (the writer stores its entries; a reader takes deflated ones too), and a package folder is the same tree:

| Entry | What it is |
| --- | --- |
| `library.json` | The manifest, format `oscairn.package`, version 4 ([schema](package.schema.json)), at most 16 MiB, JSON nested at most 16 deep, no key twice |
| `library.sig` | Optional: `{key, signature}`, at most 4 KiB, over `oscairn-archive-1\0` and the manifest's exact bytes, as in version 3 |
| `blobs/<ab>/<sha256>` | Each part listing, pack, file blob and chunk, named by its SHA-256 (64 lowercase hex digits; `<ab>` its first two) |

A zip holding anything else, a folder or link entry, an entry twice, an encrypted entry or one with
a data descriptor is refused. A folder's hidden files are not the package's. Blobs not in the
container may come from a blob store (a folder of `<sha256>` files), as a repository's submission
may leave out what the repository holds.

**The manifest** names the package (`id`, `name`, `release`: its own version, apart from its
plugins'), its `license` and `source` as in version 3, `dependencies.packages` (each `{id, version,
maxVersion?, repository?}`), `requiresOscairn` (below), its `plugins` (each `{format, id, version, name}`, the RFC 0043 claim
`opensStateFrom` and `soundChanges` under version 3's rules, and `assets`, the asset libraries it
needs, each `{id, version}`), and its `parts`. Every part has `kind`, `role` (`required`, or
`optional` for a library part), `listing` (`{sha256, size}`, at most 64 MiB) and `installed` (the
bytes its files take, which must be the sum of its listing's sizes):

| Kind | Its own fields |
| --- | --- |
| `build` | `platform` (one of the five), `license?` and `source?` (its own, [below](#license-and-source)), `builds`: 1 to 64 entries, one per plugin the bundle holds, each `{format, id, version, path, sha256, signatures?, estimate?}`. `path` is the one `.clap` bundle at the part's root; `sha256` is its `bundleDigest`, which the reader computes from the listing and compares; each signature is over `oscairn-build-1\0` and the build's format, ID, version, platform and digest |
| `assets` | `id`, `version`, `name`, `license`, `source?` (its own, else the manifest's) |
| `library` | `id`, `version`, `name`, `license?` (its own, or none) and `source?` (its own, else the manifest's), `items`: each `{kind, id, name, path, signatures?}`, `path` being `<type folder>/<folder>` holding at least one of the part's files |
| `licenses` | none |
| `app` | `platform` (one of the five), `id`, `version` (plain, as part versions are), `name`, `sha256`, `signatures?`, `license?` and `source?` (its own, else the manifest's). One platform's build of an app ([RFC 0022](rfcs/0022-apps-and-requests.md#packaging)): the part's files are the app's folder, `app.json` at its root. `sha256` is the digest of the whole part as one folder (a folder bundle's `bundleDigest`: each file's path and SHA-256, one per line, in path order), which the reader computes from the listing and compares; each signature is over `oscairn-app-1\0` and the app's ID, version, platform and digest, each NUL-terminated (the platform signed as a plugin build's is: the digest says what the files are, not which platform they are for) |

**Oscairn versions** (#976): `requiresOscairn`, optional, is `{min, max?}`, each `x.y.z` (three
numbers of at most nine digits, no leading zeros, no pre-release or build), `max` not older than
`min`. Absent: any Oscairn. An install (`library.install`, `packages.install`, and each package
fetched as a dependency) is refused before anything is staged when this Oscairn is older than `min`
("requires Oscairn x.y.z or newer; update Oscairn first") or newer than `max` ("was made for Oscairn
up to x.y.z; this Oscairn is a.b.c"). `oscairn-sign` writes it with `--requires-oscairn
<min>[..<max>]`, and a dependency's `maxVersion` with `--package-dependency <id> <least>..<max>`.

A kind this reader does not know refuses the whole package, naming it. A
field the format does not define is refused, as is a missing one or one of the wrong type; numbers
that are sizes are whole numbers written as such.

Rules across the manifest: IDs, releases and part versions are plain (1 to 64 ASCII letters, digits,
`.`, `-` and `_`, starting with a letter or digit, not ending in `.`); plugin IDs (at most 256 bytes)
and versions (at most 128) hold no character of Unicode's Cc, Cf or White_Space (#505, #507); each
plugin appears once and has a build; each build names a plugin; a plugin has at most one build per
platform; one part per (kind, ID) for assets and library parts, one licenses part, one build part
per (platform, path); one app part per (app ID, platform), and one version per app; no two parts share a listing; package and part names at most 128 characters; at most 4,096
parts, 1,024 plugins, 256 package dependencies, 256 asset libraries per plugin, 256 GiB
installed and 64 MiB of part listings together (refused by their sizes here, before one is read). A package with build or app parts names its license, or each such part names its own. A
build or app part's `license` is its own, else the manifest's; an assets or library part's is its own (a library
part may name none). A part's `source` is its own, else the manifest's. A build under the GPL, LGPL
or AGPL, and an app, assets or library part under one of them, needs a source and a licenses part; a
`LicenseRef-` license needs a licenses part.

**A part listing**, format `oscairn.part`, version 1 ([schema](package-part.schema.json)): `files`,
1 to 1,048,576, each `{path, sha256, size}` with a path as version 3's archives allow (relative,
plain components, at most 1,024 bytes; no path twice, no two differing only in case, none both a
file and a folder; 64 MiB of names at most), and `packs`, each `{sha256, size}` of at most 64 MiB.
Each file travels one way:

- `pack`, an index into `packs`: the pack is a zip of exactly the files that name it (at most
  65,536), stored or deflated, no folders, links, encryption or data descriptors; each entry is
  extracted to its listed size and no more, and hashed. Every pack holds at least one file.
- `chunks`: the file is these blobs in order, 16,777,216 bytes each but the last. Only a file larger
  than one chunk is chunked, in exactly as many chunks as its size takes (at most 4,096).
- neither: the file is one blob, named by its SHA-256, at most one chunk long.

At most 262,144 chunks in a package. The writer's packing rule, which a reader does not check: a
file under 1 MiB goes in a pack, one pack per library item's folder and otherwise per top folder,
a new pack before 64 MiB; a file up to 16 MiB is one blob; a larger one is chunked. Packs are
stored zips of their files in path order dated 1980-01-01, so the same files make the same bytes.

**Reading.** The manifest and its signature first, then every listing the read needs (each checked
against the manifest's size and hash, and against its part: installed bytes, a build part's digest,
a library part's items, an app part's digest and its `app.json`), then every blob, each checked against its size and SHA-256 as it is read,
and the parts staged into a new folder, one folder per part named by its listing's hash. The build
and app parts of the reading device's platform and the optional parts chosen must be there; any other
build, app or optional part may be absent, but a part whose listing is there is read whole. Every other
part must be there. The first break refuses the package, and nothing staged is kept.

Not yet read by the Rust reader: each item type's own rules (the item's document in its folder, item
signatures over the content hash, setlists naming the Performances they hold, declared item types) and
the rule that a required library names no item only an optional one holds. The installer checks them on
each staged library part (`core/control/rust/src/session/packages_install.rs`) until they
come with the item types' port (RFC 0049 step 2).

**Installing.** The installer (`core/control/rust/src/session/packages_install.rs`) calls the reader for a
file (`library.install`) or a repository whose index is version 2 (`packages.install`), and installs
each part by its kind's rule: an `assets` part as an asset library (shared, the first signer's, never
downgraded), the build parts into the plugin store with the licenses part beside them, each `library`
part as a locked library, this device's `app` part into the app store (`Apps/<id>@<version>/<platform>/`). The rules, as clients see them, are in the
[control protocol](control-protocol.md) under "Packages with parts".

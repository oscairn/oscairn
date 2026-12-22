# RFC 0009: Sound assets and dependencies

Status: done, frozen (2026-11-25). Steps 1–2 implemented 2026-10-30, steps 3–4 2026-11-09 (see [Implementation status](#implementation-status)). This is the concrete asset contract that [RFC 0006](0006-packages-and-portability.md)
leaves as "the planned host asset API" and "assets must be declared by the plugin".

## Progress

Checked when built and tested; the sections below say how.

- [x] 1. Store index, library manifest, registered folders, `resolve` and `import` ([status](#implementation-status))
- [x] 2. `oscairn.assets` and `oscairn.asset-dependencies`, used by the Legacy Sampler; preflight with a missing-asset report
- [x] 3. LV2 path mapping onto the store; `create` for user-library files
      ([status](#implementation-status): `lv2-state-contract`, `prepared-instances`; the "first
      use" named in the build order, Yamaha user waveform conversion, is RFC 0008's and not built)
- [x] 4. Libraries as RFC 0006 packages, with export and garbage collection
      (export and garbage collection 2026-11-09, export restriction removed 2026-11-13:
      `control-archives` devices R and Q, `control-repository`; see
      [status](#implementation-status))
      (built 2026-11-07: asset packages, kind `asset`, packed by `oscairn-sign asset-package`,
      each file by path, SHA-256 and size; installed into the asset store by hash with a
      read-only tree of hard links at `AssetLibraries/<id>/<version>/`, registered under the
      library's ID, one version at a time, replaced atomically; plugin packages naming the asset
      libraries they need (`dependencies.assets`), reported when missing from a file and fetched
      from a repository; the package repository's checks requiring them; `control-archives`,
      `control-repository`, `package-repository-index`)

## Outcome

A sound depends on plugins, as today, and also on **files those plugins read**: samples,
waveforms, impulse responses, tunings, models. Every plugin declares and resolves those
files the same way. A Performance lists them as dependencies, never copies them into its
own folder, and opens only when all of them are present with the expected content. A
library used by many sounds or many plugins is stored once.

## Terms

| Term | Meaning |
| --- | --- |
| **Asset** | One immutable file, identified by the SHA-256 of its bytes. Never edited in place. |
| **Library** | A named, versioned collection of assets with a manifest: ID, version, title, authors, license/attribution, and each file's path, size and hash. A library is a kind of RFC 0006 package. |
| **Asset reference** | `{library, version, path, sha256}`. The path is relative to the library root. Stored in plugin state and in the Performance manifest. Never an absolute path. |
| **Sound** | A plugin identity plus its state plus the asset references that state uses. |
| **Dependencies of a Performance** | Its plugins plus the union of its sounds' asset references. |

Asset identity is the file's bytes; library identity is provenance. Two libraries that ship
identical bytes share storage but keep separate manifests, licenses and authorship.

## Where files live

Nothing is copied into a Performance. Files come from one of three places, all managed by
the host, not by any plugin:

1. **Installed libraries** in the RFC 0006 shared store: downloaded packs, factory content,
   libraries brought along by an imported Performance. Each byte-identical file is stored once.
2. **Registered folders**: a folder the musician already has, such as a downloaded piano,
   added like a plugin folder and referenced in place without copying. The host indexes it
   into a library manifest (hashes computed once, at registration). Moving or deleting the
   folder makes it a missing dependency, the same as uninstalling a plugin.
3. **The user library**: new files created by sounds (recordings, resampled audio, edited
   wavetables, converted Yamaha user waveforms) or single files imported on their own.
   Edits create a new asset; the old one remains while anything references it.

Export writes a package containing each required library's files once, whatever its license
(RFC 0006): there is no restriction on export, so a musician can move their sounds to another
instrument or share them. Each library's license and attribution files travel with its files.

## Files used by several plugins

Assets belong to the host and are not tied to any plugin. Our Legacy Sampler, sfizz, a drum
machine and a granular plugin can all reference the same library, and its files are on
disk once. Which plugins can use a file is a plugin capability (accepted media types and
patch formats), not something the library records.

Disk is shared; memory is not automatically shared. Each plugin decodes into its own
memory unless a later host service hands out shared, read-only decoded buffers. Today the
Legacy Sampler shares decoded audio only between its own contexts.

Plugin-specific derived data, such as decoded PCM, wavetable mipmaps, compiled patches or
neural-model caches, is a disposable cache keyed by asset hash plus plugin ID and version.
It is never an asset, never exported, and can always be rebuilt.

## Plugin contract

Two new Oscairn extensions, alongside `oscairn.sound-contexts`:

- **Host extension `oscairn.assets`**, called by the plugin on its main thread:
  - `resolve(reference) → local path`: a verified, readable file path, or failure with a reason.
  - `import(path) → reference`: register a file the musician picked into a registered
    folder or the user library.
  - `create(bytes or temporary file) → reference`: store a new file the plugin produced.
- **Plugin extension `oscairn.asset-dependencies`**: list the asset references used by a
  prepared context or by the whole state, so the host can write the manifest, check
  availability before loading, package exports and keep referenced files from being collected.
  Draft 2 (2026-11-01) marks a reference optional: one the plugin can do without, as
  [RFC 0032](0032-arpeggiator.md)'s arpeggiator embeds its phrases so a deleted phrase leaves its
  Sounds playing. Missing, an optional reference does not stop the load: the plugin loads, its
  resolve fails, and the session reports a notice (`session.status`'s `notices`); a required one
  still refuses the Performance. The manifest keeps the flag (`optional: true`); the host accepts
  draft 1, every reference required. `control-parts` checks a Performance loading with an
  optional reference missing and refused with a required one missing.

Plugin state stores asset references only. Preparation receives references, not a
directory: `prepare(patch, base reference)` replaces draft 3's `directory`, and relative
paths in the patch resolve within that library.

Other plugin formats use the same store:

- **LV2:** the host's `LV2_State_Map_Path`/`Make_Path` map abstract paths to library
  references, so existing LV2 plugins participate without changes (the adapter already
  collects mapped paths today).
- **CLAP `resource-directory` draft:** an adapter for third-party CLAP plugins that
  implement it. The shared directory is a store view; files they collect become user-library assets.
- **Ordinary CLAP state:** opaque. The host cannot discover its files, so the sound is
  marked "dependencies undeclared" and export follows RFC 0006's rules for unknown assets.

## Loading and verification

Before building a graph, the host resolves every asset reference of every sound. If any
are missing or changed, nothing is replaced. The report names the sound, library and files
(for example, "Piano: Salamander Grand Piano V3 not installed (641 files)"). Later, RFC 0006
unavailable-node placeholders can open the rest of the Performance.

Hashing a multi-gigabyte library on every load is too slow, so:
- the host hashes at install, registration or creation time and keeps an index of
  (path, size, modification time) → SHA-256;
- loading checks the index and re-hashes only files whose size or time changed;
- a full verification is an explicit maintenance operation.

## Which plugins provide or need files

| Kind | Files | Shared across plugins? |
| --- | --- | --- |
| Samplers, ROMplers, drum machines | WAV/FLAC samples, SFZ, SF2/SF3, Hydrogen kits, DecentSampler | Yes: SFZ/WAV libraries play in several samplers |
| Workstation conversion (MODX M) | User waveforms, arpeggios, curves, microtunings, motion sequences | Yamaha already stores these as shared library items that Performances reference |
| Wavetable synths | `.wav`/`.wt` wavetables | Often (Surge XT, Vital-style tables) |
| Convolution reverbs, cabinet simulators | Impulse responses | Yes: IR packs are used by many convolvers |
| Amp/neural models | `.nam`, AIDA-X models, RAVE/neural audio models | Yes: several hosts load the same model files |
| Tuning | Scala `.scl`/`.kbm`, MTS-ESP | Yes: one tuning for every instrument in a Performance |
| Phrase and arpeggio players | MIDI files, grooves, pattern libraries | Often |
| Granular synths, loopers | Audio files and recordings | Sometimes |
| Script/patch hosts | Faust, Pure Data, Lua, JSFX sources | Rarely |

## Patch file extensions

The extension says which player can open the file:

- **`.sfz`**: a patch that uses only standard SFZ opcodes, including everything in the
  current `oscairn-sfz-baseline-0` profile. Other SFZ players can open it, and it stays
  `.sfz` on export.
- **`.osfz`**: a patch that requires at least one Oscairn extension (RFC 0008 step 4).
  Ordinary SFZ players silently ignore unknown opcodes, so a distinct extension keeps them
  from playing such a patch wrongly. Exporting to plain SFZ is a deliberate, reported
  conversion, never a rename.

Neither file contains library IDs or absolute paths: `sample=` stays relative to the
library root, and the binding to a library lives in the sound's asset references. A
`.sfz` file therefore remains a valid SFZ file inside its library.

## Changes to what exists

- **Legacy Sampler snapshot:** today it stores an absolute directory and a 64-bit FNV hash of the
  decoded audio. Replace these with asset references (SHA-256 of file bytes). Keep the
  in-memory FNV hash only for deduplicating decoded audio within one instance.
- **`prepare`:** `directory` becomes a base asset reference.
- **Desktop import:** importing a `.wav`/`.sfz` file registers its folder (or adds the file to
  the user library) before preparing.
- **Performance manifest:** gains `dependencies.assets` (library ID, version and referenced
  files per node). The format version changes, and development saves are recreated
  rather than migrated.

## Build order

1. Store index, library manifest and registered folders; hashing with an index; host-side
   `resolve`/`import` behind the control API.
2. The `oscairn.assets` and `oscairn.asset-dependencies` extensions, used by the Legacy Sampler;
   manifest dependency list; transactional preflight with a precise missing-asset report.
3. LV2 path mapping onto the store; `create` for user-library files (first use: Yamaha
   user waveform conversion).
4. Export and import of libraries as RFC 0006 packages, and garbage collection from explicit
   roots.

## Decisions on identity, overlap and memory

Decided by Jacob, 2026-10-29.

**Registered folders get a generated ID and a content fingerprint.** The fingerprint is a
hash over the folder's file hashes. When a Performance needs a library whose ID is not
present, the host looks for a registered or installed library with the referenced file
hashes and offers it as a match, which the musician confirms. The same piano registered
separately on two devices therefore resolves, without guessing from names. A name or
version found in the folder is used only for display.

**References resolve by content hash first.** Any library holding a file with the referenced
SHA-256 satisfies the reference; the library ID and path are provenance, used in reports
and for licensing and export. The same bytes may appear in several libraries, for example
the user library and a registered folder. Single-file import copies into the user library,
so later cleaning up the original folder cannot break a sound. A registered folder is used
in place and never moved or deleted by Oscairn.

**No shared decoded-audio service for now.** Disk storage is shared; each plugin decodes into
its own memory, and the Legacy Sampler shares decoded audio only between its own contexts.
Streaming large libraries (RFC 0008 step 3) reduces memory per plugin more than sharing
would, and a cross-plugin service would face differing sample formats, cross-plugin
lifetime tracking, worker-process isolation, and plugins that would not use it. Revisit
only if a measured Performance on target hardware runs out of memory because different
plugins load the same library.

## Implementation status

Steps 1 and 2 are implemented and tested (`assets`, `sampler`, `desktop-sound-picker`):

- [`oscairn::assets::Store`](../../core/plugin-host/include/oscairn/assets.h) keeps
  `libraries.tsv` (ID, fingerprint, path, name) and one `index/<id>.tsv` per library (size,
  modification time, SHA-256, path) under the data directory given in the
  [control protocol](../developing/host/control-protocol.md#sound-assets). Registering hashes every regular
  file once (at most 200,000; links skipped). Lookups re-hash only changed files, check paths
  stay inside the library (no `..`, links or escapes), then fall back to identical content in
  any library. Registry changes re-read the file under an exclusive `flock`, so engines in
  several processes keep each other's registrations; indexes are caches and may be rebuilt.
- Single-file imports go to the `user` library as `<first 16 hex digits of SHA-256>/<name>`.
- The host extension `oscairn.assets/draft-1` and plugin extension
  `oscairn.asset-dependencies/draft-2` (draft 1 still accepted) are in [`oscairn-clap/assets.h`](../../core/clap-ext/include/oscairn-clap/assets.h);
  `oscairn.sound-contexts/draft-4` passes the patch's base reference. The Oscairn Legacy Sampler
  uses both and no longer reads directories itself.
- `oscairn.assets/draft-2` (2026-11-07) adds `library_root(owner, library_id, min_version,
  path, capacity)`: an installed asset library's read-only folder, `AssetLibraries/<id>/<version>/`,
  when a version at least `min_version` is installed. Preset discovery crawls folders and a
  provider's `init` gets an indexer, not a `clap_host`, so Oscairn's indexer answers
  `oscairn.assets` too, with `resolve` null and `library_root` working: a fork such as Oscairn
  Analog declares its factory patches' library (`org.oscairn.analog-factory`) as a location.
  The host answers draft 1 with the same table. `control-archives` installs an asset library
  of presets and sees the fixture provider's location from `library_root` indexed. A plugin in
  a worker asks the engine's store over the worker connection (as `resolve` and `create` do);
  `worker-host` checks the fixture gets the same answers in a worker as in the engine, for an
  installed library, a missing one and one older than asked for.
- Control: `assets.register`, `assets.import`, `assets.libraries`, and `sounds.prepare` with
  `library`/`directory`. The desktop picker copies an imported WAV into the user library and
  registers an imported SFZ's folder.
- Performances record `libraries` and per-node `assets`, and check every reference before any
  plugin loads ([format](../developing/formats/performance-format.md#snapshot-rules)). A test reopens a saved
  Performance in a fresh store: it is refused, naming the library, until the folder is
  registered under a new ID, and then plays identically.

Step 3 (2026-11-09):

- **`create`:** `oscairn.assets/draft-3` adds `create(host, file, ref, message, capacity)`, and
  `AssetResolver::create` behind it (`assets::Store::create`, and a request from a plugin worker to
  the engine): a file already in a registered or installed library is referenced where it is, any
  other copied into the user library. `prepared-instances` has the CLAP fixture keep a file it
  made: its saved state names `user/<hash>/made.wav`, and the Performance opens with the made
  file deleted.
  A file to copy is refused over 512 MiB, or when the copy would leave the user library's disk
  under 256 MiB free; a plugin worker may name only a plain file (no link, folder or FIFO) in the
  temporary folder, which is always copied, never referenced in place: the engine opens it once,
  checks what it opened, and hashes and copies through that one descriptor
  (`AssetResolver::createOpened`), refusing it when it changes while read (2026-12-14).
- **LV2:** with a store, `state:mapPath`'s `abstract_path` turns each file the state names into an
  asset reference through `create`, stored under the abstract name
  `oscairn-assets/<first 16 hex digits>/<file name>` and listed in `assets.tsv` beside `state.ttl`;
  `absolute_path` resolves those names through the store. The node reports them as its asset
  dependencies (a pooled instrument the union of its instances'), so a Performance records and
  checks them. `lv2-state-contract` (an `OSCAIRN_LV2=ON` build) saves the fixture's file preset:
  the state holds no copy and no path, the file is in the user library, a fresh instance loads
  it through the store, one without a store is refused, a file in a registered folder is
  referenced in place, and a state whose file the store no longer has is refused.

Step 4 (finished 2026-11-09), beyond the asset packages built 2026-11-07:

- **Export:** no restriction. An export carries every asset file it uses, whatever library it
  came from and whatever that library's license, and the license and attribution texts of each
  library whose files go in (a `LicenseRef-` package, the publisher's own terms, must carry its
  text). The device keeps each installed library's license and license texts beside its tree.
  An earlier `assets.redistribute` mark that kept a library's files out of exports was removed
  on 2026-11-13; a package that still carries it installs, the mark ignored. `control-archives`
  device R: a `LicenseRef-` package without its text is refused, a vendor package with the old
  mark installs, a library's `.terms` in its old form (with a redistribute field) reads, a Sound
  using a CC-BY and that vendor library exports with both files and both libraries' license
  texts, a device with neither library installs it and resolves both references, and an archive
  missing a sample installs saying which.
- **Garbage collection from explicit roots:** library items, the open Performance, Performances
  saved outside the library (`performance.save` records each folder with its references, so a
  drive that is away keeps its pins until the folder is gone from a folder that is there) and
  plugin packages in the store (each keeps the libraries it needs). A library is used by a
  reference to its ID or to bytes it holds. `assets.uninstall` refuses a used library, naming
  what uses it; `assets.collect` removes the libraries a plugin package brought that nothing uses
  (one installed by hand stays), and stored files no tree links. `control-archives` device Q,
  with the Legacy Sampler playing a library: a preview names only the unused dependency; a library
  used by a Sound, by the open Performance and a saved one, by the saved one alone (with its drive
  renamed away too) and by a plugin package is kept; with the Performance deleted and the plugin
  removed they are collected with their stored files; what a Sound uses still resolves; one
  installed by hand goes only when uninstalled. `control-repository`: a library a repository
  install brought is kept while its plugin package is installed and collected once it is removed.
- **What an export carries:** the library files its items use, each once by its hash, with the
  library's license texts, not the whole library as an asset package; installed elsewhere, they go
  into the user library and the references resolve by their bytes. A whole library exported
  (decided 2026-11-13) carries the same for everything its own items use, from any library,
  installed ones included: the Sounds its Performances' parts are, the Performances its setlists
  name, and their files with each library's license texts. Installed where a file or an item is
  already (from another archive, an asset library or a repository), it is not added twice: files
  by their hash, items by their ID and content hash ([format](../developing/formats/library-archive.md#installing-one)).
  `control-archives` device S: a Performance using a Sound from an installed library, which plays
  a sample from an installed asset library, exports with both and the asset library's license
  texts; an empty device resolves everything, and one with both libraries adds only the
  Performance and stores no file again.

Not done: a desktop screen for managing libraries (Used by, the grouped cleanup prompt), roots
the engine cannot see (a Performance copied by hand, an archive on a drive), and fingerprint matching of whole libraries; files
resolve individually by content, which already covers a folder registered again elsewhere.
Registration runs on the engine's control thread and blocks other control requests while a
large folder is hashed.

Items by id (2026-11-14): samples in Oscairn Sample Packs and waveforms, items of
[RFC 0023](0023-item-types.md) types kept by handlers rather than files
([library archive](../developing/formats/library-archive.md#samples-and-waveforms)):

- **The reference rule changes for them.** A reference may name an item by its id instead of a
  file: `path` `sample:<id>` or `waveform:<id>`, `library` empty, and `sha256` the id. The digest
  of such a reference is its item's id by its kind's rule (the samplepack library's sample id over
  the decoded audio, its waveform id over the waveform's body), not the SHA-256 of a file; an empty
  `sha256` is filled in with the id, another is refused. Content identity, the first decision
  above, still holds: two archives' copies of one sample are one sample.
- **Storage changes for them.** A sample is not kept as a file in the store: its record is copied
  byte for byte into the device's own multi-record packs (`assets/samples/`), appended to, never
  rewritten, and found through an index in memory; a waveform is `assets/waveforms/<id>.owf`.
  Records are fully verified once, at install, by the library.
- **`oscairn.assets/draft-4`** adds `resolve_sample(host, ref, path, capacity, location, message,
  capacity)`: the pack's path and the record's offset, length and preload span, valid while the
  plugin holds the sound prepared. `resolve` answers a waveform reference with its file once every
  sample it names is installed. A plugin in a worker asks the engine, as for `resolve`.
  `control-sample-packs-engine` and `-worker` (a test instrument resolving and decoding samples in
  each process), `sample-store`.
- Not done: cleanup of samples and waveforms nothing references (the references are recorded as
  any other's, in documents and `assets/roots.tsv`, so the explicit roots of step 4 can find them),
  compaction of the packs, and the identity guard (a pack's size and time kept to skip
  re-verification); a sample's rate, channels and length are not checked against what a sound
  expects (format I-1), as references do not record them.

## Ruled out

- Copying assets into each Performance: too much storage.
- Absolute or plugin-private paths in saved state.
- Identity by file name or path alone: an edited file must not reuse stale data.
- CLAP `resource-directory` as the primary mechanism: it is per-instance and copy-based.
  It is kept only as an adapter for plugins that implement it.

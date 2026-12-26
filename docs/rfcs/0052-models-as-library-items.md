# RFC 0052: Models as library items

Status: proposed, 2026-12-19, from the owner's decisions of that day on #775 ([below](#decided-by-the-owner-2026-12-19));
amended the same day for [the host's model picker](#the-hosts-model-picker), and again so the picker opens to
any item type the plugin's package depends on ([decision 6](#decided-by-the-owner-2026-12-19)); built but for
slice 12. Tracker: #775.
Builds on item types ([RFC 0023](0023-item-types.md)), sound assets and the `oscairn.assets` extension
([RFC 0009](0009-sound-assets-and-dependencies.md)), the library and its files
([RFC 0021](0021-sounds-performances-and-library.md)), moving sounds to newer plugin versions
([RFC 0043](0043-moving-sounds-to-newer-plugin-versions.md)), packages with parts
([RFC 0050](0050-packages-with-multiple-part-types.md)) and the two control layers
([RFC 0049](0049-control-layer-in-rust.md)).

**Why a new RFC, not a section of RFC 0023.** RFC 0023 says what an item type is, and every step it
names but the DJ types is built. This change touches the Performance and Sound files, the
`oscairn.assets` extension, exports, the repository index and version moves as much as item types.
RFC 0023 keeps its rules; this RFC adds a kind of type that plugins read, and only says what
changes elsewhere.

## Progress

Checked when built and tested. Each slice is one pull request with its tests, in both control layers
where it touches them, and a test that is shown to fail with the code broken. **Bounded** marks a slice
a local model can take with this text as its brief; **judgment** marks one that needs a Claude agent.

- [x] 1. **Listing by type** (bounded). The library index keeps each managed item's document `version`
      and its content hash (as `info.hash` is computed), for every type. `assets.items`
      ([below](#the-assetsitems-request)) in both layers, its order, filter and caps. A transcript,
      `core/control/tests/transcripts/items.txt`, over a test type: no items, one, two with the same id
      and other hashes, a version above `maxVersion`, more than the cap, a type not known. A package
      whose required `library` part holds only `Types/` installs and its type is known (a corpus case;
      whether today's readers accept such a part is not checked, and they change if they refuse it). Docs:
      `docs/control-protocol.md`.
- [x] 2. **`oscairn.assets/draft-5`** (judgment: ABI and threads). The header's struct and two members
      ([below](#the-list-call-in-oscairnassets)), `tools/check-clap-ext.py`, the vendored
      `oscairn-clap-sys` bindings and `core/clap-host/rust/src/bindings.rs` regenerated, the
      pass-through in `core/clap-host/rust/src/host.rs` (NULL in the indexer's table,
      `discovery.rs`), the worker's forwarding (`core/engine/rust/src/worker/mod.rs`), and the
      embedder tables of both layers answering from slice 1's code. `core/clap-host/tests/Fixture.cpp`
      gains a call from the main thread and one from `process()`, and a test compares every field the
      fixture reads with `assets.items`, in process and in a worker; the call from `process()` returns
      0. Docs: `docs/plugin-porting.md`.
- [x] 3. **`dependencies.items`** (bounded). Performance version 14 and Sound version 9
      ([below](#dependenciesitems-in-performance-and-sound-files)): written at every save from the
      nodes' item references, refused when it differs from them on read, in both layers' readers and
      writers, `docs/performance.schema.json`, `docs/performance-format.md`, recorded vectors made again.
- [x] 4. **The load rule and its report** (bounded). The four steps of
      [hash mismatch](#which-item-a-state-gets) run at a Performance load, a Sound load and an import, in
      both layers, each `changed` or `missing` result a `session.status` notice in the words given.
      Extends `items.txt` or a transcript of its own: same id and hash, same hash and another id, same
      id and another hash, nothing.
- [x] 5. **Export collectors** (judgment: the largest piece, two layers' archive code). Exports carry
      the model items their Performances and Sounds name, with their types and licenses
      ([below](#exports-and-imports)); an install of such an archive lists what it lacks as
      `missingItems`. Built in
      `core/control/rust/src/session/export.rs` and `assets.rs` (and in the C++ `performance.cpp` and
      `library.cpp`, until RFC 0049's step 5 deleted them). Tests: `core/control/rust/tests/archives.rs` (export, then
      install on a second home with and without the model), `docs/library-archive.md`.
- [x] 6. **Catalog lookup by hash** (judgment for the index; the request is bounded). The index's
      library parts gain `typed` ([below](#the-catalog-lookup-by-hash)), written and checked by
      the template's `build-index.py` (`tools/package-repository/test_build_index_v4.py`); `packages.findItem` in both
      layers, in a transcript against a folder repository.
- [x] 7. **Version moves report model changes** (bounded). `versions.job`'s items gain `models`, and an
      item whose models differ is `changed` ([below](#version-moves)). Tests: `control-version-moves` and the
      Rust move tests, with a fixture plugin whose state names a model.
- [x] 8. **Removal warnings** (bounded). `packages.removal`, `packages.removePart` and `library.delete`
      name the saved Performances and Sounds whose `dependencies.items` an item they remove satisfies
      ([below](#removing-a-model)). Tests in `control-package` and the Rust package tests.

- [x] 9. **`oscairn.item-choice/draft-1`** (judgment: ABI and threads). The plugin extension
      ([below](#how-the-plugin-receives-the-choice)) in `assets.h`, `tools/check-clap-ext.py`, the bindings
      regenerated, the host's call and the worker's forwarding. `core/clap-host/tests/Fixture.cpp` implements
      it with two pickers of one type, one with a mode filter, and the one-slot mailboxes; a test calls
      `set_item` and `get_item` while the fixture processes, in process and in a worker, and checks a later
      block plays the new model, the fixture plays its built-in in a mode its item does not fit from that
      block on, nothing is allocated in `process()`
      (`core/clap-host/tests/AllocationGuard.h`), a refusal changes nothing and returns its message, and NULL gives the
      built-in. Docs: `docs/plugin-porting.md`.
- [x] 10. **`assets.chosen`, `assets.choose`, `itemChoices` and `library.query`'s `maxVersion` and
      `fits`** (judgment: the mode rule's threads and the file format). Both layers, the choice an edit with
      its undo and redo ([below](#both-control-layers)), `itemChoices` in Performance version 14 and Sound
      version 9 with slice 3, in a transcript `core/control/tests/transcripts/item-picker.txt`: the
      built-in chosen, an item chosen, two pickers of one type, a refusal, undo and redo, undo after the item
      was removed, a picker not in the layout, an item above `maxVersion`, a mode change that does not fit
      (the built-in), a change back (the mode's model restored), a mode change from a scene, and a save,
      export and reload that keeps the map. `versions.move` of a fixture version that drops a picker. Docs:
      `docs/control-protocol.md`. Needs slices 1 and 9.
- [x] 11. **The `item-picker` element and its check** (bounded). `docs/layout-file.schema.json`,
      `core/layout/rust` (`oscairn_layout`), `docs/layout-file.md`, the shared cases in `files.txt` and
      `layout_docs.py`; `oscairn-plugin-check`'s package type rule, its extension check and its `set_item`
      call ([below](#what-the-layout-check-refuses)), with a refused-package case for each.
- [ ] 12. **The device's picker** (judgment: UI and the frame budget). The element and the Library's pick
      view opened for a type in the Rust UI ([below](#the-devices-picker)): the built-in choice pinned first, makers,
      tags and search, dial, knobs, Enter and Back, a loading row, the changed and missing marks; a UI test
      that walks it by buttons alone, and the frame time on the FANTOM at Part Edit's pane with 1000 items,
      measured under 33 ms. Needs slices 10 and 11.
      Built. Measured on the FANTOM-07 on 2026-12-22 with 1000 items, not under 33 ms: 33-37 ms median
      and 45-48 ms at the 90th percentile per walked step, more while chords play. Part Edit also refuses a
      640 by 340 layout on that screen, so the effects' pickers are not reached there yet.

- [x] 13. **Model-package importer and index** (judgment: the release schema and the import's rules; in
      `oscairn/packages`). A manifest and schema for a package whose library part holds items; item
      validation by type rules; no builds and no plugin-check; one release per package by tag prefix
      and one manifest per release; the index accepting several packages of one source repository.
      Tests: an import of a model package beside a plugin package of the same repository.
- [x] 14. **The readers accept dormant items** (judgment: hostile input, both layers). The C++ `Package4.cpp` (deleted in RFC 0049's step 5) and
      the Rust reader accept a library part file of a type not installed, under the size, count and
      path limits ([above](#model-packages)); `modelsFor` read and checked as a well formed ID. Corpus
      cases: an unknown type within limits, and each limit exceeded.
- [x] 15. **Install-time warning and link** (bounded). The approval shows the not-installed warning
      with the link when a trusted repository has the plugin's package; the install is never refused or
      extended for it. Both layers, the C++ `packages.cpp` and the Rust package code.
- [x] 16. **Activation when the type arrives** (judgment: library index and read-only state). Dormant items
      are listed grayed and read-only, absent from pickers, and work with no reinstall once the
      declaring package is installed; removing that package makes them dormant again.
      Built; the grayed rows are the Library's "Inactive items" tab (`ui/src/tests/library_list.rs`).
- [x] 17. **Install order tests** (bounded). In `control-package` and the Rust package tests: model
      package first then the plugin's, the plugin's first, the model package alone, and the plugin's
      removed after both.

The plugin side is not in this list: the organ (oscairn/organ#37) and the rotary (oscairn/effects#38)
declare their types, ship their models as library parts, put an `item-picker` in their layouts, implement
`set_item` and `get_item`, list with draft 5 only in their own windows and save
`{picker, type, id, sha256}` per picker in their state.
Once the organ reads its voicings by type, its `library_root` lookup of `org.oscairn.organ.voicings` and that asset library go, in the same release.

## Problem

The organ's voicings, the rotary's models and next each effect's models are data a plugin reads.
Today the organ finds its voicings by asking for one asset library by ID (`library_root`, draft 2), so
a model works only if a particular package installed it. A product built on Oscairn that ships only a
plugin's own model, a maker's models from the Catalog, a user's own, and exports that carry the models
they use all need the plugin to find its models by **what they are**, not by who installed them.

## Outcome

A plugin's models are library items of an item type the plugin's package declares. The library indexes
them wherever they came from. The plugin lists them by type through `oscairn.assets`, a saved state
names one by type, id and content hash, Performances and Sounds record the ones they use, exports carry
them, and an import missing one can find it in the Catalog by its hash. Every plugin also has a
built-in model, compiled in, named **Oscairn**: it needs no package and plays when a model is missing.

## Model types

A model type is an ordinary RFC 0023 type, **managed**, identified by `id`, declared in a `library`
part's `Types/` like any other ([decision 1](#decided-by-the-owner-2026-12-19)). Plugin and asset
packages still declare none; models never ship in `assets` parts.

**Naming.** RFC 0023 already requires a type's ID to be under the ID of the package that declares it
(`org.oscairn.sample-types.sample`, `.waveform`). For a version 4 package that is the package's `id`.
A model type's ID is `<package ID>.<kind>`, where `<kind>` is one lowercase word (letters, digits and
`-`) naming one model in the singular; for an effect's models it is `<effect>-model`. Its document
`format` is the type ID, its folder suffix `.o` plus the kind, its folder the plural in capitals.
The suffix is a dot and a lowercase word of at most 16 characters, dot included: both readers (the C++ one is deleted since) refuse
any other (`t.suffix.len() < 2 || t.suffix.len() > 16` in `core/control/rust/src/files/item_types.rs`,
`t.suffix.size() < 2 || t.suffix.size() > 16` in the C++ `item_types.cpp`), so a kind is at
most 14 characters. The first two:

| Type ID | Declared by | `recognize` | `folder` |
| --- | --- | --- | --- |
| `org.oscairn.organ.voicing` | `org.oscairn.organ` | folder `.ovoicing`, document `voicing.json`, format `org.oscairn.organ.voicing` | `Voicings` |
| `org.oscairn.effects.rotary-model` | `org.oscairn.effects` | folder `.orotary-model`, document `model.json`, format `org.oscairn.effects.rotary-model` | `RotaryModels` |

The rotary ships in `org.oscairn.effects`. The effects' other kinds, with their suffixes and lengths:
`reverb-model` (`.oreverb-model`, 14), `delay-model` (`.odelay-model`, 13), `eq-model` (`.oeq-model`,
10), `dynamics-model` (`.odynamics-model`, 16), `chorus-model` (`.ochorus-model`, 14), `tremolo-model`
(`.otremolo-model`, 15), `amp-model` (`.oamp-model`, 11) and `rotary-model` (`.orotary-model`, 14),
each type `org.oscairn.effects.<kind>`.

**Items are folders.** A model is a managed item: a folder holding its document with an info block,
`Voicings/<name>.ovoicing/voicing.json`, never a flat `.json` file. The plugin's own models folder beside
the plugin file, which it reads on a host without draft 5, holds items in the same layout. There is no
reading of flat files: formats break freely before the first public release, and today's `Voicings/*.json`
move into folders with this change.
A model type never uses the `oscairn.` prefix, so its kind is its whole ID and never one of Oscairn's.

**The type lives in a required part.** The plugin's package declares the type in a required `library`
part (`Types/org.oscairn.organ/voicing.json`), so the type is known with every model part off. That part
may hold only `Types/`, with no items: a plugin with no init Sounds need not invent any, and neither the
organ nor the effects has an init library part today. It may also be the init library, when there is one. The
models themselves ship in `library` parts (`org.oscairn.organ.voicings-hammond`), required or optional
as the publisher chooses under RFC 0050's part roles, which this RFC does not change. A model package
from another publisher declares no type and relates to the plugin's package by `modelsFor`
([below](#model-packages)), not by `dependencies.packages`; an export carries the type as RFC 0023
step 3 already does, read-only until the owner's package is installed. Read-only items are still
listed and still play.

**Versioning.** The type's manifest leaves out `recognize.version`, so the library indexes items of
every document version; each model document carries its own `version`, which counts up when its
format changes. The plugin passes the highest version it reads when it lists, and sees no item it
cannot read. The type ID never changes for a new format; only a different kind of thing gets a new
type. A plugin version's RFC 0043 claim (`opensStateFrom`) covers states that name models as it covers
any other state.

**Identity and hash.** An item's `id` is its info block's, made by its publisher or at the user's first
save, as for any managed item. Its **sha256** is computed by the host the way a Performance's
`info.hash` is: the document without its info block, then each other file in the item's folder by path
with its own SHA-256, in path order. The host never takes a hash a file claims. Names, tags and
revisions are not contents.

## Model packages

Decided by the owner 2026-12-20 (#785). A maker's models ship as their own package (for example
`org.oscairn.organ.hammond`, `org.oscairn.effects.yamaha`), not inside the plugin's package.

**Several packages from one repository.**

- Each package has its own release configuration with its own `TAG_PREFIX`: `v1.2.0` for the plugin
  package, `hammond-v1.0.0` for the model package.
- A release carries exactly one manifest. The import is given the repository and the tag and reads
  that release's manifest, so two packages from one repository never share a release or an
  `oscairn-release.json`.
- The package index accepts several packages whose source is the same repository.
- For a model package the importer accepts: a `library` part holding items of a type the package does
  not declare; each item validated by the rules of its type (the type's own check, as the plugin's
  release runs it); no build parts; and no plugin-check, which has nothing to check. The type is not
  required to be known at import: the item's folder is checked against the type's rules in the
  package that declares it when that package is in the index, and a type no indexed package declares
  is refused at import.

**The relation is soft.** The manifest names the plugin's package in `modelsFor` (a package ID, with
an optional least version). It is not a `dependencies.packages` entry, so installing a model package
never fetches the plugin's package and is never refused for lacking it.

- At install, when the plugin's package is not installed, the approval shows a short warning that the
  plugin is not installed, with a link to its package when a trusted repository has it.
- The items install anyway and stay **dormant**: read-only and of an unknown type, as RFC 0023's
  orphaned-type items are. When the package declaring the type is installed later, they work with no
  reinstall; the order of the two installs does not matter.
- So both readers (the C++ `Package4.cpp` and the Rust reader) accepted a library part file in a folder of a type
  not installed yet. Limits that still apply to such an item: the part's total size and file count as
  for any part, the item count per part, the path rules (no `..`, absolute path, backslash, duplicate
  or reserved name, depth), and the size of each file. An item whose document does not parse, or whose
  folder holds a file outside those limits, is refused as now. Input stays hostile: the unknown type
  buys no trust and no code runs for it.
- **Dormant items in the UI.** Recommended: the Library lists them grayed, with the warning ("needs
  the plugin, not installed"), read-only, and deletable with their package, so a user sees what the
  install brought and why it is silent; pickers do not list them, since a picker is bound to a type
  and a dormant item has none yet. Hiding them from the Library too was considered and left out: an
  installed package whose items are nowhere would look like a failed install.
  The owner may choose otherwise.

## Which item a state gets

A plugin's state names a model as `{type, id, sha256}`. Among the installed items of that type, in list
order ([below](#the-list-call-in-oscairnassets)), the state gets
([decision 3](#decided-by-the-owner-2026-12-19)):

1. the first with that id and that sha256;
2. else the first with that sha256, whatever its id: the same contents, so nothing is reported;
3. else the first with that id: it plays, and the change is **reported**;
4. else none: the built-in choice plays (for models, Oscairn; for a waveform picker, its `none`), and the item is **reported missing**.

A state never falls back to the built-in model while step 3 finds an item. The plugin applies these
steps to what the list call gives it; the host applies the same steps to the Performance's or Sound's
`dependencies.items` at a load or an import and reports in `session.status`'s `notices`, so the report
does not depend on the plugin:

- `<part>: <plugin>'s <type name> '<item name>' has changed since this was saved; the installed one plays`
- `<part>: <plugin>'s <type name> '<id>' is not installed; Oscairn plays`

`resolve` (draft 1) answers an item reference by its document's path only at steps 1 and 2: a given
hash must match, as for any reference.

## The list call in `oscairn.assets`

`oscairn.assets/draft-5` adds two trailing members, as each draft has; a host answers drafts 1 to 4
with the same table. A plugin on a host without draft 5 gets NULL and uses its own models folder beside
the plugin file, as today.

```c
/* Draft 5: the installed library items of a type (docs/rfcs/0052-models-as-library-items.md). Main
 * thread only. item_count takes a snapshot of the items of `type` (an item type's ID, at most 128
 * bytes) whose document version is at most max_version (0: any), ordered by name, then id, then
 * sha256, then library, bytewise; it returns how many it holds, at most OSCAIRN_ITEMS_MAX, and
 * replaces this instance's (this clap_host_t's) earlier snapshot. item_get copies entry `index` of the latest
 * snapshot into item and returns true; false when index is past its end or there is none. Called on
 * any other thread, item_count returns 0 and item_get false, doing nothing. An unknown or malformed
 * type gives 0. Paths are read-only and stay valid while the item is installed. From an indexer,
 * item_count and item_get are NULL. */
static const char OSCAIRN_EXT_ASSETS[] = "oscairn.assets/draft-5";
static const char OSCAIRN_EXT_ASSETS_DRAFT_4[] = "oscairn.assets/draft-4";
#define OSCAIRN_ITEMS_MAX 1024
typedef struct oscairn_item {
    char type[129];    /* the type's ID, as asked */
    char id[65];       /* the item's info id, at most 64 bytes */
    char name[257];    /* its info name, UTF-8, at most 256 bytes, no control characters */
    char sha256[65];   /* its contents' SHA-256 as the host computed it, 64 lowercase hex digits */
    char library[65];  /* the installed library holding it; empty: the user's own storage */
    char path[1024];   /* its document's absolute path, read-only */
    uint32_t version;  /* its document's version */
} oscairn_item_t;
typedef struct oscairn_host_assets {
    /* ... draft 1 to 4 members as they are ... */
    uint32_t (CLAP_ABI *item_count)(const clap_host_t*, const char* type, uint32_t max_version); /* draft 5 */
    bool (CLAP_ABI *item_get)(const clap_host_t*, uint32_t index, oscairn_item_t* item);          /* draft 5 */
} oscairn_host_assets_t;
```

- **Threads.** The host knows its main thread and checks it before anything else; a refused call takes
  no lock and allocates nothing. State loads run on the main thread, so a plugin lists while it loads a
  state and when it opens its chooser, never from `process()` or `activate()`.
- **Limits.** At most 1024 items per snapshot (the first 1024 in order; a count of exactly
  `OSCAIRN_ITEMS_MAX` may mean more), strings as the struct bounds them, documents within the library's
  4 MiB bound. An item whose name, id or path does not fit is left out, never cut short.
- **One snapshot per instance.** The snapshot belongs to the `clap_host_t` the call is given, so each
  plugin instance has its own: two instances listing on the main thread, interleaved, never overwrite
  each other's. It is freed when the instance is destroyed.
- **A snapshot, not a live list.** An install between two lists changes the next snapshot, never the one
  the plugin is reading. The host pushes nothing; the plugin lists again when it opens its chooser.
- **Workers.** A plugin in a worker process gets the same answers: each `item_count` is one exchange with
  the engine, as `resolve` and `library_root` are forwarded, and the worker's host keeps the snapshot for
  that instance, so `item_get` is answered there.
- **Hostile input.** Unsigned and user-made models are listed like any other; the plugin's reader
  refuses malformed documents, as the organ's and rotary's do.

A plugin's own chooser (its window, on a host without the picker) shows Oscairn first, then the listed
items. On Oscairn the host draws the chooser ([below](#the-hosts-model-picker)).

## The `assets.items` request

Answered in each control layer by the same code as the list call, so one transcript covers both layers
and the fixture plugin's reads can be compared field by field with it. Permission `library`, like the
other `assets.*` requests.

| Method | Parameters | Result |
| --- | --- | --- |
| `assets.items` | `type` (an item type's ID), optional `maxVersion` (0 or absent: any) | `items`: each `{type, id, name, sha256, library, path, version}`, in the call's order and under its caps; `truncated`: true when more matched than the 1024 returned. A type not known is `-32602` |

```json
{"jsonrpc":"2.0","id":7,"method":"assets.items","params":{"type":"org.oscairn.organ.voicing","maxVersion":1}}
{"jsonrpc":"2.0","id":7,"result":{"items":[{"type":"org.oscairn.organ.voicing","id":"6f1c…","name":"Hammond B3",
 "sha256":"9a0e…","library":"org.oscairn.organ.voicings-hammond","path":"/…/Voicings/Hammond B3.ovoicing/voicing.json",
 "version":1}],"truncated":false}}
```

## The host's model picker

Amended 2026-12-19 ([decision 5](#decided-by-the-owner-2026-12-19)): the host draws the model chooser,
not the plugin. A layout element bound to a model type
([RFC 0051](0051-layout-widgets-and-tabs.md#the-item-picker-element)) shows the chosen model; pressing it
opens the host's picker (for a type of another kind, such as waveforms, the same picker, with its own `none` name), filled from the library with the browsing the Library gives
`oscairn.pick.<type>` (search, makers, tags, the user's own), **Oscairn** first. The host hands the
choice to the plugin on the main thread; the plugin stores `{type, id, sha256}` in its state and reads
the file the host resolved. Why: one picker for every plugin, no listing code in each plugin, and no
Model parameter whose list of values changes at run time, which CLAP handles poorly (a parameter's
steps and value texts are fixed between rescans, and automation stores a number, not an item).

The list call of draft 5 stays: a host without the picker (a DAW, another CLAP host) and the plugin's
own window list through it, and a host without draft 5 still gets the plugin's own models folder.

### The layout element

```json
{ "element": "item-picker", "id": "reverb", "type": "org.oscairn.effects.reverb-model", "label": "Model",
  "maxVersion": 1, "filter": { "field": "mode", "param": 12 },
  "place": { "x": 0, "y": 0, "w": 3, "h": 1 } }
```

- `id` (required): the picker's ID, 1 to 32 bytes of lowercase letters, digits and `-`, unique among the
  `item-picker` elements of the plugin's layouts (all its pages and placements; in a bundle of several
  plugins, per plugin). A plugin may have several pickers of one type (an amp and a second amp, a dual
  effect's two halves); everything below is keyed by the picker's ID, not its type.
- `type`: an item type that the plugin's package declares, or that a package it depends on declares
  ([below](#what-the-layout-check-refuses)). Model types are the first case; waveforms
  (`org.oscairn.sample-types.waveform`), samples and impulse responses are examples of the second.
- `none` (optional string, 1 to 32 bytes, default `Oscairn`): the name of the built-in choice, shown first in
  the list and on the closed element when `set_item` was given NULL. A model picker keeps `Oscairn`
  ([decision 4](#decided-by-the-owner-2026-12-19)); a waveform picker says `None`, since Oscairn reads oddly
  there. NULL from `set_item` still means the plugin's built-in or none, whatever it is called.
- `maxVersion` (optional, 0 or absent: any): the highest document version the plugin reads. The layout
  lives in the build, so it moves with the binary that reads the format.
- `filter` (optional): models that fit only some of the plugin's modes ([below](#models-for-some-modes)).
- `label`, `place` and `visible` as for any element. No `parameter`, no `fallback`: every host that
  reads the element draws it, and one that does not know it refuses the layout and draws the generated
  editor (RFC 0051's rule for an unknown view).

### How the plugin receives the choice

**Recommended: a callback the plugin implements**, in a plugin extension beside
`oscairn.asset-dependencies` in `assets.h`. Not a state-like set call: a plugin's state is opaque to the
host, which could only hand it a whole new state, resetting everything else and costing a full state load
per choice.

```c
/* The host's model picker (docs/rfcs/0052-models-as-library-items.md). Main thread only, never while
 * the host is inside another call to this plugin. picker is an item-picker's id in the plugin's layout,
 * type that picker's type.
 * set_item: item is a draft-5 item the host resolved (its path read-only, its sha256 the host's), or
 * NULL for the plugin's built-in model, Oscairn. Returns true when the plugin has read and checked the
 * item, plays it for that picker from one of its next process blocks and its state names
 * {picker, type, id, sha256}; it then calls clap_host_state.mark_dirty. Returns false to refuse (a picker
 * or type it does not have, a version above what it reads, a malformed document): nothing changes, and
 * a reason of at most message_capacity bytes, UTF-8, is written to message. NULL is never refused.
 * get_item: copies the picker's current choice into id and sha256 (each 65 bytes, NUL-terminated) and
 * returns true; false for the built-in model or a picker it does not have. */
static const char OSCAIRN_EXT_ITEM_CHOICE[] = "oscairn.item-choice/draft-1";
typedef struct oscairn_plugin_item_choice {
    bool (CLAP_ABI *set_item)(const clap_plugin_t*, const char* picker, const char* type,
                              const oscairn_item_t* item, char* message, uint32_t message_capacity);
    bool (CLAP_ABI *get_item)(const clap_plugin_t*, const char* picker, char* id, char* sha256);
} oscairn_plugin_item_choice_t;
```

- **The state** names the choice per picker, `{picker, type, id, sha256}`, in the plugin's own format.
  `oscairn.asset-dependencies` still lists each chosen item (`path` `<type ID>:<id>`), so exports and the
  load rule are unchanged; `get_item` is how the host tells two pickers of one type apart.
- **Main thread, audio running.** `set_item` is called on the main thread while the plugin may be
  processing; the host neither deactivates nor stops it. The plugin reads and checks the file in the
  call (documents are bounded at 4 MiB), builds the new model as an immutable object, and publishes it to
  the audio thread through one atomic pointer per picker (a one-slot mailbox): `process()` takes it at the
  start of a block with one atomic exchange, never allocating, locking or freeing, and puts the model it
  replaced in a second one-slot mailbox. The main thread frees retired models
  (`clap_host.request_callback`, then `on_main_thread`). A second `set_item` before the audio thread took
  the first replaces the pending model, which the main thread frees. A plugin that is not active swaps
  directly. How the sound moves to the new model (at once, after held notes, a short crossfade) is the
  plugin's, documented with its parameters; the organ and rotary change at the next block. A plugin whose
  models take long to prepare may finish in a thread of its own, but checks the document before
  returning true, so a refusal is always synchronous.
- **Refusal.** False changes nothing, the picker stays open on the same row, and the reason is shown as
  the request's error message (below). The host never retries or falls back on its own.
- **Workers.** In a worker each call is one exchange with the worker's main thread, as `resolve` is
  forwarded; the path is the same file on the same filesystem.
- **Undo and redo.** A choice is a Performance edit, one step that needs no commit (as a `params.set`),
  labeled `<plugin>: <picker label> '<item name>'`. The step holds the picker and `{type, id, sha256}`
  before and after; undo calls `set_item` with the before item, found by steps 1 and 2 of
  [the load rule](#which-item-a-state-gets) (NULL when it was the built-in). An undo whose item has since
  been removed or changed applies steps 3 and 4 and reports in `session.status` as a load does. A refused
  undo leaves the history where it was and reports. Saving writes `dependencies.items` from the plugin's
  references and the [mode choices](#models-for-some-modes), as for any state.
- **Picker IDs between plugin versions.** A picker's ID is part of the plugin's state contract: a new
  version keeps the IDs its states name, as it keeps parameter IDs. `versions.move` compares the old and
  the moved state per picker through `get_item`: a picker the new layout lacks is a `models` entry with
  `after` null, a new picker one with `before` null (it starts at the built-in), and an item with either
  is `changed` ([version moves](#version-moves)). The host renames nothing.

### Models for some modes

A model may fit only some of the plugin's modes: a reverb model made for Hall only. `filter` names a
`field` (1 to 32 bytes, lowercase letters, digits and `-`) and a stepped parameter `param` by its CLAP
ID. A model item that fits some modes carries them in its info block as the parameter's plain values,
`"fits": {"mode": 4}` or a list, `"fits": {"mode": [4, 5]}` (whole numbers, at most 64); an item without
`fits.<field>` fits every mode, and one whose `fits.<field>` holds anything else is refused at install as
a malformed item.

- **Plain value, not text.** The picker shows Oscairn and the items whose `fits.<field>` holds the
  parameter's current plain value, compared exactly as integers. Value texts are display and get renamed
  (the effects renamed every mode's text on 2026-12-19); the values stayed. The filter applies only to a
  stepped parameter (`CLAP_PARAM_IS_STEPPED`), whose value is always a whole number, so there is no
  non-integer value to round: the layout check refuses a `filter` on any other parameter. The plugin keeps
  its mode values as part of its state contract, as it keeps parameter IDs, and `versions.move` reports a
  model whose mode value the new version no longer has as it reports a picker gone.
- **Reading it.** The control layer reads the value on the main thread with `clap_plugin_params`'
  `get_value`, when the picker opens and on every change of that parameter it already
  sees (its own `params.set`, a scene, a control, automation, and the plugin's own output events, which the
  engine passes to the main thread as it does for the UI). An open picker lists again when it changes.
- **On a mode change.** When the parameter changes and the picker's current item does not fit the new
  value, the host calls `set_item(picker, type, NULL)` and the element shows Oscairn. Changes from
  automation, scenes and controls follow the same rule, always on the main thread, never from
  `process()`.
- **Choices per mode.** The host keeps the last choice per picker and filter value, so switching back to
  Hall restores the Hall model with another `set_item` (found by steps 1 and 2; a missing one leaves the
  built-in and reports as a load does). The map lives in the Performance's node and the Sound's state
  record, beside the plugin state, as `itemChoices`: each `{picker, value, type, id, sha256}`, at most 64
  per node, written at every save, carried by exports (each entry is a `dependencies.items` entry, so its
  item travels with the Performance or Sound), and kept by `versions.move` for the pickers and values the
  new version still has (the others are reported as above). Undo of a choice also restores the map entry it
  changed.
- **Audio never waits for the host.** The plugin knows each loaded model's `fits` (it read the
  document), so `process()` plays its built-in model for any mode the current item does not fit, from the
  block the mode changes in. The host's `set_item` lands one or more blocks later, on the main thread: the
  swap is not in the same block as the mode change, and need not be, since the plugin's own rule already
  plays the right model. `set_item` with an item that does not fit the current mode is refused; that
  refusal, not the host's filter, is what guards a mismatch.

### Automation, MIDI and scenes

**Recommended: none. A model is chosen with the picker only**, and changes on stage by switching the
Sound or the Performance, which already carries it. Reasons: a choice reads a file on the main thread,
which no automation lane, MIDI message or scene recall can promise in time; scenes store parameter values
and control values, and a model is neither; and a control target that names an item would need the item
installed wherever the Performance plays, adding a second missing-model path for a rare use. Program
changes already select Sounds. Not an owner decision: nothing a player has today is lost, and a
`model` scene kind can be added later on this same `set_item`, without changing its shape.

### The device's picker

- **The element** is one focus stop that looks different from a parameter row, because it opens a list: it is
  drawn with the Library's item row style, the label and the chosen item's name (the element's `none` name,
  `Oscairn` by default, for the built-in), marked when the load rule reported it changed or missing. The cursor
  reaches it like any element; a press opens the picker.
- **The picker** is the Library's pick view for the type, the same component, opened over the plugin's
  page with its tab row and search under the top bar and its sidebar for makers (libraries, and `Mine`)
  and tags, as the Library's rail is drawn ([ui/TABS.md](../../ui/TABS.md)). The built-in choice (the element's `none` name, `Oscairn` for models) is pinned as the first row of every
  list and filter. The dial moves a border cursor, the knobs under the screen scroll, nothing is chosen
  until a press (Enter) confirms; Back closes with nothing changed. Search uses the on-screen keyboard,
  reached and typed by dial and buttons. Every action works without touch.
- **The 33 ms frame.** The list is asked once when the picker opens and again when a filter or the search
  text changes, off the frame (asynchronously; until it answers, a calm loading row shows, never a
  warning), at most 1000 items as `library.query` caps them, `total` telling there are
  more. Only the visible page of rows is built (a virtualized list, about 8 rows on the FANTOM), so a
  frame's cost does not grow with the list. A step of the dial inside the view repaints the two rows it is about;
  one past its edge turns the view, the row left kept at the other edge, so the whole list is repainted once a
  view and not on every step. Choosing sends one request and closes; the page redraws the
  name when the answer comes.
- **No live audio preview.** Each preview would be a `set_item` (a file read and a model build) per
  cursor move, and an undo step each. Choosing is cheap to undo instead. A preview may come later if a
  plugin measures its swap well under a frame.

### What the layout check refuses

`oscairn::layoutError` (C++), `oscairn_layout` (Rust) and `docs/layout-file.schema.json` take the element,
with one set of cases all three answer alike. They refuse an `item-picker` whose `type` is not an item
type's ID, a `none` that is not a string of 1 to 32 bytes, an `oscairn.` type, an `id` missing, malformed or used by another `item-picker` of the plugin,
a `maxVersion` that is not a whole number from 0, and a `filter` whose `field` is malformed or whose `param`
is not a stepped parameter the plugin declares. `oscairn-plugin-check`, given the package, refuses a `type` that is neither declared by a required `library`
part of the plugin's own package in `Types/` (the type must be there with every model part off) nor by a
package the plugin's package depends on (RFC 0050's dependencies, whose required parts carry the type's manifest); a type from neither is refused,
and a plugin whose layout has an `item-picker` but which does not answer `oscairn.item-choice/draft-1`; it
then calls `set_item` with NULL for each picker, which must return true, and `get_item`, which must then
return false. A package install runs the same
type rule, so a layout never reaches a device with a picker for a type neither the plugin's package nor its dependencies declare.

### Both control layers

The UI asks the control layer, never the plugin, so one transcript (`item-picker.txt`, over the fixture
plugin and a test type) runs against the C++ and the Rust layer alike.

| Method | Parameters | Result |
| --- | --- | --- |
| `library.query` | as now, plus optional `maxVersion` (0 or absent: any) | items as now, plus `version` (the document's) and `hash`; an item above `maxVersion` is left out |
| `library.query` | also optional `fits`: `{field, value}`, `value` a whole number; items whose `fits.<field>` lacks `value` are left out (an item without the field is kept) | as above |
| `assets.chosen` | `node` | `choices`: each `item-picker` of the node's layout by its ID, `{picker, type, id, sha256, name, builtIn, state, filterValue}` (`filterValue` the filter parameter's current plain value, a whole number, absent without a filter), `state` `ok`, `changed` or `missing` as the load rule found it; the built-in model has `id` and `sha256` empty and `name` the picker's `none` name, `Oscairn` for models |
| `assets.choose` | `node`, `picker`, `id` and `sha256` (both empty: the built-in model); the type is the picker's | `{"accepted":true}`, after `set_item` returned true; the item is found by steps 1 and 2 only (a picker always offers an installed item), else `-32602`; a picker the node's layout does not have is `-32602`; a plugin's refusal is `-32003` with its message. An edit, undone with `edit.undo` |

```json
{"jsonrpc":"2.0","id":8,"method":"assets.choose","params":{"node":"organ","picker":"voicing",
 "id":"6f1c…","sha256":"9a0e…"}}
{"jsonrpc":"2.0","id":8,"result":{"accepted":true}}
```

## `dependencies.items` in Performance and Sound files

A plugin lists each model its state names in `oscairn.asset-dependencies` as a reference with
`library` empty, `path` `<type ID>:<id>` and `sha256` the item's hash, `optional` true (the built-in
model is its fallback). A type ID always holds a dot, so these paths never meet draft 4's `sample:` and
`waveform:` references.

Performance version 14 and Sound version 9 add `dependencies`: `{"items": [{type, id, sha256}]}`, the
nodes' item references and their `itemChoices` ([models for some modes](#models-for-some-modes)) without
repeats, sorted by type, id and sha256, at most 4096. A save writes it;
a reader refuses a file whose list is not exactly that. It is what the load rule, the export
collectors, the Catalog lookup and the removal warnings read, without opening the nodes.

## Exports and imports

The export collectors of both control layers (`Session::exportArchive` and the Rust `export.rs`, for
Performances, Sounds, library items, libraries and setlists alike) gather, for each
`dependencies.items` entry of the items they export:

- the item the load rule's steps 1 to 3 pick, its whole folder, into the export's library part under
  its type's folder;
- its type's manifest under `Types/<owner package ID>/`, as RFC 0023 step 3 carries types now;
- the license texts of the package that installed it, under `Licenses/<library ID>/`, and its `source`
  when the license needs one (RFC 0050's copyleft rule, per part).

A step 3 pick is exported and named in the export's notes as changed; a step 4 entry is named as
missing and the export goes on, as an optional asset reference does. The built-in model needs nothing.
Exports still carry no optional part and no whole asset library (RFC 0050).

Installing an archive installs the model items it carries as any managed items. Its answer
(`library.install`, `performance.import`) gains `missingItems`: each `dependencies.items` entry that
neither the archive nor the device satisfies at step 1 or 2, `{type, id, sha256}`, for the app to offer
from the Catalog.

## The Catalog lookup by hash

The repository index (version 2, RFC 0050) gives each `library` part `typed`: each item of a type a
package declares (not Oscairn's own Performances, Sounds, setlists, samples and waveforms),
`{type, id, sha256}`, at most 4096 per part. The index builder computes the hashes from the part's files
by the rule above and refuses a part that exceeds the bound. Items of a type a dependency declares (a waveform type from a sample-types package) are typed items of that package's parts by the same rule; Oscairn's own flat samples and waveforms stay out.

| Method | Parameters | Result |
| --- | --- | --- |
| `packages.findItem` | `type`, `sha256`, optional `id` | `matches`: at most 16, each `{repository, package, release, part, id, sha256, exact}`, from the enabled repositories' indexes as `packages.list` reads them: those with the hash (`exact` true) first, then, with `id` given, those with that id (`exact` false), newest stable release first in each |

The app offers an exact match with `packages.install` or `packages.addPart`; an inexact one is offered
as a changed model, which the load rule reports once it is installed.

## Version moves

`versions.move` re-saves a state through the newer plugin version, which may name another hash for a
model (step 3). A move must report that sound change, never make it silently. Each item in
`versions.job` gains `models`: each entry whose `{type, id, sha256}` the move changes,
`{node, picker, type, id, before, after}` (`after` null when the moved state names no such model or the
new version has no such picker, `before` null for a new picker; [picker IDs](#how-the-plugin-receives-the-choice)), and an item
with any is `changed`, as a parameter change makes it. The job opens each node in a worker, whose list call is forwarded as any worker's is, so the plugin
lists models as at any load; a model missing there is reported and does not fail the move.

## Removing a model

`packages.removal`, `packages.removePart` and `library.delete` name the saved Performances and Sounds
whose `dependencies.items` the removed items satisfy at steps 1 or 2, as a warning; not those removed with
them. Nothing is refused: those Performances then play by the load rule, and say so.

## Ruled out

- **Models in `assets` parts, or plugin packages declaring types.** Library parts already carry types
  and items, and RFC 0023's rule stays ([decision 1](#decided-by-the-owner-2026-12-19)).
- **Falling back to the built-in model on a hash mismatch.** The installed item with the same id plays,
  reported ([decision 3](#decided-by-the-owner-2026-12-19)).
- **A list callback across the ABI.** Count and get, over a snapshot, keep allocation and reentrancy out
  of the plugin's side and freeze well in a transcript.
- **A Model parameter whose values are the installed models.** CLAP fixes a parameter's steps and value
  texts between rescans, and automation would store an index into a list that changes
  ([the host's model picker](#the-hosts-model-picker)).
- **Choosing by a state-like set call.** The state is the plugin's; the host would replace all of it to
  change one model.
- **A `default: on` flag for parts.** Deferred by the owner on 2026-12-19; optional parts keep RFC 0050's
  rules.

## Decided by the owner 2026-12-19

1. Models ship as `library` parts; RFC 0023 is unchanged; the types are declared in the library part's
   `Types/`.
2. A per-part `default: on` flag was proposed, then deferred the same day: optional parts keep RFC 0050's
   rules.
3. On a hash mismatch the plugin loads the installed item with the same id and reports it, never the
   built-in; `versions.move` reports the sound change.
4. The built-in model in every plugin is named "Oscairn".
5. The host draws the model picker, from a layout element bound to a type; the plugin receives the choice
   and stores the id and hash; the draft-5 list call stays for hosts without the picker (approved on the
   plugin side's proposal, #775).
6. The item picker is open to any library item type the plugin's package depends on, not only model types it
   declares (waveforms, samples and impulse responses are examples). The `type` is declared by the plugin's
   package or by a package it depends on; a type from neither is refused. Each picker names its own built-in
   label in `none` (`Oscairn` for models, `None` for waveforms); models keep `Oscairn`. The closed picker is
   drawn with the Library's item row style, not as a parameter row (from the prototype review).

## Decided by the owner 2026-12-20

1. Maker models ship as their own packages; one repository may publish several, each release with its
   own `TAG_PREFIX` and exactly one manifest ([model packages](#model-packages)).
2. Installing a model package never fetches its plugin's package; the relation is the soft `modelsFor`
   field, with a warning and link at install. The items install dormant and work when the type's
   package arrives.

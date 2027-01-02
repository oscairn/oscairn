# Writing and porting plugins for Oscairn

For developers writing a plugin for Oscairn or bringing an existing CLAP plugin to it. How a plugin is
built, packaged, given models and kept compatible is in [Plugin architecture](#plugin-architecture);
the rest is what the host does, topic by topic. A plugin that already follows
the CLAP specification usually needs **no changes** to load and play. This page lists what
the host requires, what it does not support yet, and the optional Oscairn extensions that
make a plugin fit the instrument better. LV2 plugins load too when Oscairn is built with
LV2 (see the [developer guide](developer-guide.md)); this page is about CLAP.

This page describes the current host and is updated as features land. Each fact below was
checked against the CLAP host (`core/clap-host/rust`, Rust; the C++ host it replaced is deleted,
with the same behavior), `core/plugin-host/` and `core/control/` unless it says otherwise.

## Start here

Start a new plugin in Rust (preferred for new Oscairn-native plugins) or C++ with the scaffolder (`tools/oscairn-new.py`,
[RFC 0048](rfcs/0048-plugin-sdk.md)):

```sh
python3 tools/oscairn-new.py my-synth --lang rust --kind instrument --vendor Example   # or --lang cpp
```

It generates a working CLAP plugin with `oscairn.ui` hints, a starter layout in `Layouts/`, tests, and a multi-platform
GitHub Actions CI workflow (Linux, macOS, Windows, `oscairn-plugin-check`, and `oscairn-sign`). See
[The Rust SDK](#the-rust-sdk), [The C++ SDK](#the-c-sdk), [VST3 and AU](#vst3-and-au), and
[A standalone app of your own (permissive)](#a-standalone-app-of-your-own-permissive).

1. **Build for each platform you support:** `macos-arm64` for the desktop app on a current
   Mac, `linux-arm64` for the device. Keep the plugin ID and version the same on every
   platform, and keep everything the plugin needs inside its bundle.
2. **Pass the load checks** in [What the host checks](#what-the-host-checks). Most CLAP
   plugins already do.
3. **Implement the state extension**, deterministic and independent of CPU architecture.
   Without it a Performance keeps only parameter values.
4. **Make every sound-relevant setting a parameter,** with a clear name, a module path, value
   text and accurate stepped and hidden flags. Oscairn draws editors from the parameters
   everywhere ([Editing without the plugin's window](#editing-without-the-plugins-window));
   the plugin's own window opens on the desktop only ([The plugin's window](#the-plugins-window)).
5. **Add `oscairn.ui` hints and roles** so the right parameters land on the physical knobs,
   and views for envelopes and key maps so they are drawn to drag
   ([Editor hints and roles](#editor-hints-and-roles)).
6. **Declare memory with `oscairn.memory`** if activating allocates a lot (delay lines, sample
   pools, reverb tables).
7. **Be real-time safe and say when you are silent:** no allocation, locks or file access in
   `process`; return `CLAP_PROCESS_SLEEP` when idle; treat a host `NOTE_CHOKE` as a short fade.
8. **Test** with `oscairn-plugin-check` and the production runner, with the plugin in a worker
   process and in the engine ([Testing](#testing)).
9. **Sign each build** with `oscairn-sign` and ship the `.sig` beside the bundle
   ([Packages and signing](#packages-and-signing)).

## Plugin architecture

The decisions every Oscairn plugin follows, new or ported, each with where its details are. Rules marked
**checked** are refused by a tool; the others are the project's conventions, which a review holds. Where an
older RFC's text differs (RFC 0052's table of type folders predates `Items/`), this page and the code are current.

| Topic | In short |
| --- | --- |
| [Code and ABI](#code-and-abi) | CLAP, in Rust: a `no_std` DSP crate under a thin plugin crate, nothing allocated on the audio thread |
| [The package](#the-package) | One format 4 `.olib` with builds, layouts, item types, init and example libraries and licenses |
| [Item types and folders](#item-types-and-folders) | Every item type that is not Oscairn's own lives in `Items/<type-id>/` |
| [Models](#models) | A built-in neutral model named Oscairn in every plugin; makers' models in packages of their own |
| [Data or compiled](#data-or-compiled) | Models are data where that costs about what compiled code does, else they name a compiled kernel |
| [Versions and saved sounds](#versions-and-saved-sounds) | Parameter IDs are permanent; each release claims which saved states it opens, and proves it |
| [The plugin's screen](#the-plugins-screen) | Layout files with `item-picker` elements; Slint widgets only where no element will do ([Plugin UI Kitchen Sink](plugin-ui-kitchen-sink.md)) |
| [What a public repository may hold](#what-a-public-repository-may-hold) | Our own code, words and measurements; nothing of a vendor's |

### Code and ABI

- **CLAP, in Rust.** New plugins and ports are Rust ([RFC 0048](rfcs/0048-plugin-sdk.md#4-the-sdk)). Three crates
  serve them, and their names are easy to confuse:

  | Crate | Where | What it is |
  | --- | --- | --- |
  | `oscairn-plugin` | [`sdk/rust`](../sdk/rust/README.md) in this repository | The SDK: a `Plugin` trait, parameters, state, events and most of the CLAP side ([The Rust SDK](#the-rust-sdk)). Start here |
  | `oscairn-clap` | [oscairn-clap](https://github.com/oscairn/oscairn-clap/tree/main/rust) | Thin safe wrappers for `oscairn.ui` and `oscairn.voice-budget`, and the extension IDs |
  | `oscairn-clap-sys` | the same | Raw bindings of every Oscairn extension header, over `clap-sys` 0.5.0's types |

  [Oscairn Effects](https://github.com/oscairn/effects) is built on the SDK;
  [Oscairn FM](https://github.com/oscairn/fm) is written on `oscairn-clap-sys` directly.
- **Linkable as well as loadable.** Keep the plugin crate's `crate-type = ["cdylib", "rlib"]`: the iPhone and iPad
  app may not load binaries, so it links first-party engines in and registers their `clap_entry` with the host
  ([iOS](ios.md#linked-in-engines)). The app builds the SDK with its `linked` feature, so the plugins linked together
  do not share one exported `clap_entry` symbol; nothing in the plugin changes for it.
- **Two crates per plugin.** The signal path is a `no_std` crate with no CLAP, no files and no allocation: it says how
  much memory it needs at a rate and is handed it. A thin plugin crate holds everything else: parameters, state,
  extensions, reading models, and allocating on the main thread. Build the DSP crate for a target with no standard
  library in CI, so it stays that way (Effects and FM build theirs for `thumbv7em-none-eabihf`).
- **Nothing allocated, freed or locked on the audio thread,** a change of model included. Prove it with a test whose
  global allocator counts (Effects' `plugin/tests/effect_models.rs` counts through the block that swaps a model in).
- **The extensions a plugin with sounds or models implements** (the whole list:
  [Oscairn extensions](#oscairn-extensions)):

  | Extension | Side | Who needs it |
  | --- | --- | --- |
  | `oscairn.assets/draft-5` | host | A plugin that reads samples, or lists its installed models |
  | `oscairn.asset-dependencies/draft-2` | plugin | A plugin whose state names samples or model items |
  | `oscairn.item-choice/draft-1` | plugin | A plugin whose layout has an `item-picker` (**checked**) |
  | `oscairn.sound-contexts/draft-5` | plugin | An instrument: several parts and prepared sounds in one instance |
  | `oscairn.effect-contexts/draft` | plugin | An effect: many slots sharing one engine |

- **`oscairn_host_assets_t` has exactly six members, in this order:** `resolve`, `library_root`, `create`,
  `resolve_sample`, `item_count`, `item_get`. The host answers every draft's ID with this one table, and each draft
  only added members at its end. So:
  - use the generated binding (`oscairn_host_assets` in `oscairn-clap-sys`), not a struct of your own;
  - if you must mirror it, declare all six, or `item_count` and `item_get` are read from another member's place and
    the call jumps into the wrong function. Assert the size and the two offsets against the binding at compile time,
    as Effects' `plugin/src/rotary_model.rs` does. A test with a mock host cannot catch this when the mock
    copies the same mistake;
  - read only the members the draft you were given has: ask for `draft-5` before touching the last two.

### The package

A plugin ships as one version 4 package, a `.olib` of **parts** signed once
([RFC 0050](rfcs/0050-packages-with-multiple-part-types.md), [the format](library-archive.md#version-4)). The part kinds
are `build`, `assets`, `library`, `licenses` and `app`; a plugin package uses the first four:

| What | Part | `oscairn-sign package` | Release manifest |
| --- | --- | --- | --- |
| The plugin, one bundle per platform | `build`, required | `--build <platform>=<bundle>` | `builds` |
| Its `Layouts/` | inside each `build` part, beside the bundle | `--layouts <folder>` | `layouts` (`layouts.zip`) |
| Its own UI's module, `ui/<platform>/` | inside that platform's `build` part, beside the bundle | `--ui <id> <file>` | |
| The item types it declares, `Types/<package id>/*.json` | `library`, **required** | `--library <id> <version> <name> <folder>` | `examples`, or the `init` library |
| Its init library: [the Sound a new block starts from](#the-init-sound) | `library`, required | `--library ...` | `init` |
| Example Sounds and Performances | `library`, optional: the user may leave it out | `--library ... --optional` | `examples` |
| Files the plugin reads that are not items | `assets`, required | `--assets <id> <version> <name> <folder>` | `assets` |
| License texts and notices | `licenses` | `--license-file <file>` | `licenseFiles` |
| The Oscairn versions it installs on (#976): older than `min` or newer than `max` is refused at install | the manifest's `requiresOscairn` | `--requires-oscairn <min>[..<max>]` | not yet |

The last column is for Oscairn's own plugins: a GitHub release carries `oscairn-release.json`
([its schemas](https://github.com/oscairn/packages/tree/main/schemas)), and
[`import-release.py`](https://github.com/oscairn/packages/blob/main/scripts/import-release.py) checks it, plays the
builds, and packs and signs the `.olib`. It makes an `examples` library that holds a `Types/` folder a required part, and
any other an optional one.

- **Types go in a required part** (**checked**): an `item-picker` may name only a type declared by a required library
  part of the plugin's own package, or by a package it depends on. The part may hold only `Types/`, no items.
- **An instrument that is silent without content** ships an init library, so there is a Sound to check it with
  ([Testing](#testing)).

### The init Sound

A block added with the plugin starts from its init Sound (`graph.add`, issue 17). Nothing in the plugin or the package's
manifest names it; it is found by where it is:

- The library part's ID is **the package's ID and `.init`** (`org.example.synth.init` in `org.example.synth`), and the part is **required**.
- In it, a Sound whose part holds **that plugin alone**. Of several, the one named `Init` is used, else the first by name.
- The package has to be the one that installed the plugin, at the version that is loaded. The Sound is loaded as saved, so
  save it again with a version whose state changed.

Ship one with every engine, simple and audible (a sampler's is one waveform). A plugin without one starts as it does by itself.

### Item types and folders

An item type ([RFC 0023](rfcs/0023-item-types.md)) says how a kind of library item is recognized and where it is kept.

- **Oscairn's own types** keep their top-level folders: `Performances/`, `Sounds/` and `Setlists/`. `Assets/` holds an
  archive's loose samples and is no type's.
- **Every other type's folder is `Items/<type-id>`,** the type's `id` exactly (**checked**: any other folder is refused).
  There are no other top-level type folders, so two types can never claim one.

```json
{ "format": "oscairn.type", "version": 1,
  "id": "com.example.organ.voicing", "name": "Voicing", "plural": "Voicings",
  "recognize": { "folder": ".ovoicing", "document": "voicing.json", "format": "com.example.organ.voicing" },
  "storage": "managed", "folder": "Items/com.example.organ.voicing", "identity": "id", "fields": [] }
```

- The `id` is lowercase reverse-DNS under the ID of the package that declares it (**checked**).
- `recognize.folder` is the item folder's suffix: a dot and a lowercase word, at most 16 characters with the dot
  (**checked**).
- Leave out `recognize.version`: the library then lists every document version, and the plugin says which it reads
  ([below](#data-or-compiled)).

| Storage | Where an item is | Example |
| --- | --- | --- |
| `managed`: a folder holding a document | `Items/<type-id>/<Entry>.<suffix>/<document>.json` | `Items/com.example.organ.voicing/Bright.ovoicing/voicing.json` |
| `content`, kept by a handler: one file named by its content's SHA-256 | `Items/<type-id>/<sha256>.<ext>` | `Items/org.oscairn.sample-types.sample/<sha256>.osp` |

A managed item's document names its `format`, its `version` and an `info` block with `id` and `name`. The block's other
members (`description`, `tags`, `color`, `revision`, `parent`, `hash`, `origin`) may be left out; one that is there must be
of its type, or the library does not list the item.
`oscairn-sign package --library` lists items by itself: each `Items/<type-id>/<entry>/` folder must hold exactly one JSON
document with `format`, `info.id` and `info.name`, or packing fails (**checked**).

### Models

A **model** is what makes a plugin sound like one particular instrument or unit: its curves, constants and voicing, and
sometimes its wiring. Models are library items of a type the plugin's package declares
([RFC 0052](rfcs/0052-models-as-library-items.md)), chosen in the host's picker, never a CLAP parameter: a parameter's
list of values is fixed, and the installed models are not.

**Every plugin has a built-in neutral model named `Oscairn`.**

- It is compiled in, needs no package, and plays well as the plugin opens. A plugin with several Types (a
  reverb's Hall, Room and Plate) has one **for every Type**.
- `set_item` with NULL selects it and is never refused; `get_item` then returns false (**checked**, for every picker).
- It is the fallback: a state naming a model that is not installed plays the current Type's Oscairn, and the host reports
  "... is not installed; Oscairn plays". The plugin keeps every other parameter as saved.
- It is neutral: nothing in it, nor in the plugin's defaults, names a maker.
- A field a model document leaves out takes the built-in model's value.

**Makers' models are packages of their own,** `org.oscairn.<plugin>.<maker>` (such as `org.oscairn.organ.hammond` for
`org.oscairn.organ`), released from the plugin's repository.

- The release manifest has `"kind": "models"` (format `oscairn.model-release`). That is the release's kind, not a part
  kind: the package is one `library` part holding only `Items/<type-id>/<entry>/` folders, with no builds and no types.
- It names the plugin's package in **`modelsFor`** (`{"id", "version"}`, the least version; `oscairn-sign`'s
  `--models-for <id>[@<version>]`). This is a soft relation: never put the plugin in `dependencies.packages` or
  `requires`. Installing models never fetches the plugin and is never refused for lacking it; the installer warns, and
  names the plugin's package when the repository has it.
- **Models installed first are dormant:** kept, listed read-only and in no picker, until the package that
  declares their type is installed. Then they work, with no reinstall; the order does not matter.
- For Oscairn's repository the type must already be published: the import refuses items of a type no package
  there declares. So publish the plugin's package first, then its models.

**Where a maker's name may appear:**

| Yes | No |
| --- | --- |
| The model package's ID, name, summary and tags | The plugin's name, ID, description and features |
| A model item's `info` (`id`, `name`, `description`) | Parameter names, value texts, Types, pages and layout labels |
| The page that documents the model package, with a trademark notice | The built-in Oscairn models and their defaults |

A model ID that an earlier build saved in its states must still load, so code may keep such an ID as an alias; nothing else
in a plugin's binary should name a maker. A name says which instrument a model was made to sound like, never an
affiliation.

**Not met yet,** and not to copy: Oscairn Effects' Tremolo & Rotary has no built-in Oscairn for its Rotary Type (it passes
the sound through when no model is chosen), and Effects' binary still holds makers' names in its table of compiled kernels.

How a plugin lists models, receives a choice and swaps it in while playing: [Models as library
items](#models-as-library-items).

### Data or compiled

A model is **data** by default: a document (`model.json`, `voicing.json`) and, where the topology itself differs, a graph
of delay lines, taps and filters that compiled nodes run.

| Use data for | Use a compiled kernel for |
| --- | --- |
| Tables, curves and laws, voicings, constants, filter settings, delay lengths and taps | An algorithm whose loop needs native code of its own to fit the device's time |
| Topologies that existing compiled nodes run at close to the compiled cost | A model not yet moved to data, so its package and picker need not wait |

**Data-driven model tables (a permanent rule).** Wherever an engine uses lookup tables, voicing curves, filter
contours or per-kind presets that vary across instruments or makers, put the numbers and tables themselves in the
plugin's model format, not only a list of named presets compiled in. A named preset may stay as a shorthand that
overrides the tables, with its choice defaulting to `Model`: the tables the loaded model holds. A new instrument is
then a new model document, not a new build.

**Measure, on the device.** The budget is the FANTOM-0's: a 128-frame block at 48 kHz is 2.67 ms, for everything that
plays. Keep a data model's cost as close to the compiled one's as you can, and optimize rather than raise the budget.
[Effects' measurements](https://github.com/oscairn/effects/blob/main/docs/design-mode-model.md#cost-evidence-fantom-0-2026-12-19)
show both outcomes: rotary laws as data and one hall reverb as a graph of fused nodes cost within 1.5% of compiled,
while another hall cost 13% more. One run each, on a unit in use: read a percent or two as noise.

**A compiled model is still an item.** Its document is a **bridge** that names the kernel, so the picker, packages,
exports and saved states treat it as any other model:

```json
{ "format": "com.example.reverb.model", "version": 1,
  "info": { "id": "com.example.reverb.big-hall", "name": "Big Hall", "fits": { "type": 0 } },
  "type": "Hall", "kernel": "tank-hall-b" }
```

(Effects' reader also requires the other `info` members, as the library writes them.) Name a kernel for its
structure, not for a maker.

**Versioning, so that models of a new maker never break saved sounds:**

- **The document's `version`** counts up whenever its format changes, a new member included: readers are strict and
  refuse members they do not know. The type's ID stays the same; only a different kind of thing is a new type.
- **The plugin says what it reads:** `max_version` in `item_count` and `maxVersion` on the `item-picker`. Newer
  items are then not offered to an older plugin. Keep reading every older version.
- **`modelsFor`'s version** is the first plugin release that reads what the package holds: raise it when the models need
  a new document version or a new kernel.
- **Kernel names are permanent.** A document naming a kernel the build lacks is refused, so never rename, remove or reuse
  one that a published item names. Ship the plugin with a new kernel before the models that name it.
- **`info.id` is permanent** once published; saved states name the model by it.
- **The host's hash covers the document, not the kernel.** An edited document is reported as changed when a sound
  that uses it opens. A kernel that sounds different is not seen by the host: say so in `SOUND_CHANGES`, or give the new
  sound a new kernel name. When a kernel's model becomes data, keep its `info.id`.

### Versions and saved sounds

[RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md) has the rules for moving a saved sound to a newer
version; [Packages and signing](#packages-and-signing) has the promise word by word.

- **Never remove a parameter ID, and never give one a new meaning.** Keep a retired selector as
  `CLAP_PARAM_IS_HIDDEN | CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_READONLY`, so old states still load it, and translate its
  value to what replaced it. (Effects' hidden Mode is not read-only, as writing it still picks the Type and model.)
  `oscairn-plugin-check` leaves read-only parameters out of its comparisons, so test the translation yourself. Picker IDs
  and the values a picker's `filter` compares are permanent in the same way.
- **The claim.** In Oscairn's plugin repositories the release configuration (`release.conf`) holds two settings:

  | Setting | Manifest field | What it says |
  | --- | --- | --- |
  | `OPENS_STATE_FROM` | `opensStateFrom` | The oldest version whose saved states this release opens with nothing lost |
  | `SOUND_CHANGES` | `soundChanges` | What may sound different from those versions, in plain words, at most 1,000 bytes |

  Both are per plugin, and use the plugin's own version, not the package's. When a release cannot keep the promise, move
  `OPENS_STATE_FROM` up to it. **An empty `SOUND_CHANGES` promises the same sound:** a device without the old
  version then plays its sounds with this release unasked, while any text there makes it ask the player first. Moving a model out to a package of its own is a sound change: say that
  states naming it play Oscairn until the package is installed.
- **Saved-state fixtures.** Keep states saved by each published build in `tests/states/<version>/*.state`, or
  `tests/states/<plugin id>/<version>/*.state` where a bundle holds several plugins. The import plays every published
  version from `OPENS_STATE_FROM` up against the new build, and refuses the release when one of them has no states here
  (**checked**). Add a version's folder once it is published, and never edit an old one.
- **A changed binary is a new version, for every plugin in it.** A `.clap` holding several plugins is one binary: when
  any of it changes, raise the version in **every** descriptor. A device's store keeps the build it has for an ID and
  version, so an unchanged version would leave the old build in place.
- **Tags:**

  | Release | Tag | Example |
  | --- | --- | --- |
  | A plugin of our own | `vX.Y.Z` | `v0.5.2` |
  | A maker's model package, from the same repository | `<maker>-vX.Y.Z` | `yamaha-v0.2.1` |
  | A fork of an upstream project, whose own `v` tags are taken | `oscairn-vX.Y.Z` | `oscairn-v0.3.9` |

  The version in the tag is the package's (**checked**).

### The plugin's screen

- **Ship a layout file** ([Layout files](#layout-files), [the format](layout-file.md)): JSON in `Layouts/`, or in
  `Layouts/<plugin id>/` for each plugin of a bundle, with a `full` file and, where needed, a `compact` one. Without one
  that fits, the host draws the generated editor.
- **Declare your own UI's modes** in the plugin's manifest entry, `plugins[].ui` ([RFC
  0048](rfcs/0048-plugin-sdk.md#screen-sizes-and-fallback), [the schema](package.schema.json)). The block is optional;
  a plugin without one has the generated editor (or its layout files) only:

  ```json
  "ui": {
    "modules": [{ "platforms": ["linux-arm64", "macos-arm64"], "path": "ui/{platform}/vocal-ui", "memory": 80000000 }],
    "modes": [
      { "id": "full",    "min": [960, 560], "preferred": [1280, 660], "responsive": true, "focusMap": true },
      { "id": "compact", "min": [480, 270], "responsive": true, "focusMap": true }
    ],
    "prefer": "custom", "elements": "oscairn", "inputs": ["notes", "wheels"]
  }
  ```

  - `modules`: at most 8, each with its `platforms` (one module per platform), its executable's `path` within the
    package's `ui/` folder (`{platform}` stands for the platform; no `..`, no leading `/`) and its `memory` in bytes (at
    most 4 GiB). A module is only for a platform the package has a build of.
  - `modes`: at most 8, each an `id` (unique), a `min` and an optional `preferred` size (width and height, 1 to 16,384,
    in the units of a layout file's `min`; `preferred` not below `min`), `responsive` and `focusMap` (both false when
    absent). Modes need a module and a module needs modes.
  - `prefer`: `custom` opens your UI first; `generated` (the default) opens the generated editor first. `elements`:
    `oscairn`, `mixed` or `custom`. `inputs`: any of `notes`, `pedals`, `wheels`, `controls` and `transport`.
    These are what your UI is given, read-only, of what its part is played (`ui.performance` in the
    [control protocol](control-protocol.md)): notes with velocity and the keys held, the pedals, the wheels, the part's
    controls and the transport. It has no way back; your UI changes the plugin only through parameters.
  - Any other field or value refuses the whole package at install.
  - **The host's pick:** where your UI has a module for the platform and you prefer it, the first mode in your list
    whose `min` fits the surface (the screen below the top bar, or the desktop window) opens; list the larger mode
    first. Where none fits, the generated editor opens with one line in its header, "This plugin's own screen needs a
    larger display." It is never scaled or cropped. The view toggle turns your preference around, per device.
  - **Works without touch** (`focusMap: true`, [RFC 0048](rfcs/0048-plugin-sdk.md#3-input-on-devices)): your UI sends
    its focus map as one message on its UI channel, and again whenever its targets change:

    ```json
    { "targets": [
      { "id": "cutoff", "kind": "value", "param": 3, "step": 10, "at": [120, 40], "section": "filter" },
      { "id": "slope", "kind": "choice", "at": [240, 40], "section": "filter" },
      { "id": "randomize", "kind": "button", "at": [360, 40] }
    ] }
    ```

    Targets are in reading order (the dial and up and down go through them in it). `kind` is `value` (with its CLAP
    `param` id and a `step` above 0), `choice`, `button` or `region`; `at` is the target's center in your mode's
    units (0 to 16,384 each); `section` (optional) groups targets for page-prev and page-next. Ids and sections are
    plain ids of at most 64 bytes, unique; at most 256 targets, the message at most 64 KiB. Any other field or value
    refuses the map, and the last good one stays. The shell keeps the cursor and sends you `{"call": "focus",
    "target": id}`, `{"call": "activate", "target": id}` (OK), `{"call": "adjust", "target": id, "delta": n}` (an
    encoder or INC/DEC, at most 64 steps either way, for values and choices) and `{"call": "blur"}`: draw the ring
    and do what each asks. Back drops the cursor, then leaves; **Back held (or the view toggle) always opens the
    generated editor**, whatever your UI does. Without a map your UI is touch-only and gets no navigation keys. The
    shell's side is `oscairn_ui::focus` (`FocusMap::parse`, `Focus::input`).
  - **How your module runs on a device** (#397): the shell starts it for one plugin instance, as a Wayland client whose
    window the device's compositor shows below the top bar (Cancel, or Super on a keyboard, always goes back to the
    shell). It gets its connection to the engine as descriptor 3 (`OSCAIRN_CONTROL_FD`) and its plugin's node number in
    `OSCAIRN_PLUGIN_NODE`; that connection reaches only that node's parameters and UI channels
    ([control protocol](control-protocol.md#apps)), and must answer `apps.ping` (the client library does) or the module
    is stopped after 10 s. It has no data folder: keep every state in the plugin. On Linux it can write nothing on disk
    but shared memory (`/dev/shm`), runs at a lower priority with at most half a core, and is stopped when it stays over
    its declared `memory` (512 MB when it declares none) for 3 s. When it crashes, hangs or is stopped, the shell's
    generated editor is what shows, with a line in the bar; it is started again when next opened, at most 3 times a
    minute.
  - **Packing it** (**checked**): `oscairn-sign package` and `plugin-package` take `--ui <plugin id> <file>`, the
    file holding the `ui` block above. Each module's path is found from that file's folder, and for each `--build`
    whose platform has a module, the module's folder (`ui/<platform>/`, with whatever files it needs) goes into that
    build's part, beside the bundle, without changing the bundle's digest. Refused: a module that is missing, a link,
    or not an executable program (an ELF or Mach-O executable, or a Windows PE: a library or a script is not one); a
    module for a platform with no `--build`; and, unless `--allow-outside-libraries`, a module or a file beside it
    loading a library from outside the system and its folder (the bundle's rules,
    [Packages and signing](#packages-and-signing)). A device refuses a package whose build part lacks a module its
    manifest names for that platform. `oscairn-plugin-check --install` checks this platform's module the same way
    before it installs. The UI module is covered by its part's listing and the package's signature; a build
    signature (`oscairn-sign build`) is over the bundle alone so far.
  - Built so far: the manifest's rules and the pick (`oscairn_package::ui`), `window.info` reporting + the top bar's
    "Plugin's screen" toggle (#393), focus-map handling (`oscairn_ui::focus`, #396), starting/supervising a sandboxed
    module (`ui/src/apps/plugin_ui.rs`, #397) from the plugin's page, with the panel's navigation going to the shell's
    focus handling while its surface is in front (`ui/src/shell/own_glue.rs`), and packing/checking UI modules (#399).
    Not yet: the transport that carries your focus map to the shell and its calls back (until it exists, every module is
    touch-only), and the install keeping your module beside the bundle.
- **Choose models with an `item-picker`** ([its fields](layout-file.md#item-pickers)):

  ```json
  { "element": "item-picker", "id": "model", "type": "org.oscairn.effects.reverb-model", "label": "Model",
    "none": "Oscairn", "maxVersion": 1, "filter": { "field": "type", "param": 2 } }
  ```

  `none` names the built-in choice: `Oscairn` for models. `filter` offers only the models that fit the current Type: it
  compares a stepped parameter's value with the item's `info.fits.<field>`. Give the picker the same `id` and
  `type` in the full and the compact file, as it is one choice.
- **Write a widget only when no element or view draws what the plugin is** ([Writing a widget](layout-widgets.md)).
  A widget is a `.slint` file in the layout folder's `widgets/`, with a fallback element or a list of them.
  - **Under 33 ms a frame** (**checked**), on the FANTOM-0 too. That device draws in software, so the cost is mostly the
    area repainted: a `Path` spanning the widget repaints all of it at every change
    ([measured](rfcs/0051-layout-widgets-and-tabs.md#device-cost)). Prefer rectangles, and keep any `Path` small,
    with tight bounds. Effects' EQ curve is 24 rectangles and no `Path`.
  - **Nothing at rest:** redraw only when a value changes. Timers and endless animations are refused (**checked**).
  - **Check it** with `oscairn-ui --check-widgets <layout file>`, which `oscairn-plugin-check` also runs.
    It times the frame on the computer it runs on, so a pass on a desktop does not show that the device keeps up: run it
    on the device too.

### What a public repository may hold

Plugin, package and Oscairn repositories are public, and so is their history: a commit message, an issue and a
deleted file stay readable.

- **Never commit** a vendor's binaries, firmware, samples, presets, code or disassembly, or the names of symbols
  inside them; nor private paths, host names, addresses or keys. That holds for commit messages, comments, test
  data, issues and release notes too.
- **Do commit** findings in your own words, values you measured, and how you measured them, so that another person can repeat
  it.
- Compare against a vendor's software outside the repository, and commit the numbers.
- Reused open source keeps its license and notices ([Licenses](#licenses)).

## What the host checks

A plugin that fails one of these is refused with the message shown.

| Requirement | Refused with |
| --- | --- |
| A `clap_entry` with a plugin factory | "No CLAP plugin factory" |
| `init` and `destroy` before `init`, and `init` returning true; once `init` returns true, `activate`, `deactivate`, `start_processing`, `stop_processing`, `reset`, `process`, `get_extension` and `on_main_thread`, as plugins built on clap-helpers fill them in during `init` | "Incomplete CLAP plugin interface", "Plugin initialization failed" |
| Audio outputs, note outputs or both (a pure tuner or meter has neither) | "Plugin has neither audio nor note outputs" |
| At most 64 audio channels in each direction across all ports; no port without channels | "Audio bus count exceeds the 64-channel budget", "Invalid or unsupported audio channel layout" |
| At most 16 note ports in each direction, each one described | "More than 16 note ports are unsupported", "Invalid CLAP note port" |
| If it has the params extension: `count`, `get_info`, `get_value` and `flush` (`value_to_text` and `text_to_value` are optional); every parameter with info, a unique ID and a finite minimum ≤ maximum; at most 32,768. A default outside the range is brought into it, and one that is not a number becomes the minimum: it only misplaces a reset | "Incomplete CLAP parameter interface", "Invalid CLAP parameter metadata", "Duplicate CLAP parameter ID", "Plugin advertises too many parameters" |
| If it has the state or audio-ports extension, all its functions | "Incomplete plugin state interface", "Incomplete CLAP audio-ports interface" |
| If it has `oscairn.memory`, `oscairn.sound-contexts`, `oscairn.sound-snapshots`, `oscairn.voice-budget` or `oscairn.asset-dependencies`, the functions each requires (each extension's [reference page](https://github.com/oscairn/oscairn-clap) says which); at most 256 sound contexts | "Incomplete memory interface", "Invalid sound-context interface", "Invalid sound-snapshot interface", "Invalid voice-budget interface", "Incomplete asset-dependency interface" |
| With a memory budget, a declared size (`oscairn.memory`) that fits what is left | "Plugin needs N MiB of memory where M MiB is left" |
| A declared size a worker could hold: its three parts add up without overflowing, and in a worker to at most four times the policy's memory limit (1 TiB with none) | "Plugin's memory declaration is not credible" |
| Activates at the host's sample rate and maximum block size | "Plugin activation failed" |
| An audio port layout that does not change while loaded (parameter and note-port changes need a restart request) | "CLAP audio port layout changed; reload this graph node before reconnecting audio" |
| A build for the machine: macOS for the desktop, Linux ARM64 for the device | the scanner does not list it |

An `oscairn.ui` extension without `param_hint` is ignored, not refused.

## What the host gives you

- **Notes:** the host offers CLAP notes, MIDI and MPE, and converts at the plugin's
  boundary. A plugin that only reads MIDI, or only CLAP notes, works.
- **Hardware MIDI input:** from a keyboard or controller, a plugin gets notes, polyphonic
  aftertouch and channel pressure (as CLAP notes and the pressure note expression, or as MIDI;
  per key by default; in a Performance whose `input.aftertouch` is `channel`, key pressure arrives
  as channel pressure, the highest of the channel's keys'),
  and, as MIDI, pitch bend and the performance controllers: CC 1 mod wheel, CC 2 breath,
  CC 4 foot, CC 11 expression, CC 64–67 (sustain, portamento, sostenuto and soft pedals),
  CC 120 all sound off and CC 123 all notes off. Other controllers and program changes do
  not reach plugins; physical-control mapping routes them. Clock, start, continue, stop and
  song position drive the transport. To hear pitch bend and the mod wheel, a plugin offers
  the MIDI dialect on its note port.
- **Wheels:** pitch bend and the mod wheel reach a plugin as CLAP_EVENT_MIDI only (status 0xE0, 14 bits,
  8192 at rest; CC 1), never as a note expression, from an external keyboard's wheels and from a
  device's own (a FANTOM's lever), even for a plugin that prefers the CLAP dialect and declares MIDI
  too. The host does not scale the bend: full travel is 0 to 16383 and the bend range is the
  plugin's. A part whose Sound assigns the wheel itself (the converter's wheel assignments) gets no
  CC 1 from it unless the assignment says `passes`, and a Performance that sets the wheel to something else (a part's volume) sends none to any part unless its assignment says `passes`; a part can also ignore either (its `receive`). A lever or joystick that follows a wheel by default arrives as that wheel's messages; nothing about it reaches a plugin separately.
  A plugin that starts to play while a wheel is off its rest (a new Performance, a part added) is sent where the wheels are at the
  start of its first block, and one that stays while the part or the device that moved them goes is sent their rest: 8192, 0 for
  CC 1, 2, 4 and 65, 127 for CC 11. Only controls that were moved are sent. `reset()` puts them all at rest.
- **Pedals:** the sustain pedal (CC 64) and the others reach a plugin as MIDI, unchanged and
  per channel, half-pedal values included; the host holds no note for a CLAP-dialect plugin, so
  an instrument sustains its own voices (a note-off with CC 64 at 64 or more keeps the voice;
  the pedal's release ends those no key holds). A FANTOM's HOLD jack and a computer keyboard's
  pedal arrive the same way, and so does `notes.controller` from the control socket. A part says
  whose pedals it takes (its input's `receive`: every device's, the default, none, or those of
  the devices it plays from), at its input, which is its first plugin's, a note effect such as an
  arpeggiator included: a pedal it does not take reaches neither it nor the instrument after it.
  With several pedals the host sends the largest value of those the part takes, so a part
  is held while any of them is down.
- **The transport's stop, for note effects:** a plugin whose notes feed another (an
  arpeggiator, a sequencer) gets, on every press of STOP or `transport.set` with
  `"playing":false`, whether or not the transport was playing, MIDI CC 123 (All Notes Off) on
  each channel of its note port 0, straight from the host after the graph's routing: stop
  generating, let go of latched or held input keys, and send note-offs for what sounds, so
  the notes ring through their release. Keep your settings (an arpeggiator's Hold stays on;
  the next key latches again). Do not choke there: CC 120 (All Sound Off), a `NOTE_CHOKE` with
  key or channel −1 and `reset()` (the player's Panic) are the cuts. The host's other policy
  (`Session::StopNoteEffects::Cut`) sends that all-notes choke at a stop instead. A note effect
  also sees the transport's playing flag fall when it was playing; treat both the same. In the
  DAW plugin the DAW's stop is the press ([RFC 0047](rfcs/0047-daw-plugin.md#inside-the-daws-process)),
  and the transport is the DAW's: its position jumps at a loop, can be negative before the
  song's start, and its time signature can be any.
- **Hardware MIDI output:** a part can send its MIDI to hardware outputs too ([RFC 0012](rfcs/0012-sync-external-midi-and-multi-device.md#step-1-status)).
  A sequencer's or MIDI effect's note output reaches them as MIDI: notes, pressure (as
  aftertouch) and its MIDI events' channel messages; parameter events and other CLAP events
  stay inside. MIDI clock out follows the transport; a plugin does nothing for it.
- **One plugin for several parts:** an arranger or a multi-track sequencer sends each track on a note output
  port or MIDI channel of its own, and each part's input picks one. What it plays now (a chord, a section) it
  shows an app as read-only parameters: [Arrangers](developing/arrangers.md).
- **SysEx between plugins:** a plugin may send `CLAP_EVENT_MIDI_SYSEX` on a note output, and
  receives it on a note input whose dialects include MIDI, at its sample and in order with the
  block's other events ([RFC 0032](rfcs/0032-arpeggiator.md#step-1-status)). A message must
  be whole (`F0` to `F7`, 7-bit data), at most 64 KiB, and a block carries at most 256 KiB:
  past either, `try_push` returns false and the message is dropped, never truncated. The host
  copies the bytes during `try_push`, so the plugin's buffer may be reused at once. SysEx does
  not reach hardware MIDI outputs or LV2 plugins.
- **Recording:** the engine records a plugin's output buffers and note events from outside
  the plugin ([RFC 0020](rfcs/0020-recording.md)), in a take or in the retroactive buffer that is
  always kept for Capture. The plugin is not told and needs nothing.
- **Audio:** 32-bit float buffers. CLAP requires every plugin and host to support 32-bit
  audio; 64-bit is optional (`CLAP_AUDIO_PORT_SUPPORTS_64BITS`) and Oscairn does not offer
  it, so no plugin is excluded by it.
- **Blocks:** any length up to the maximum, with events at their sample offsets; at most 512
  events from the graph per block.
- **Parameter values** set by Oscairn (on screen, by a control or a scene) arrive while the
  plugin processes as `CLAP_EVENT_PARAM_VALUE` events at sample 0 of a block. One played on a hardware controller
  (on its own, by a control, by a control's morph between scenes or by a scene button) arrives at the next block and may arrive again, the same value, a block or so later: take a
  repeated value as no change.
- **Two versions of a sound (a morph):** the host keeps a part's second set of values and moves between the two; a plugin does nothing for
  it. While the position moves, each parameter arrives as `CLAP_EVENT_PARAM_VALUE` events about 32 frames apart
  for 10 ms, so a continuous parameter needs no smoothing beyond that. A stepped parameter (`CLAP_PARAM_IS_STEPPED`)
  switches at half way. One that must stay the same in both versions (a structural choice, a voice count) is declared without
  `CLAP_PARAM_IS_AUTOMATABLE`, which also keeps scenes from touching it.
- **Modulation versus value changes:** a control's **relative** target, however the control is
  driven (a knob on screen, a hardware controller, a scene, another plugin's lane), arrives as
  `CLAP_EVENT_PARAM_MOD` on a parameter that declares `CLAP_PARAM_IS_MODULATABLE`: an amount in
  the parameter's plain units, on top of its own value, which the host never changes for it. The
  amount is the sum of every relative target on that parameter, sent again whenever it changes
  (0 when nothing modulates it any more): add it to the value, keep it until the next one, and
  leave it out of the state you save. From a knob it arrives at sample 0 of the next block (from
  a hardware controller, perhaps again a block or so later); from a lane, at the lane's samples.
  An **absolute** target arrives as `CLAP_EVENT_PARAM_VALUE`, which moves the parameter, as an
  edit on screen does. A parameter without `CLAP_PARAM_IS_MODULATABLE` gets no modulation: its
  relative targets fall back to value changes (the value plus every target's offset, as RFC
  0011's summing rule adds them), which the plugin saves like any value, so declare the flag on
  every parameter that can take modulation.
- **Render mode:** a plugin that offers CLAP's `clap.render` is told the mode with `set` once
  it is initialized, before it activates, on the main thread, at every load (a worker restart
  included) and for each effect context made from it: `CLAP_RENDER_OFFLINE` in offline renders
  (`oscairn-render`, a `Graph` or `Chain` made offline), `CLAP_RENDER_REALTIME` otherwise (the
  app, `Session`, `oscairn-plugin-check`), in the engine or a worker. A plugin whose
  `has_hard_realtime_requirement` returns true is told `CLAP_RENDER_REALTIME` in offline renders
  too, and still renders faster than real time. The mode does not change while a plugin is loaded.
- **Audio threads:** plugins that do not feed each other render at the same time
  ([RFC 0034](rfcs/0034-parallel-graph-rendering.md)): in the engine's process, `process` may
  run on the audio device's thread or on one of the engine's real-time helper threads, block to
  block, while other plugins render on the others; thread-check's `is_audio_thread` is true on
  each. One instance is never processed on two threads at once, and neither are effect contexts
  made from one instance. Keep nothing per process in globals shared between instances.
- **Subnormal numbers:** the engine and its workers flush them to zero (AArch64's FZ, x86-64's FTZ and
  DAZ) around every `process`, so a tail does not get slower as it goes quiet. A plugin need not set
  this itself; one that is also for other hosts puts back what it found.
- **Host extensions:** thread-check, timer support, POSIX file descriptors, tail, log,
  latency, event registry, params, state, audio ports, note ports, preset-load,
  `oscairn.assets` and `oscairn.harmony`.
- **Presets:** a plugin's library that offers CLAP preset discovery has its presets listed in
  Oscairn's sound lists: presets inside the plugin, and preset files of its declared types in
  its declared folders, each only for the plugins it names, within limits ([Presets](#presets)).
  Each becomes an instant-switch sound: prepared in a native context, or loaded with the
  plugin's preset-load extension into a spare instance, never during `process`. Plugins that
  only offer presets in their own window have none listed. Presets are tested with a fixture
  plugin (`clap_presets.rs`) and the Basic Synth (`sound_presets.rs`, both in `control-rust`); no third-party
  plugin's presets have been tried yet.

## Extensions to implement

### State (CLAP)

Implement `clap.state`. Saving a Performance, instant switching, crash recovery in a worker
and moving Performances between the desktop and the device all depend on it. Make it
deterministic and independent of CPU architecture, and keep ports, note dialect and parameter
metadata the same whatever state is loaded. In a worker process the host saves the state
right after every load, as the recovery record, so `save` must work straight after `load`.
Without the state extension, a Performance stores only parameter values, for plugins with up
to 2,048 writable parameters.

### Oscairn extensions

Oscairn's own extensions are optional: a plugin without them works as above, and gets what the
[fallback matrix](https://github.com/oscairn/oscairn-clap/blob/main/docs/fallback-matrix.md) lists.
Their headers and SDK helpers are MIT, so plugins of any license can include them, and live in
[oscairn-clap](https://github.com/oscairn/oscairn-clap), with a reference page for each: its ID and
draft, which side implements what, every function's thread and call order, what the host does
without it, an example, and how to test it. Oscairn keeps a copy at `core/clap-ext` (see the
[developer guide](developer-guide.md#the-clap-extension-headers)). A plugin in its own repository
vendors oscairn-clap at a pinned commit. The drafts change without notice during initial
development; rebuild against the current headers.

| Extension | Why | Reference | Bundled example |
| --- | --- | --- | --- |
| Editor hints (`oscairn.ui/draft-6`) | Puts the right parameters first on small screens and on the physical knobs, and draws envelopes and key maps to drag. FM operator fields are described the same way, but the host has no drawing of its own for them: a plugin draws its operators with [widgets of its layout](layout-widgets.md), as Oscairn FM does | [ui](https://github.com/oscairn/oscairn-clap/blob/main/docs/ui.md) | Basic Synth (cutoff and level, its envelope as an ADSR view), Delay (Wet is its `mix`) |
| Declared memory (`oscairn.memory/draft`) | A device near its memory limit refuses the plugin before its large allocation, and a worker gets a memory limit that fits it | [memory](https://github.com/oscairn/oscairn-clap/blob/main/docs/memory.md) | KICK memory test fixture |
| Native sound contexts (`oscairn.sound-contexts/draft-5`) | Multitimbral playing and instant switching: prepared sounds in one instance (up to the plugin's capacity, at most 256; the SDK's default is 8), each MIDI channel choosing one, held notes keeping theirs, presets prepared while playing | [sound-contexts](https://github.com/oscairn/oscairn-clap/blob/main/docs/sound-contexts.md), SDK [sound-contexts-plugin](https://github.com/oscairn/oscairn-clap/blob/main/docs/sound-contexts-plugin.md) | Basic Synth, Legacy Sampler |
| Snapshots prepared beside (`oscairn.sound-snapshots/draft-4`) | Instant Performance changes without loading a snapshot into an instance; tails ringing out through the outgoing Performance's effects; parts sharing one instance | [sound-snapshots](https://github.com/oscairn/oscairn-clap/blob/main/docs/sound-snapshots.md) | Basic Synth |
| Voice budget (`oscairn.voice-budget/draft-2`, or draft 1 without the importance report) | The instrument gives up its own least important voices (a layer, an element) within a limit from the shared CPU budget, instead of the host fading whole notes, and reports which matter least so the host weighs them against every other part's | [voice-budget](https://github.com/oscairn/oscairn-clap/blob/main/docs/voice-budget.md), SDK [voice-budget-plugin](https://github.com/oscairn/oscairn-clap/blob/main/docs/voice-budget-plugin.md) | Basic Synth; test fixture (`voice_fixture.cpp`, layered) |
| Native effect contexts (`oscairn.effect-contexts/draft`) | Many effect slots sharing one engine's memory, with tails reported; the next Performance's effects as new contexts while the old ones ring out | [effect-contexts](https://github.com/oscairn/oscairn-clap/blob/main/docs/effect-contexts.md) | Delay |
| Parameter-target lanes (`oscairn.param-target`, `oscairn.param-target-lanes/draft`) | For sequencers and modulators: change other plugins' parameters at an exact sample in the same block (512 samples late on a plugin whose sound yours hears), directly or through a control | [param-target](https://github.com/oscairn/oscairn-clap/blob/main/docs/param-target.md) | Step Sequencer, LFO |
| Free-running beat (`oscairn.beat`) | For arpeggiators and clocks: a beat position shared by every plugin that runs while the transport is stopped | [beat](https://github.com/oscairn/oscairn-clap/blob/main/docs/beat.md) | Test fixture (`follower_fixture.cpp`) |
| Harmony (`oscairn.harmony`, `oscairn.harmony/draft`) | For harmonizers, chord memories and scripts: the part's key, scale and held chord | [harmony](https://github.com/oscairn/oscairn-clap/blob/main/docs/harmony.md) | Test fixture (`follower_fixture.cpp`) |
| Sound assets (`oscairn.assets/draft-5`, `oscairn.asset-dependencies/draft-2`, `oscairn.item-choice/draft-1`) | For samplers and model plugins: the host resolves sample files, and Performances list their samples so they can be checked and moved between machines; draft 4 adds samples in Oscairn Sample Packs and waveforms by id (`sample:<id>`, `waveform:<id>`), a sample resolved to its pack and record offset by `resolve_sample` ([library archive](library-archive.md#samples-and-waveforms)); draft 5 lists the installed library items of a type (`item_count`, `item_get`: [models as library items](#models-as-library-items)); `oscairn.item-choice/draft-1` lets the host's picker hand a chosen item (or NULL for the built-in choice) to the plugin per picker on the main thread while audio runs (`set_item`, `get_item`) | [assets](https://github.com/oscairn/oscairn-clap/blob/main/docs/assets.md) | Legacy Sampler; asset libraries' preset providers (Oscairn Analog's factory patches); the sample fixture (`core/engine/tests/sample_fixture.cpp`) for draft 4; the stepped fixture (`core/clap-host/tests/Fixture.cpp`) for `item-choice` |
| Hardware backends (`oscairn.hardware/draft`) | A backend of your own for a device's DSP, FPGA region or sound chip, with your CPU path for every other device, offline rendering and failures. Draft | The header, `core/clap-ext/include/oscairn-clap/hardware.h`; [below](#hardware-backends-draft) | Test fixture (`core/hardware/tests/hardware_fixture.cpp`) |
| Data feeds for widgets (`oscairn.widget-data/draft-1`) | Numbers only the plugin can compute (a curve through its own law, a filter's response) for the custom widgets and the LEDs of its layout files | [widget-data](https://github.com/oscairn/oscairn-clap/blob/main/docs/widget-data.md); [below](#data-feeds-for-widgets) | Stepped fixture (`core/clap-host/tests/Fixture.cpp`) |
| UI channels (`oscairn.ui-channel/draft-1`) | Rich data for a plugin's own UI that is no parameter (meters, scopes, spectra, a list for a browser), written from `process()` without ever holding the audio up, and messages back from the UI | The header, `core/clap-ext/include/oscairn-clap/ui-channel.h`; [below](#ui-channels) | Stepped fixture (`core/clap-host/tests/Fixture.cpp`) |
| CLAP preset discovery | Presets listed in Oscairn's sound lists and prepared as instant-switch sounds | SDK [preset-discovery-plugin](https://github.com/oscairn/oscairn-clap/blob/main/docs/preset-discovery-plugin.md) | Basic Synth |

The sections below are what the host does around them, which no single extension's page covers.

### Models as library items

A plugin whose models (an organ's voicings, a rotary's models) are library items of a type its package
declares lists them with `oscairn.assets/draft-5` ([RFC 0052](rfcs/0052-models-as-library-items.md)):
`item_count(host, type, max_version)` takes a snapshot of that type's installed items at most `max_version`
(0: any), ordered by name, then id, then sha256, then library, at most `OSCAIRN_ITEMS_MAX` (1024), and
`item_get(host, index, &item)` copies one `oscairn_item_t` (`type`, `id`, `name`, `sha256`, `library`,
`path`, `version`) out of it. The snapshot is your instance's own (per `clap_host_t`), replaced by your next
`item_count` and freed with the instance; an install changes the next snapshot, never the one you read, and
the host pushes nothing, so list again when your chooser opens. The `sha256` is the host's, computed over
the item's contents; `path` is the item's document, read-only, and stays valid while the item is installed.

- **Main thread only.** List while loading a state and when opening your own chooser, never from
  `process()` or `activate()`: there `item_count` returns 0 and `item_get` false, taking no lock and
  allocating nothing.
- **In a worker** the answers are the same: each `item_count` is one exchange with the engine, and the
  snapshot stays in the worker's host, so `item_get` is local.
- **Hostile input.** Unsigned and user-made items are listed like any other: check every document you read.
- **Without draft 5** (`get_extension` gives null for `oscairn.assets/draft-5`; ask for `draft-4` for the
  rest), read your models from your own folder beside the plugin file, in the same item layout. From a
  preset indexer the two members are null.

The `assets.items` request ([control protocol](control-protocol.md)) answers from the same code, so a
test can compare what your plugin read with it field by field (`asset_items_plugin.rs` (`control-rust`) does so for
the fixture, in the engine and in a worker).

**The host's item picker (`oscairn.item-choice/draft-1`).** On Oscairn, the host draws the picker for each
`item-picker` element in the plugin's layout and hands the choice to the plugin on the main thread through
`oscairn_plugin_item_choice_t` (`core/clap-ext/include/oscairn-clap/assets.h`), while the plugin may be
processing (the host neither deactivates nor stops it):

- `set_item(plugin, picker, type, item, message, message_capacity)` receives a draft-5 `oscairn_item_t`
  the host resolved (its `path` read-only, its `sha256` the host's), or `NULL` for the plugin's built-in
  choice (never refused). Read and check the document synchronously in `set_item` (documents are bounded at
  4 MiB), build the immutable model on the main thread, publish it to `process()` through a one-slot atomic
  mailbox per picker (retiring the replaced model through a second one-slot mailbox freed in
  `on_main_thread` via `clap_host.request_callback`, or swapping directly when inactive), and call
  `clap_host_state.mark_dirty`. Return `false` with a UTF-8 reason in `message` to refuse (unknown picker,
  wrong type, unsupported version, malformed document, or a model that does not fit the current mode),
  changing nothing.
- `get_item(plugin, picker, id, sha256)` copies the picker's current choice into `id` and `sha256` (each
  65 bytes, NUL-terminated) and returns `true`, or `false` for the built-in choice or an unknown picker.
- **Mode filters.** For a mode-filtered picker, `process()` plays the built-in model from the exact block
  the mode changes to one the current model does not fit, without waiting for the host; `set_item` also
  refuses an item that does not fit the current mode. The host follows a few blocks behind: once a block has
  played the new mode it calls `set_item` with NULL when the item does not fit, or with the item last chosen
  for that mode (it keeps one per picker and mode value in the Performance, `itemChoices`), so a plugin sees
  the new mode in `process()` before the host's `set_item` for it.
- **The layout** names the pickers the host calls: their `id` and `type` (and `filter` and `maxVersion`) are
  what `set_item` receives, so keep picker IDs and mode values from version to version, as parameter IDs.
- **In a worker** each `set_item` and `get_item` is one exchange with the worker's main thread; the path is
  the same file on the same filesystem (`item_choice.rs` in `control-rust` tests both in-process and in a worker, with
  `AllocationGuard.h` checking zero allocations in `process()`).

### A plugin as a control source

A plugin that sends on parameter-target lanes can drive anything a knob can: the user maps a
lane straight to one parameter, or makes it a control's source, and the control then moves
every target it has, each with its own range and curve, absolute or relative, summing with the
other controls on the same parameter ([RFC 0011](rfcs/0011-performance-ui-and-editors.md#the-control-tree)).
The plugin never knows which. Routing's **Connect lane to...** lists the lanes and draws each
connection as a control line. A plugin whose only outputs are its lanes, with no audio or note
port, loads and runs as any node; the Oscairn LFO and Motion Sequencer are two. An effect may send on lanes too, as the Envelope Follower does. What the plugin sends, the modes, the
timing and the 512-event limits are on the
[param-target](https://github.com/oscairn/oscairn-clap/blob/main/docs/param-target.md) page.

### Voice budget

The host shares a CPU budget by measured cost among the plugins that render on one thread (a
worker's or plugin host's audio thread, or the engine's process for plugins in it: a lane each).
A lane may take the budget set, but never more than 80% of the time its blocks have before they
are missed (a worker's allowance, the callback's time in the engine's process; RFC 0045's load
guard), budget or none, and the lanes together no more than the budget (with none, 80% of a
block) on each audio core, so notes give way before a block is ever missed and a worker is not
restarted for load (RFC 0018). A lane's notes give way only for its own limit; past the lanes'
total, or with a lane held off its core (its CPU time within its limit, its time not), the least
important voices of any lane give way (RFC 0046), as many as the excess. Notes fade (a few milliseconds); a note
is choked at once only when its lane's block would otherwise be missed. For a
plugin without `oscairn.voice-budget` it fades out and chokes whole notes, released and quiet ones
first ([Behaving well](#behaving-well)); after blocks are lost it also holds the notes it gives such a
plugin under the number that lost, a new note fading a released one, until a healthy stretch lets
them come back. A plugin taking notes as MIDI is in the budget too: a note
it gives up is sent its note-off, which no volume reaches, so its release plays out, and the time
it frees comes only as the release ends: keep releases short, or take CLAP notes. The host measures
each plugin's cost per note from its blocks; one whose report says no voices while notes sound (or
no cost) is costed by its notes as one without the report, and is held to its limit as one that
keeps within it only while the voices it reports, or else its notes, stay within it: a report of
zero never exempts a plugin from giving notes up. An effect is never given up, so its time is held back
for it: while it sleeps on silence it is still counted at its cost with signal, before the
instruments in front of it (their lanes leave room for the effects after them before the callback's
deadline), and a part's chain at admission counts the buses it sends to. An effect that sleeps
cheaply but costs much once woken should say so in its package estimate. A plugin with it gives up its own voices within a limit
the host sets between blocks; an instance one part plays alone gets one entry, for the selected
contexts (a plugin without sound contexts reads that entry), and parts sharing an instance get one
each with the part's reserve and priority. The limit can change before any block: it is at least the
voices of the notes the host has given the plugin and not taken back (a chord from silence is never
cut by the host's estimate), plus the room the lane has left at the plugin's cost per voice; it falls
below that only when the lane is measured over its limit, at most a quarter a block. When blocks are
lost or the callback runs out of time, the host lowers the limit by a voice rather than fading a note:
the plugin chooses which voice goes. The limit can also rise again while the plugin is playing, with
its notes still held, a voice at a time, and only where the host's measurements (its block's time and
the callback's) say the next voice fits: be ready to sound more voices at any block. The
guard never takes a part below one voice for lost blocks; where even that does not fit,
`engine.timing` says so (`unfit`).
The host fades a note from outside only as the backstop, when the plugin is not within its limit
by the block after it came in, or its limit is already 1, so keep within it at once. Parts sharing an
instance each get their own limit (their notes' voices and a share of the room); the host reads
`active_voices` for the instance as a whole. The host supports it in the engine's process and in a
worker alike. The calls and the order to give voices up in:
[voice-budget](https://github.com/oscairn/oscairn-clap/blob/main/docs/voice-budget.md).

#### Publishing the importance list (draft 2, RFC 0046)

So the host can weigh a pedaled piano note against a lead synth's held one in another part, an
instrument offering `oscairn.voice-budget/draft-2` (`OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2`; the
unsuffixed `OSCAIRN_EXT_VOICE_BUDGET` stays draft 1's) reports after each block, through `importance`,
each sound context's 16 least important voices, least important first, and how many it sounds. The
host then takes the least important voices among those whose removal frees the time that is short
(the lane's own thread when one thread is over, any part's when the device's cores are), by
lowering a context's limit: never by fading your notes. Everything below is the SDK's; the Basic
Synth and the test fixture (`core/engine/tests/voice_fixture.cpp`) are the references.

**What a listed voice is.** Your unit of giving up: the same thing your voice limit and
`active_voices` count, since the host lowers that limit by the entries it takes. A sampler that
gives a note up whole (one slot starting all its layers) lists notes, and so does a VA whose
unison copies go only with their note; an FM engine whose voice is one note's oscillators lists
voices. Never list a part of a unit you cannot give up alone. Units
of unequal cost carry a `weight` (`Candidate::weight`): the unit's cost against your others, in any
measure you have (the layers or oscillators it runs: a 16-layer piano note 16, a one-layer note 1).
The host measures one cost per voice for the instance and shares it by weight; leave 1 where units
cost alike. **Units, not weight, are counted**: `voices`, your limits and the n the host lowers
them by all count units, and each listed entry is one unit whatever its weight, so `limit - n` is
exact. The unit must be what your limit counts. An engine whose notes hold several engine voices
it does not give up one by one (unison copies, a sampler's layers) counts notes: one entry per note,
its `weight` the engine voices or layers the note runs (a unison note of width w: w), and its limits
and `active_voices` in notes. One that gives up a layer or copy alone may count those instead, each
an entry of its own.

**What a voice's level is.** `Candidate::loudness`, linear: envelope level × velocity gain × volume
expression × the sound's own output level, 1 being the voice's sample or oscillator at nominal full
scale. Work it out from what the voice already holds; no pass over its samples. The host adds the
part's gain in the mix; the tier (released, pedaled, key held), the just-struck flag (under 50 ms)
and the age come from `held`, `pedaled` and `ageMs`, never from the level. The report's ages are
taken at the end of the block just rendered (the sound-contexts helper does it); the level is
clamped to -120 to +24 dB.

**The calls, with sound-contexts-plugin.hpp** (`oscairn::contexts::Engine`):

```cpp
static const oscairn_plugin_voice_budget_t budget{Engine::honorsVolume, Engine::setLimits,
    Engine::activeVoices, Engine::voiceNotes, Engine::importance};
// in get_extension: the same table for both drafts (OSCAIRN_EXT_VOICE_BUDGET is draft 1's ID)
if(!std::strcmp(id, OSCAIRN_EXT_VOICE_BUDGET_DRAFT_2) || !std::strcmp(id, OSCAIRN_EXT_VOICE_BUDGET)) return &budget;
// in your Engine (Derived), beside render:
double loudness(const Voice& v) const; // as above
float weight(const Voice& v) const;    // its layers or oscillators; default 1
```

The helper records on each voice whether a pedal holds it and when it started (from
`steady_time`), builds the list after each block, and keeps every context within its limit at the
start of the next: past a lowered limit it fades the voices it listed, in listed order, while they
still sound in their slots, then the least important by the order (`Importance::next()`), so a
context lowered by n gives up exactly the n it listed first. Past the instance limit it takes,
across contexts, the first listed of each by the order: the tier first (released or inaudible,
pedaled, key held), then the part's priority, so a released voice of a high-priority part goes
before a held key of a low-priority one.

**The calls, with your own voice pool** (voice-budget-plugin.hpp):

```cpp
oscairn::voices::Limits limits;          // set_limits: limits.set(limit, contexts, count)
oscairn::voices::Importance<> report;    // audio thread
oscairn::voices::Candidate candidate(const Unit& u) const
{   // context, selected, held (key down), ending (already fading), mono, loudness, age (larger newer),
    // pedaled (key up, a pedal holding it), ageMs (since its note-on, from your frame count), weight
    return {u.context, u.selected, u.keyDown, u.fading, false, u.envelope * u.velocity * u.volume * outputLevel,
            u.started, !u.keyDown && u.pedal, double(frames - u.startFrame) * 1000.0 / rate, float(u.layers)};
}
// At the start of each block: each context, then the instance, within its limit; what the last
// report listed goes first, in listed order (age MUST be a note-on serial unique to each note a
// slot holds, never a frame stamp or a time; a debug build asserts on a reused one).
for each context c: while(sounding(c) > limits.of(c, selected).limit) fadeOut(report.next(n, get, limits, c));
while(limits.limit && sounding() > limits.limit) fadeOut(report.next(n, get, limits));
// importance, called by the host right after each process() in which active_voices is not 0, on the audio thread
// (with no voice sounding no context is: the host takes that block's report as empty):
report.list(n, get, limits);             // get(i): &candidates[i], or nullptr for a free slot
return report.write(out, capacity);
```

`get` must describe the same units `victim()` sees, so build the candidates once per call from your
units' state at the end of the block. `list()` is one pass, no sort: each unit's key is worked out
once and kept only if it beats the 16th kept (1.1 µs a block for 128 units on the Mac).

**"Must drop exactly what it listed."** When the host lowers a context's limit from the voices you
reported (plus the notes it has sent you since) by n, at the start of your next block you give up
the n units you listed first, by fading them out (2 to 5 ms), and no others. `Importance::next()`
picks them: the units it listed, in listed order, while each still sounds in its slot, then the
order worked out again. Working the order out again alone (`victim()`) is not enough: levels, ages
and the 50 ms mark move between the list and the drop, so it can pick another unit. An engine that
keeps its own order instead must remember what it listed the same way. A unit already fading
is not counted in `voices` and is not listed. Never give up a unit the order protects (a held mono
key, held keys within the part's reserve): they are never listed, so the host never asks.

**The mismatch counter.** Two reports after it lowered a context's limit, the host checks that the
context sounds no more voices than any limit it was given since, while it still lists a voice it may
give up (a context over its limit with nothing listed is kept by rule 1: a part's reserve, a held
mono key). The host reads `voices` here, the units kept: `active_voices` counts the units fading out
too, for the fade's time after each drop, and the host does not judge it against the limit. A miss counts once in the node's
`importance_mismatch`, shown as `importanceMismatch` in `engine.timing`'s worker `guard`; Oscairn's tests fail
on any, and on the keyboard it should stay 0. The host goes on regardless: a plugin that does not
keep to its own list only costs its own sound, the host fading its notes from outside as the
backstop once it stays over its limit.

### Instant Performance changes

An instrument with native sound contexts and `oscairn.sound-snapshots` switches Performances
without a new instance or a state load: the next Performance's sounds are prepared beside the
playing ones and selected at the cue ([RFC 0021](rfcs/0021-sounds-performances-and-library.md#native-sound-contexts-across-a-change)).
With too few free contexts the change falls back to loading the snapshot into an instance. With
`ring_out`, the outgoing sounds ring out through the outgoing Performance's effects, within three
limits its users hear: one tail carries over (a second change cuts the first change's tail with a
3 ms fade), only the main output rings out, and an outgoing effect goes 30 seconds after the last
note through it. What the plugin must do:
[sound-snapshots](https://github.com/oscairn/oscairn-clap/blob/main/docs/sound-snapshots.md).

Any other plugin is usually reused across a change rather than loaded again: an instance of the
outgoing Performance, or one kept loaded since an earlier one, is reset (CLAP `reset`) and given
the incoming node's state, before Oscairn would start a new instance
([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#resident-instances-the-agreed-resident-engines)).
After that reset and state load it must sound exactly as a fresh instance given the same state:
nothing of what it played or held before may carry over.

A plugin carried over whole into a Performance change (one the next Performance does not take
over) rings out until it is idle, but no longer than 30 seconds after the change with no note
held through it, or 2 minutes with one held; a panic ends it at once
([RFC 0021](rfcs/0021-sounds-performances-and-library.md)). A voice it never ends is cut there,
with the instance.

### Parts sharing one instance

Parts whose instruments are the same plugin share one instance, on their own, each with its own
sound, MIDI channel and output bus ([RFC 0021](rfcs/0021-sounds-performances-and-library.md#parts-sharing-one-engine)):
adding the plugin where an instance of it has room puts the part's sound there; opening a
Performance fills instances with its parts of the plugin in order, each instance as many as it has
room for, the same way on every load whatever played before ([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#the-same-layout-on-every-load-2026-11-13));
changing to one prepares its sounds beside a playing instance's, as above, selected at the cue on
channels of their own, only where all its parts of the plugin fit there. A part alone keeps an
instance of its own. An instance several parts share is measured once and its cost recorded per
sound, so admission counts each part at what one sound costs, shared or not: a package's
`--estimate`, measured on one part, is what each part of the plugin is counted at. The host sends a part's notes and its parameter edits on its channel, and
takes its sound from its output port. A plugin offers this with native sound contexts and their
snapshot with `save_sound` and `sound_values`, more than one output port, a stepped output-bus
parameter tagged `OSCAIRN_ROLE_OUTPUT_BUS`, no audio input and no note output; the full list,
with what the host checks at run time, is in the
[fallback matrix](https://github.com/oscairn/oscairn-clap/blob/main/docs/fallback-matrix.md#parts-sharing-one-instance).
The host puts a shared sound on its bus with one `CLAP_EVENT_PARAM_VALUE` for the output-bus
parameter: the plain port index as `value`, `channel` set to the part's MIDI channel, and
`note_id`, `key` and `port_index` all -1. It arrives in the first `process()` after the host
prepares the sound (from `prepare` values, or from the part's saved state through
`oscairn.sound-snapshots` `prepare`) and selects it on that channel, and again after each later
selection. Apply queued `select` calls at the start of `process()`, before input events; then
apply a channel-addressed parameter event to the sound that channel selects, never to a global
value or to every sound. The bus stored in a sound's saved state (0, as `save_sound` writes it)
is overwritten by this event: do not reapply saved state after preparing.
The host also activates each shared sound's bus port with `clap.audio-ports-activation` (see
[Several output ports](#several-output-ports)) before that sound plays, keeps it active while the
sound rings out after a change, and deactivates it once the sound is gone; main stays active.
An instance holds as many parts as it has sounds, ports and channels; the host takes another
instance past that. The Basic Synth (eight sounds, its Default one of them; eight sound buses
beside its main output) does all of it; the Legacy Sampler has one output, so each Legacy Sampler
part keeps its own instance, as every plugin without native contexts does. What its users hear
differently: the parts sharing an instance share its voice pool (the Basic Synth's 128, which the
shared voice budget rather than the pool limits in practice); a plugin meant to share should have
a pool sized for several parts.

### Side inputs (sidechain, modulator)

An effect may declare audio inputs beside its main one: a compressor's key, a vocoder's modulator.
Give the main input `CLAP_AUDIO_PORT_IS_MAIN` and the others not (where no input says it is the
main one, the first is), a stable ID and a name a musician reads ("Modulator"): when an effect has
several, Part Edit lists them by name. The host feeds a side input only what the musician chose:

- In Part Edit, a plugin with a side input has **Sidechain** on the bar. Its sources are the
  device's audio inputs (a stereo pair, or one channel of it on both sides) and the other parts and
  buses, taken before their faders, so a muted part still keys. A part the effect itself plays into
  is not offered: that would be a loop.
- The choice is a user wire into the port
  ([RFC 0011](rfcs/0011-performance-ui-and-editors.md)), saved with the Performance. Where the
  device lacks the input it comes from, the wire stays and the port is silent.
- A side input nothing feeds is silence, not a missing buffer: `process` always gets every port the
  plugin declared. Decide what silence means (a compressor may key from its main input).
- A mono side input takes a stereo source summed at -3 dB; a stereo one takes a mono source on both
  sides.

`oscairn-plugin-check` feeds each side input a signal of its own, so an effect that is all wet
sounds in the check. The vocoder fixture (`core/engine/tests/audio_fixture.cpp`,
`org.oscairn.test.vocoder`) is the smallest example.

### Several output ports

A part can take each of a plugin's audio output ports into a lane of its own, each with its own
chain of effects, joined again before the part's fader: a **ports split**
([RFC 0011](rfcs/0011-performance-ui-and-editors.md#split-and-join)). That is how a sampler sends
some elements through insertion A, others through insertion B and the rest past both: three
stereo outputs, main, "to insert A" and "to insert B", and a lane on each. The ports are found by
their stable IDs, so keep them, as CLAP requires.

The host tells the plugin which output ports it takes sound from with CLAP's
`clap.audio-ports-activation` (or its `draft-2` compat ID). Look at that and nothing else:

- Oscairn calls `set_active(plugin, false, index, on, 32)` for **every** output port of a plugin
  with more than one, once its wiring is first worked out (when it is added or its Performance
  loads), and again for each port whose state changes. A port is active when a
  wire takes sound from it (a lane of a ports split, or a wire drawn in Routing); the main ports
  are always active. On an instance several parts share, each part's sound bus is active while
  its sound plays or rings out, by the same rule. A part whose wires leave a port other than main
  never shares an instance, so a port is a lane or a sound bus, never both.
- Return true from `can_activate_while_processing`: then each call comes on the audio thread
  just before a `process` call, between blocks, and the change is heard in that block with no
  gap. A plugin that returns false is told while deactivated: Oscairn deactivates and activates
  it again (its sound stops and its voices end for that moment) at each change.
- Route what you would send to an inactive port into main instead. Treat a port the host has
  never named in `set_active` as inactive too: CLAP starts every port active, and a host that
  does not implement the extension (or one that only ever deactivates) would otherwise lose that
  sound. So with Oscairn, or any host, taking only main, main carries everything.
- The state is not saved: the host tells it again after every load, a worker restart included.

The element-ports fixture (`core/engine/tests/audio_fixture.cpp`, `org.oscairn.test.element-ports`)
does all of it in a few lines; `parts.rs` (`control-rust`) plays it through a ports split. The Basic Synth
does it for its sound buses, and `shared_parts.rs` (`control-rust`) checks each sharing part's own meter.

### Presets

Publish presets through CLAP preset discovery, and Oscairn lists them where sounds are picked and
prepares any of them as an instant-switch sound ([RFC 0005](rfcs/0005-sound-contexts.md#presets)):
a native instrument's through `prepare_preset`, any other plugin's with CLAP `preset-load` on a
spare instance. The protocol, the SDK helper, how the scan helper lists presets and its limits are
on the [preset-discovery-plugin](https://github.com/oscairn/oscairn-clap/blob/main/docs/preset-discovery-plugin.md)
page. The Basic Synth is the reference: five factory presets inside the plugin, load keys their
names in lower case and hyphenated. What each fork should provide (recommended; none is built
yet):

| Plugin | Locations | Load key |
| --- | --- | --- |
| Oscairn Organ (setBfree) | Inside the plugin: the 55 programs | The program number, `0` to `54` |
| Oscairn Analog (retired; Surge-based) | Files: the factory and user patch folders, type `fxp` | None: each file is one patch |
| Oscairn FM | Files: the cartridge folders, type `syx` | The voice in the cartridge, `0` to `31`, each named from the cartridge |

What a Sound saves is the plugin's own state (for native contexts, the snapshot of every prepared
patch), never a reference to the preset, so it opens when the preset is gone.

### Editor hints and roles

`oscairn.ui` gives each parameter a control, a priority (which orders its tiles, the Compact list
and the physical knobs), a group, a role (its knob in the instrument role banks: Filter, Amp EG, EQ,
Levels; an effect's `mix` goes to the Effects bank) and its place in a rich view. A plugin that
declares no role gets roles guessed from exact parameter names, which misses most spellings, and
declaring any role turns the guessing off for its other parameters, so declare every role it has.
Every parameter stays reachable whatever its hint. The fields, the drafts and the view rules:
[ui](https://github.com/oscairn/oscairn-clap/blob/main/docs/ui.md).

### Pages, tabs and value icons

Draft 6 of `oscairn.ui` lets a plugin declare more than hints. With `tab_count`, `tab` and
`param_tab` it names and orders its own pages and tabs (two levels: pages, and under each a row of
tabs) and says which one each parameter is on, whatever its module path; with `value_icon` it names
an icon, from a closed set of waveform shapes the host draws in its own style, for each value of a
stepped parameter. All four are optional members after `seconds`, and a plugin gives names and
ids, never a look.

The generated editor draws them: the host reads them when it loads the plugin and again after
`CLAP_PARAM_RESCAN_INFO` (a loaded model may rename or move its tabs), and `params.list` gives them to
the UI. A plugin with a layout file is drawn from the file instead. The rules:

- Entries are `oscairn_ui_tab_t` (an `id`, a `parent`, a name of at most 63 bytes). A page has
  `parent` 0; a tab names its page. Ids are nonzero, unique and stable across rescans. The host
  leaves out an entry with a bad id, an empty name or a parent that is not a page, and reads at
  most 16 pages and 16 tabs under each.
- A parameter on a tab is drawn on that tab; on a page itself, above its tabs. A page with fewer
  than two tabs is drawn without tabs. A parameter you leave out, or a plugin that declares
  nothing, is placed from its module path as today, so declaring is never required.
- `value_icon` is asked only for stepped parameters of at most 128 values. Once any value has an
  icon, the host guesses none for the others.
- One table may answer the draft 6, 5, 4 and 3 IDs: a host reads only the members its draft has.
  Answer only the draft 6 ID if you want no host older than it.

The fields and rules in full:
[ui](https://github.com/oscairn/oscairn-clap/blob/main/docs/ui.md#pages-and-tabs-tab_count-tab-param_tab-draft-6-each-may-be-null).

By default, where the pages and tabs go is the host's: along the bottom in Part Edit's pane and on a
device with its knobs under the screen, strips or rails elsewhere by the room there is, with the person's Tab placement setting considered
([RFC 0051](rfcs/0051-layout-widgets-and-tabs.md#the-hosts-placement-step-2)). A version 2 layout can instead declare each level's placement with `tabs.levels`
([Tabs](#tabs)); the plugin still says which pages and tabs it has.

### The generated editor

A plugin with no layout file that fits the screen (and no editor of its own) is edited on the
generated editor, a compact list: one row per parameter, its name at the left and its value as the
plugin writes it (`params.text`) at the right, in the plugin's priority order. The pages and tabs
above come from the module paths (or what the plugin declares, above); within a page the rest of a
parameter's module path is a heading over its rows, which the cursor passes. The dial and the left
screen knob move a border cursor over the rows, the right screen knob changes the chosen row's value
(a stepped parameter by one value a step, a continuous one by a hundredth of its range a step, in a
gesture that ends when the cursor leaves the row); a press does what it did on the grid (a switch
flips, a list opens, a value takes the dial). With a mouse or touch a tap chooses a row and a drag
or the wheel changes it. A range's high end is a row of its own. Rich views (envelopes, key maps) are
drawn only on a layout file's pages.

### Layout files

A plugin can lay out its own pages as data: a JSON file per screen mode in `Layouts/` beside its
build ([layout-file.md](layout-file.md)), checked at install. A bundle of several plugins gives each
its own files in `Layouts/<plugin id>/`; a plugin without a folder of its own reads the plain
`Layouts/` files. The Rust UI draws the first mode whose
`min` fits the screen (full before compact) in place of the generated editor, and the generated
editor where no file fits or a file does not read against the plugin's parameters. Drawn today:
pages, `label` as a heading, `knob`, `slider`, `drawbar` (a vertical organ drawbar, pulled down for
more), `switch` and `list`, a `range` of keys with `learn` buttons and the `keyboard` they are learned on, a `table` as a heading per row
with its columns, a `visible` rule on a parameter's value, an element's own `label` (the tile's
name) and `place` (a control at its cells of `screen.grid`, 12 by 8 where the file gives none; a
cell is at least a tile, so a page that does not fit scrolls; controls without a `place` flow under
the placed ones, and a `table`'s `place` is not used). Where no file fits the screen the generated
editor draws, with a calm line that the plugin's own layout needs a larger display. A `detail`
shows, under a heading of its own (its `label`, else the table's name, the row and "detail"), the
controls of the table row that is selected: the selection follows the cursor (the dial or the arrow
keys) onto a tile of a table row, and a `visible` rule by `table` and `rows` shows a control only
for those rows; the device's screen knobs play the selected row and its detail first, unless the page
names them itself: `knobs`, a list of parameters each with an optional `label`
([layout files](layout-file.md#pages)). A `view`
adds the parameters of its family (`fm`, `envelope`, `keymap`) to the page, which the generated
editor's rich view then draws (a plugin without any is refused as unreadable; `waveform` is not
drawn). The top bar's "Generated editor" toggle switches a plugin with a layout to the generated
editor and back, for the time the screen is open (not yet remembered per device). Not yet drawn
(#430): `image`, `logo`, `palette` (a widget gets it), and a detail's elements that are not
controls. A plain parameter is referenced as its module with `field` `""` and
`index` 0; where two plain parameters share a module that is ambiguous and the install check refuses
it, so name one by its CLAP parameter id instead (`{ "id": 42 }`). On a layout page and on the
generated editor alike, a parameter a physical slider, knob or wheel plays but has not picked up
shows a hollow handle at the control's position beside its value, until the control is moved to the
value and takes it over: nothing for a plugin to do.

The top bar's "Take up" gives the Performance what the assignable controls play of the plugin by default (its
roles and the Sound's own mapping, at the panel's current page, row or slider mode), so it goes on working with
the page closed and stacks with other instances (`assignments.takeUp` with the `node`). What a plugin does for
it is what it does for the panel: declare the roles of its parameters. A plugin none of whose parameters the
panel plays at that moment has nothing to take up, and the page says so.

### Tabs

The pages of a layout are tabs. By default the host places them: where the person's Tab placement setting
says, and with that on Automatic along the bottom in Part Edit's pane and on a device with its knobs under the screen. A version 2 layout can instead declare `tabs.levels` for its page levels, with
`top`, `bottom`, `left`, `right` or `host` placement; nested `pages` add the next level. The host keeps the themed tab style
and uses its own placement when a requested one does not fit. See [Tabs in the layout format](layout-file.md#tabs). Pages can
also draw [custom widgets](layout-widgets.md), each with a fallback.

### Custom widgets

Use a vocabulary element or view first. When none draws what the plugin is, a version 2 layout may draw a widget the plugin
ships, a `.slint` file in the layout folder's `widgets/`, with a fallback element (or a list of them) drawn wherever the widget cannot be. For a whole custom
editor, use [the plugin's window](#the-plugins-window), the escape hatch. The contract, library and `Theme`, data feeds,
allow list and limits, testing, checklist, example and upstreaming: [Writing a widget](layout-widgets.md).

### Data feeds for widgets

A widget draws; it does not know the plugin's laws. `oscairn.widget-data/draft-1`
(`core/clap-ext/include/oscairn-clap/widget-data.h`) lets the plugin compute numbers for it: named lists of floats, which a
layout's `widget` element names in `data` and the widget reads as `data[0]`, `data[1]`... A layout's
[`led`](layout-file.md#patch-jacks-and-leds) names one in `feed` and is lit by its first number, without any widget.

```cpp
static const oscairn_plugin_widget_data_t feeds{
    [](const clap_plugin_t*) -> uint32_t { return 1; },
    [](const clap_plugin_t*, uint32_t, oscairn_feed_info_t* info) {
        *info = {};
        info->id = 1;
        std::strcpy(info->name, "curve"); // the layout's "data": ["curve"]
        info->max_length = 64;
        info->follows = OSCAIRN_FEED_FOLLOWS_PARAMETERS;
        return true;
    },
    [](const clap_plugin_t* p, clap_id, float* out, uint32_t capacity) -> uint32_t {
        return self(p).envelopeCurve(out, capacity); // its own segment law
    }};
```

- **All three functions are the main thread's.** `feed_read` may run beside `process()`, so numbers `process()` writes need
  your own hand-over (an atomic, a triple buffer), never a lock the audio thread takes.
- **The list is fixed.** The host asks `feed_count` and `feed` once, after `init`: at most 16 feeds, 1 to 4,096 floats
  each, 16,384 in all. It leaves out a feed over a limit, without a name, or with another's name or id, and refuses a
  plugin whose table lacks a function.
- **What it follows.** A feed that follows the parameters is read again while it is shown, with no call from you. One that
  follows the state is read again only after `feed_changed(host, id)` (from `clap_host.get_extension`), which any
  thread may call, `process()` included: it sets a flag.
- **It costs nothing unseen.** The host reads a feed at most 30 times a second and only while something asks for it: a page
  showing a widget or an `led` that names it.
- **Be quick.** A plugin in a worker has 50 ms for a read. Past that the widget keeps its last numbers, and other
  main-thread requests to the plugin wait for the read to end; the sound goes on. Compute what is slow elsewhere and hand over the result.
- **Not for state or for positions.** What a Performance must keep is a parameter or in the state. A voice's place on
  its envelope or a playhead moves with every block: write those on a [UI channel](#ui-channels).

In the Rust SDK (`sdk/rust/oscairn-plugin`) the list is `Plugin::FEEDS`, the read is `MainThread::feed_read` on the object
`main_thread()` returns (so it never waits for a block), and `Host::feed_changed(id)` tells the host, from any thread:

```rust
const FEEDS: &'static [Feed] = &[Feed { id: 1, name: "curve", max_length: 64, follows_state: false }];

impl MainThread for Shared {
    fn feed_read(&self, id: u32, out: &mut [f32]) -> usize {
        if id != 1 { return 0; }
        self.envelope_curve(out) // fills at most out.len(), the feed's max_length or less
    }
}
```

The crate offers the extension only when `FEEDS` is not empty, leaves out a name longer than 63 bytes, gives
`feed_read` a slice no longer than the host's buffer or the feed's `max_length`, and passes on no more than it holds;
`tests/widget_data.rs` shows it.

`oscairn-plugin-check` refuses a layout whose widget `data` or `led` `feed` names a feed the plugin does not declare.

To test one, ask for it with `widgets.data` ([control protocol](control-protocol.md)) and look at the numbers.

### UI channels

A UI changes the plugin through its parameters, with gestures (`params.set`, `params.gesture`), as a plugin's window
does: that is what automation, recall, the controls and undo see. What a UI shows that is no parameter goes on a
channel of `oscairn.ui-channel/draft-1` (`core/clap-ext/include/oscairn-clap/ui-channel.h`, [RFC
0048](rfcs/0048-plugin-sdk.md#2-the-ui-to-dsp-channel)). The plugin declares its channels once after init (`count`,
`get`): an id, a name, a direction, a kind, a type, the longest message and the most messages a second.

```c
// From process(): a meter's two numbers, on a latest channel to the UI declared as {10, "level", TO_UI, LATEST, FLOATS, 8, 30}.
const float level[2]{peakLeft, peakRight};
if (uiHost && uiHost->is_open(host, 10)) uiHost->write(host, 10, level, sizeof level);
```

- **Writing never waits.** `write` copies the message into room the host made at init, without a lock, a wait or an
  allocation, and returns false when it did not take it. Call it from `process()` only; from any other thread it is
  refused. A `latest` channel keeps one message, a newer one replacing it unread (meters, scopes); a `queue` keeps 16
  and drops the newest when full (events), counted.
- **It costs nothing unseen.** A channel is open while a UI reads it (`ui.read` in the [control
  protocol](control-protocol.md)) and for a second after. While closed, `write` takes
  nothing and `is_open` says so: skip computing what nobody sees.
- **Rates are the host's.** A UI is given at most the channel's `max_rate` messages a second (at most 60), however often
  it asks: a newer latest message replaces the last, a queue waits and may fill.
- **Messages back** come to `receive` on the plugin's main thread (declare a channel `TO_PLUGIN` and give `receive`,
  or the plugin is refused), checked first: no longer than `max_size`, every float finite, within `max_rate` (a burst of
  up to 16). It may run beside `process()`: hand over what the block needs without a lock it waits on.
- **Limits.** At most 16 channels, a message of at most 16 KiB, and 256 KiB of room in all (a latest channel takes 3
  times its `max_size`, a queue 16 times). The host leaves out a channel past them, or with a name or id taken; float
  channels take whole floats only.
- **Not for state.** A channel carries what is on screen. What a Performance must keep is a parameter or in the state.
- **Counted.** `session.status`'s `uiChannels` and `ui.channels` show each channel's messages written, dropped and
  delivered: a flood shows as drops, never as a late block.

In the Rust SDK: `const UI_CHANNELS: &[UiChannel]`, `Host::ui_write` (or `ui_write_floats`) and `Host::ui_is_open` from
`render`, and `MainThread::ui_receive` for messages back. To test one, read it with `ui.read`, or in the SDK's test host
with `Harness::ui_written`.

**`ui.performance` and voice data.** Oscairn's host sends `ui.performance` to a plugin's UI: the notes played (on/off,
key, velocity, channel), which keys the sustain pedal holds, the wheels (pitch bend, mod wheel), the pedals (sustain,
sostenuto, soft, expression, foot), the logical controls assigned to the part, and transport state. The plugin declares
which kinds it wants in `ui.json`'s `inputs` (see [Input](#input)). A UI channel is for DSP-computed data `ui.performance`
does not carry (output level, spectral peaks, waveform scope).

**In an exported CLAP.** A DAW host does not implement `oscairn.ui-channel/host`, so channels do not reach the UI there.
A meter fed by a channel stays at zero, which is correct (it draws nothing) and stated in the UI module's runner
(`sdk/elements`'s link: "shortcut: the SDK's wire has no UI channels yet"). When channels become available through the
wire, nothing changes in the plugin or the UI module.

### Rich views for Oscairn's engines

What the forks should declare, as worked examples of the views
([RFC 0019](rfcs/0019-adaptive-ui.md#step-5-status); the fields and rules are on the
[ui](https://github.com/oscairn/oscairn-clap/blob/main/docs/ui.md#rich-views) page). `param_hint`
must return true for **every** parameter in a view, also those with no role or widget: a plugin
that returns false for parameters without a role, as the forks do today, must change that.

**Oscairn FM** (IDs from `source/oscairn/Parameters.cpp`): the Classic voice as view 1, the
Extended voice as view 2, the pitch EG as view 3. `OperatorGraph` already has
`oscairn_fm_algorithm_t`'s layout.

```cpp
// Draft 4 (vendor the new ui.h): a view field for every parameter in a view.
uint32_t fmField(clap_id id, uint32_t &view, uint32_t &index)
{
    const uint32_t n = id / 1000, k = id % 1000;
    index = 0;
    if (id == 1 || id == 2) { view = 1; return id == 1 ? OSCAIRN_FIELD_ALGORITHM : OSCAIRN_FIELD_FEEDBACK; }
    if (id == 40 || id == 41) { view = 2; return id == 40 ? OSCAIRN_FIELD_ALGORITHM : OSCAIRN_FIELD_FEEDBACK; }
    if (id >= 20 && id <= 27) { view = 3; return id < 24 ? OSCAIRN_FIELD_RATE_1 + (id - 20) : OSCAIRN_FIELD_LEVEL_0 + 1 + (id - 24); }
    if (n < 1 || n > 8) return OSCAIRN_FIELD_NONE;
    index = n;
    if (k < 30 && n <= 6) { // Classic operator n: Rate 1-4, Level 1-4 (it starts at level 4)
        view = 1;
        if (k >= 1 && k <= 4) return OSCAIRN_FIELD_RATE_1 + (k - 1);
        if (k >= 5 && k <= 8) return OSCAIRN_FIELD_LEVEL_0 + (k - 4);
        switch (k) {
        case 9: return OSCAIRN_FIELD_BREAKPOINT;   case 10: return OSCAIRN_FIELD_LEFT_DEPTH;
        case 11: return OSCAIRN_FIELD_RIGHT_DEPTH; case 12: return OSCAIRN_FIELD_LEFT_CURVE;
        case 13: return OSCAIRN_FIELD_RIGHT_CURVE; case 16: return OSCAIRN_FIELD_VELOCITY_DEPTH;
        case 17: return OSCAIRN_FIELD_OPERATOR_LEVEL; case 18: return OSCAIRN_FIELD_FIXED;
        case 19: return OSCAIRN_FIELD_RATIO;      case 20: return OSCAIRN_FIELD_FINE;
        case 21: return OSCAIRN_FIELD_DETUNE;
        }
        return OSCAIRN_FIELD_NONE;
    }
    view = 2; // Extended operator n: Hold, then Attack, Decay 1, Decay 2 and Release, back to
              // the Release (Hold) Level, which it starts at (no LEVEL_0)
    if (k == 49) return OSCAIRN_FIELD_TIME_1;
    if (k >= 45 && k <= 48) return OSCAIRN_FIELD_TIME_1 + 1 + (k - 45);
    if (k >= 41 && k <= 44) return OSCAIRN_FIELD_LEVEL_0 + 2 + (k - 41);
    switch (k) {
    case 31: return OSCAIRN_FIELD_FIXED;      case 32: return OSCAIRN_FIELD_RATIO;
    case 33: return OSCAIRN_FIELD_FINE;       case 34: return OSCAIRN_FIELD_DETUNE;
    case 51: return OSCAIRN_FIELD_OPERATOR_LEVEL; case 52: return OSCAIRN_FIELD_BREAKPOINT;
    case 53: return OSCAIRN_FIELD_LEFT_DEPTH; case 54: return OSCAIRN_FIELD_RIGHT_DEPTH;
    case 55: return OSCAIRN_FIELD_LEFT_CURVE; case 56: return OSCAIRN_FIELD_RIGHT_CURVE;
    case 57: return OSCAIRN_FIELD_VELOCITY_DEPTH;
    }
    return OSCAIRN_FIELD_NONE;
}

bool paramHint(const clap_plugin_t *, clap_id id, oscairn_param_hint_t *hint)
{
    uint32_t view = 0, index = 0;
    const uint32_t field = fmField(id, view, index), role = roleOf(id); // roleOf: the roles paramHint declares today
    if ((role == OSCAIRN_ROLE_NONE && field == OSCAIRN_FIELD_NONE) || indexOf(id) < 0)
        return false;
    *hint = { id == outputBusParam ? (uint32_t)OSCAIRN_WIDGET_LIST : (uint32_t)OSCAIRN_WIDGET_AUTO, 0, CLAP_INVALID_ID, 0, role,
              field ? view : 0, field, index };
    return true;
}

bool algorithm(const clap_plugin_t *, clap_id id, uint32_t value, oscairn_fm_algorithm_t *out)
{
    const OperatorGraph *g = id == 1 && value >= 1 && value <= 32 ? &dx7Algorithms[value - 1]
                           : id == 40 && value >= 1 && value <= 88 ? &extAlgorithms[value - 1] : nullptr;
    if (!g) return false;
    std::memcpy(out->inputs, g->inputs, 8);
    out->carriers = g->carriers; out->feedback_from = g->feedbackFrom; out->feedback_to = g->feedbackTo;
    return true;
}

const oscairn_plugin_ui_t uiExt = { paramHint, algorithm }; // returned for OSCAIRN_EXT_UI ("oscairn.ui/draft-4")
```

Its rates' value texts are bare numbers, so draft 5's `seconds` is what draws the Classic
envelopes by time. MSFA's rate to time, as a full-range decay (its rises are quicker, and
keyboard rate scaling is left out; close enough to draw by). The Extended voice's times and
the pitch EG return false, and are drawn by their ranges, until their own tables are added:

```cpp
// Draft 5 (vendor the new ui.h): a Classic operator rate's time, as MSFA's Env runs it at 44.1 kHz.
bool seconds(const clap_plugin_t *, clap_id id, double value, double *out)
{
    uint32_t view = 0, index = 0;
    const uint32_t field = fmField(id, view, index);
    if (view != 1 || field < OSCAIRN_FIELD_RATE_1 || field > OSCAIRN_FIELD_RATE_8)
        return false;
    const int qrate = std::min(63, (int)std::lround(value) * 41 / 64);                  // Env::advance
    const double inc = (4 + (qrate & 3)) * std::ldexp(1.0, 2 + LG_N + (qrate >> 2)); // per 64-sample block
    *out = 3824.0 * 65536 * 64 / (inc * 44100);                                       // the whole level range
    return true;
}

const oscairn_plugin_ui_t uiExt = { paramHint, algorithm, seconds }; // OSCAIRN_EXT_UI is now "oscairn.ui/draft-5"
```

The Extended operators' pitch EGs (37 to 40) can be views of their own the same way
(`LEVEL_0`, `TIME_1` with `LEVEL_1`, `TIME_2`); the profile's hidden parameters drop out of the
views as they drop out of the pages.

**Oscairn Analog** (Surge, `src/oscairn-clap/OscairnAnalog.cpp`): its two ADSRs, scene A's as
its roles are, as views 1 (Amp Envelope) and 2 (Filter Envelope). The stages' shapes and the
envelope's mode stay tiles.

```cpp
// The view and field of an ADSR stage, beside roleOf; 0: in no view.
uint32_t viewOf(const Parameter &p, uint32_t &field) const
{
    auto &sc = synth->storage.getPatch().scene[0];
    for (uint32_t e = 0; e < 2; ++e) {
        const std::pair<const Parameter *, uint32_t> stages[] = {
            {&sc.adsr[e].a, OSCAIRN_FIELD_ATTACK}, {&sc.adsr[e].d, OSCAIRN_FIELD_DECAY},
            {&sc.adsr[e].s, OSCAIRN_FIELD_SUSTAIN}, {&sc.adsr[e].r, OSCAIRN_FIELD_RELEASE}};
        for (auto &[q, f] : stages)
            if (q == &p) { field = f; return e + 1; }
    }
    return 0;
}

bool uiParamHint(const clap_plugin_t *p, clap_id id, oscairn_param_hint_t *hint)
{
    auto pi = self(p).find(id, nullptr);
    uint32_t field = OSCAIRN_FIELD_NONE;
    const uint32_t view = pi && pi->p ? self(p).viewOf(*pi->p, field) : 0;
    if (!pi || (pi->role == OSCAIRN_ROLE_NONE && !view))
        return false;
    *hint = {pi->bus ? (uint32_t)OSCAIRN_WIDGET_LIST : (uint32_t)OSCAIRN_WIDGET_AUTO, 0, CLAP_INVALID_ID, 0, pi->role, view, field, 0};
    return true;
}
const oscairn_plugin_ui_t uiExt{uiParamHint, nullptr};
```

Its stages' value texts carry units ("250.0 ms"), so its envelopes are drawn by time without
more. Draft 5's `seconds` gives the times exactly; the stages are log2 seconds (`ct_envtime`):

```cpp
// Draft 5 (vendor the new ui.h): an ADSR stage's time; the sustain is a level.
bool uiSeconds(const clap_plugin_t *p, clap_id id, double value, double *seconds)
{
    auto pi = self(p).find(id, nullptr);
    uint32_t field = OSCAIRN_FIELD_NONE;
    if (!pi || !pi->p || !self(p).viewOf(*pi->p, field) || field == OSCAIRN_FIELD_SUSTAIN)
        return false;
    *seconds = std::exp2(value);
    return true;
}
const oscairn_plugin_ui_t uiExt{uiParamHint, nullptr, uiSeconds}; // OSCAIRN_EXT_UI is now "oscairn.ui/draft-5"
```

**An AWM2 element** (the Oscairn Sampler, once its elements are parameters; it has
only Output bus and the Assign Switches today): every element n (1 to 8) in one view, index n,
so each element's page draws its envelope and one map of all the elements' zones, its own in the
accent. With element n's parameters on page `Element n`:

| Parameter | Field | Index |
| --- | --- | --- |
| Note Limit Low, Note Limit High (MIDI notes, note-named value texts) | `KEY_LOW`, `KEY_HIGH` | n |
| Velocity Limit Low, Velocity Limit High | `VELOCITY_LOW`, `VELOCITY_HIGH` | n |
| Level Velocity Sensitivity | `VELOCITY_DEPTH` | n |
| AEG Initial Level | `LEVEL_0` | n |
| AEG Attack Time, Attack Level | `TIME_1`, `LEVEL_1` | n |
| AEG Decay 1 Time, Decay 1 Level | `TIME_2`, `LEVEL_2` | n |
| AEG Decay 2 Time, Decay 2 Level (held while the key is down) | `TIME_3`, `LEVEL_3` | n |
| AEG Release Time (to silence) | `TIME_4` | n |

The element amp EG has no hold stage; only the pitch and filter EGs do.

```cpp
// Element n's parameters, in this order from element n's first ID; one view (1) for all.
static const uint32_t elementFields[] = {
    OSCAIRN_FIELD_KEY_LOW, OSCAIRN_FIELD_KEY_HIGH, OSCAIRN_FIELD_VELOCITY_LOW, OSCAIRN_FIELD_VELOCITY_HIGH,
    OSCAIRN_FIELD_VELOCITY_DEPTH, OSCAIRN_FIELD_LEVEL_0,
    OSCAIRN_FIELD_TIME_1, OSCAIRN_FIELD_LEVEL_0 + 1, OSCAIRN_FIELD_TIME_1 + 1, OSCAIRN_FIELD_LEVEL_0 + 2,
    OSCAIRN_FIELD_TIME_1 + 2, OSCAIRN_FIELD_LEVEL_0 + 3, OSCAIRN_FIELD_TIME_1 + 3 };
// in paramHint, for element n's k-th parameter:
*hint = {OSCAIRN_WIDGET_AUTO, 0, CLAP_INVALID_ID, 0, OSCAIRN_ROLE_NONE, 1, elementFields[k], n};
```

Its times draw by time with no code when they are seconds whose value texts say so
("0.25 s"). If they are AWM2's 0 to 127 instead, `seconds` gives each value's time from the
engine's own table (AWM2's is Yamaha's and not published; the test plugin's stand-in is
1 ms × 2^(value / 9)):

```cpp
// Draft 5: an element's AEG time; awm2Seconds is the engine's table of 128 times.
bool seconds(const clap_plugin_t *, clap_id id, double value, double *out)
{
    const uint32_t k = elementParameter(id); // its place in elementFields, as paramHint finds it
    if (k >= std::size(elementFields) || elementFields[k] < OSCAIRN_FIELD_TIME_1 || elementFields[k] > OSCAIRN_FIELD_TIME_8)
        return false;
    *out = awm2Seconds[std::clamp((int)std::lround(value), 0, 127)];
    return true;
}
```

The element's level takes `OSCAIRN_ROLE_LEVEL_1 + n - 1` as today. Its filter EG, with a
release level, is a second view per element (`LEVEL_0` to `LEVEL_5`), drawn from the bottom
until a centered field exists. The JUCE test plugin that declared all three kinds is gone with the JUCE editors (#285); the Rust UI's tests cover the views.

### Declared memory

With `oscairn.memory`, the host asks what activating would allocate before every activation, and
with a memory budget refuses a plugin that would not fit before it allocates ("Plugin needs N MiB
of memory where M MiB is left"). Oscairn counts the larger of the declaration and its own
measurement, and keeps its measurements per declared size, so a plugin's modes (a reverb's
algorithms) are not counted at the largest. In a worker process, declarations also set the worker's
memory limit ([In a worker process](#in-a-worker-process)). The numbers, the calls and how sound
and effect contexts are counted:
[memory](https://github.com/oscairn/oscairn-clap/blob/main/docs/memory.md).

### Hardware backends (draft)

`oscairn.hardware/draft` ([RFC 0004](rfcs/0004-hardware-services.md#step-1-status)) is for a
plugin that has, beside its CPU path, a backend for an accelerator a device offers. The host lists
the accelerators as the device's profile records them: the service ABI each speaks, its operations,
firmware, banks and capacity. In `activate`, pick one whose `abi` you have a backend for and
`reserve()` what you need (operation, voices, memory, an exclusive region, transfer sizes, and
`cpu_fallback_us`, your CPU path's time per block); on a refusal, use your CPU path. In `process`,
`submit()` a job for this block with `steady_time` and `collect()` its result. A late job: render
that block on your CPU path. A failed accelerator: continue on your CPU path if the lease says
`cpu_fallback`, else output silence; the host reports it. Offline (`clap.render`), use your CPU
path. `release()` in `deactivate`. Your state holds nothing of the accelerator, and your backends
must match your CPU path within a tolerance you state; a different sound is a saved mode of its
own. Every desktop and every product so far offers the extension with no accelerators, and a plugin
in a worker process sees none, so the CPU path is the one that plays today; Oscairn tests the
contract with a simulated accelerator. The header is in oscairn-clap (and Oscairn's copy of it)
and changes without notice.

### The Oscairn elements

A UI built from [the Oscairn elements](elements.md) looks like the rest of Oscairn and follows the person's theme. The
spec defines the knob, fader, button, toggle, selector, meter, tab bar, section and label, the theme tokens they read,
and their focus and accessibility rules. It is independent of any toolkit and MIT. `sdk/elements` implements it in Slint
and includes a runner, so a UI module is a program of its own on the desktop
(`my-ui --socket <engine.sock> --node <id> --theme <theme.json>`). It edits the node's parameters with gestures, reads
its UI channels, applies the theme file again whenever it changes, and exits when the engine does. A binary that links
Slint is under Slint's terms (see `sdk/elements/README.md`); a closed-source UI can draw the elements from the spec in
another toolkit.

### A custom reactive UI (ui.json and gui::Module)

A plugin that wants its own screen in Oscairn's host declares it in `ui.json` (the `ui` field of the package manifest),
built by a UI module (a separate binary), and wired to the plugin through `gui::Module` for CLAP export. The reference
implementation is `sdk/rust/examples/reactive-sine` (the plugin) and `sdk/elements/examples/reactive-sine-ui` (the UI
module). The pattern:

1. **The plugin declares `GUI` and returns `gui::Module` as its editor.** `const GUI: gui::Gui = gui::Gui { embedded:
   false, floating: true }` tells the CLAP host that the plugin has a floating-only window (the recorded fallback for
   exported UI modules on macOS and Linux, keeping the plugin binary free of Slint and avoiding in-process toolkit
   conflicts inside a DAW). `main_thread()` returns an `Arc<dyn MainThread>` whose `editor()` builds a `gui::Module`:
   the UI module's program path (`oscairn_plugin::plugin_path()?.parent()?.join("my-ui")`) and the `gui::Controls` the
   host gave it, with `.with_size(w, h)` to match the Slint window's preferred size. In Oscairn's host the UI module
   runs directly against the control protocol; in CLAP/VST3/AU export the `gui::Module` runs it as a child process on
   `--stdio` and speaks a line wire protocol (`sdk/rust/oscairn-plugin/src/gui.rs`), forwarding `suggest_title` as
   `title <text>` to `Params.title`.

2. **The UI module binds to the plugin's parameters and channels.** `sdk/elements` provides the `bind!` macro, the
   `run()` function, and a `Module` mapping: params as `&[u32]` (slot indices to CLAP parameter IDs) and channels as
   `&[&str]` (channel names). The runner handles gestures, theme changes and shutdown. See
   `sdk/elements/examples/reactive-sine-ui/src/main.rs`.

3. **`ui.json` declares the UI for Oscairn's host.** The manifest tells the host what modules exist (per platform),
   what modes (screen sizes) the UI supports, whether it prefers its own UI over the generated editor, what elements
   it uses, and what performance input it wants. The host picks a mode from the manifest's order: the first whose
   `min` fits the surface. `core/package/rust/src/ui.rs` parses the format.

   ```json
   {
     "modules": [{"platforms": ["macos-arm64", "linux-x86_64"], "path": "{platform}/reactive-sine-ui"}],
     "modes": [{"id": "desktop", "min": [800, 500], "preferred": [1024, 640], "focusMap": true}],
     "prefer": "custom",
     "elements": "oscairn",
     "inputs": ["notes"]
   }
   ```

4. **UI channels feed the reactive display.** The plugin writes DSP-computed data (output peak, scope, spectrum) on a
   `UiChannel` from `render()`. The UI module reads it through its channel binding and updates a Meter or a custom
   view. In CLAP export the channel does not reach the wire yet, so the meter stays at zero (graceful degradation).

**What carries over in export.** Parameters, state and the CLAP GUI (the `gui::Module` running the UI module on
`--stdio`) carry through clap-wrapper to VST3 and standalone. UI channels and `ui.performance` do not: those are
Oscairn extensions.

### Modes

A mode in `ui.json` is a screen size the UI works at: `min` is the smallest surface (in the layout file's logical
pixels), `preferred` is the size it draws best at (defaults to `min`), and `responsive` (default false) says it resizes
between `min` and the surface. At most eight modes. When the host picks, it tries the manifest's first mode whose `min`
fits the surface; when none fits, the generated editor shows with a calm line ("This plugin's own screen needs a larger
display."). A device has a fixed surface; a desktop window starts at `preferred` and is resizable when `responsive` is
true.

A mode's `focusMap` (default false) declares that the UI can be driven without touch: a focus order among the
controls, with arrow keys and the dial stepping through them. Without a focus map the mode is still shown on hardware,
but the top bar notes that it is touch-only, and holding Back opens the generated editor for encoder access. The focus
map is in the UI module (the shell keeps the cursor), not in `ui.json`. In `sdk/elements`, export `Focus` beside
`Tokens` and `Params`, set `focus-id` on each interactive element (`Knob`, `Fader`, `Toggle`, `Selector`, `Button`,
`TabBar`), bind with `oscairn_elements::bind!(MyUi, Focus)`, and use `oscairn_elements::focus::FocusMap` and
`FocusCall` to emit the focus map and apply `focus`, `blur`, `activate` and `adjust` calls.

### Input

A plugin whose UI needs performance data beyond its parameters declares which kinds in `ui.json`'s `inputs`:

- `"notes"` — active notes and their velocity, from the voice budget or the note input.
- `"pedals"` — sustain, sostenuto, soft, expression and foot pedal state.
- `"wheels"` — pitch bend and modulation wheel.
- `"controls"` — the logical controls assigned to this part.
- `"transport"` — play, stop, tempo, time signature, bar position.

The host sends the declared inputs as `ui.performance` messages to the UI; a UI module that did not ask for a kind
does not receive it. On hardware, the knobs under the screen and the dial are always available (they are the host's
input, not the plugin's); the UI module only asks for performance input that it draws or responds to.

## The plugin's window

On the desktop, a plugin with CLAP's GUI extension gets **Open plugin window** on its
selected box in the Part page and in Routing. The window is shown by the process hosting the
plugin, its worker, not by the app ([RFC 0019](rfcs/0019-adaptive-ui.md#plugin-windows)), so:

- **Embedded is what the host asks for first** (`is_api_supported("cocoa", false)` on macOS,
  `"x11"` on Linux with a `DISPLAY`, Xwayland's included).
  The host makes a plain window titled with the node and its part ("Odin2 · Lead"), sized from
  `get_size`, and gives the plugin its content view (on X11 the window) with `set_parent`. On X11
  a plugin's window with `_XEMBED_INFO` gets XEMBED's messages (embedded, activated, focus). It is resizable when
  `can_resize` says so; a resize goes through `adjust_size` and `set_size`, and
  `request_resize` resizes the window. JUCE-based plugins work this way unchanged.
- **Floating** is used when the plugin offers only that (on Linux `"x11"`, or `"wayland"` in a
  Wayland session): the host calls `create(api, true)`,
  `suggest_title` and `show`, and honors `request_show`, `request_hide` and `closed`. There is
  no `set_transient`: the app's window is in another process.
- **`set_scale`** is called on X11, before `get_size`, when the desktop gives a scale (`Xft.dpi` in
  the X resources, 96 being 1); not on macOS, where the view works in points.
- **Events on Linux come through the host:** the plugin registers its display connection
  (`clap.posix-fd-support`) or a timer (`clap.timer-support`), which run every 10 ms while the
  window is open, also between the engine's requests. There, `oscairn.assets` refuses: ask it
  from `on_main_thread` (`request_callback`).
- All calls are on the plugin's main thread (the worker's main thread). Requests made from
  another thread are carried out at the host's next main-thread service, within a few
  milliseconds.
- The window closes when the node goes away (removed, replaced, another Performance loaded) or
  the person closes it, which destroys the editor (`destroy`); it is created again the next
  time. A worker restarted after a crash opens it again.
- **Do not run a modal loop** in the editor (a blocking dialog): the worker answers the engine
  between window events, and a loop that does not return holds its requests.
- Devices never show plugin windows; they draw editors from the parameters (below).

## Editing without the plugin's window

Every plugin gets editors generated from its parameters, so anything a sound depends on must
be a parameter (or a structured editor, below) to be editable on a device. On the desktop an
editor is pages of tiles: a page per top-level CLAP module path, a heading per module below
that, and a tile per parameter. Every parameter that is not hidden is reachable there. On the
device, editors are always Oscairn's, from the parameters or from a description the plugin
gives ([RFC 0011](rfcs/0011-performance-ui-and-editors.md#plugin-editors)).

Parameter metadata to give: clear names, CLAP module paths for grouping, value text, and the
stepped, hidden and read-only flags. How the editors use them:

- the first level of the module path names the page (`Operator 1`, `LFO 2`); numbered pages
  of one kind are kept together in number order. A page of more than 24 parameters gets a
  tab for each second level (`Operator 1/Envelope`); the rest of the path is a heading. So
  give a large page second levels of a dozen or so parameters each. The shell draws pages
  and tabs as one themed family of tabs, the pages a strip over the tabs (a column at the
  left on a tall window), and a plugin cannot change how they look. Draft 6 of the layout
  extension (`oscairn.ui/draft-6`, `tab_count`, `tab`, `param_tab`) lets a plugin name and
  order its own pages and tabs and place parameters on them, whatever the module paths
  (ui/TABS.md). A parameter placed on a page that has tabs, but on no tab, is
  drawn above the tabs, whichever is open. `value_icon` names an icon for a stepped
  parameter's values (a waveform's shape) in the same way, with the name rule (Saw, Sine...)
  as today's fallback;
- without module paths, a plugin of more than 24 parameters gets pages from its names'
  leading words (`Osc2 Detune` is `Detune` on page `Osc2`; `Arp Step 6 Transpose` is
  `Transpose` on page `Arp`, tab `Step 6`), pages in name order; give module paths to choose
  the pages and their order yourself. The host lists parameters in ID order, so number IDs
  in reading order where you can;
- list parameters in the order a player reads them (attack before decay), since tiles follow
  the plugin's order within a page;
- a stepped parameter with 2 to 4 values is a row of buttons (Off and On, or 0 and 1: a
  switch), with up to 64 a list of their value texts, otherwise a slider; a buttons hint asks
  for buttons up to 8 values. A symmetric range with a default of 0 fills from the center.
  The host only ever sends it whole values and never glides it: a control's target (a converted
  controller box on the mod wheel, say) and a scene's glide switch it halfway between two steps,
  a knob assigned straight to it truncates. Unless it takes CLAP modulation: then a relative
  control target is a modulation amount, which the plugin quantizes itself;
- a mode or algorithm (a reverb's Hall, Room and Plate) is best a stepped parameter with its
  names as value texts, first by priority. When a mode changes which controls matter, hide
  the others (`CLAP_PARAM_IS_HIDDEN`; a layout file may still name them:
  [Hidden parameters](layout-file.md#hidden-parameters)) or change names or modules (a layout page with
  `titleFromModule` [takes its title from them](layout-file.md#pages)), and call
  `clap_host_params.rescan(CLAP_PARAM_RESCAN_INFO)` from the main thread: the host takes the
  new info in place, without deactivating the plugin, so the sound does not stop, and the
  editors redraw their pages within half a second. Adding or removing parameters still needs
  `CLAP_PARAM_RESCAN_ALL` and a restart. A plugin in a worker process gets the same: the
  worker forwards the new info with its next service;
- a value the plugin changes itself (its own preset browser, a mode that resets other
  controls) reaches the editors only as CLAP asks: a `CLAP_EVENT_PARAM_VALUE` output event
  from `process()` or `flush()` (`request_flush` when it is not processing), or
  `clap_host_params.rescan(CLAP_PARAM_RESCAN_VALUES)` from the main thread after changing
  several at once. The host does not read every value on its own: a value changed without
  either stays stale on screen until the next rescan;
- value texts are shown as written, except a bare number with more than three decimals,
  which is shortened (`0.0100000` shows as `0.01`), so write units and names where they help;
- a search box finds parameters on any page by name or module, so keep names specific;
- a small screen with a few encoders (RFC 0019's Compact surface, not built) would list the
  same pages, then a page's parameters four at a time in priority order, so a page's first
  four by priority (or in your order, without hints) are what a pedal-sized device reaches
  first;
- a device's screen knobs follow the editor page shown, taking its first parameters by
  priority, and the bar along the screen names each with its value, so keep the first words of a name telling;
- an envelope's parameters (described, or recognized by name below), and an LFO's or
  filter's recognized by name, are linked into one group of tiles, as a hint's group would;
- an envelope and a key or velocity map are drawn from a plugin's
  `oscairn.ui` views ([ui](https://github.com/oscairn/oscairn-clap/blob/main/docs/ui.md#rich-views)), and dragged to
  edit them. For parameters in no view, an envelope is still drawn as a curve you can drag
  when one module holds its parameters under one of these sets of names: `Attack`, `Decay`,
  `Sustain`, `Release` (optionally `Delay` and `Hold`); `Rate 1`–`4` with `Level 1`–`4`
  (DX7); or `Attack Time`, `Attack Level`, `Decay 1 Time` and so on with `Release Time`
  (FM-X);
- an LFO's waveform is previewed when one module has a `Wave` (or `Type`, `Shape`) with a
  `Speed` (or `Rate`, `Frequency`), and optionally `Delay`, `Fade In`, `Phase` and
  `User Step 1`… The wave's value text picks the drawing (sine, triangle, square, saw up or
  down, sample and hold or noise, user steps); others show as drawn by the plugin;
- a filter's response is drawn when one module has `Cutoff` and `Resonance`, and its
  `Type`'s value text names it (`LP 24 dB`, `LPF24D`, `HPF12`, `BEF6`; `Off` or `Thru`).

## Behaving well

- **Real-time safety:** no allocation, locks, file access or waiting in `process`. In a
  worker process, the time limit enforces this.
- **CLAP notes,** not only MIDI: note IDs keep repeated notes on one key apart, per-note
  expression works, and `NOTE_END` tells the host when a voice and its tail have finished.
  A plugin need not send `NOTE_END` for the notes it ends in `reset()`: the host treats a reset
  as ending every note it sent (CLAP's `reset()` has no output events). End every voice at once
  in `reset()`: the player's Panic (`notes.panic`) resets every plugin that takes notes, behind
  a note effect too. Keep parameter values through `reset()`: the host drops the notes and
  controllers of the block it resets in, and still sends that block's parameter changes, after
  the reset.
- **Chokes and per-note volume:** treat a host `NOTE_CHOKE` as a fast fade of 2–5 ms, not a
  cut, and honor `CLAP_NOTE_EXPRESSION_VOLUME`. When a part's note limit, or the shared
  budget across parts, steals a note, the host lowers its volume expression to silence over
  5 ms in eight steps, then chokes it ([RFC 0018](rfcs/0018-voice-budget-and-stealing.md)); a
  plugin that does neither clicks. The shared budget costs each note by the plugin's measured
  time per block (`process`'s wall time above its time at rest, shared among the notes it holds
  until their `NOTE_END`), so a plugin that sends `NOTE_END` late, or never, is charged for
  voices it no longer plays (until its output has been silent for 2 s, when the host lets go of the
  released notes it never ended; a release still sounding is never cut); and it steals only CLAP notes, never a MIDI-only plugin's. An instrument built on the
  SDK's `sound-contexts-plugin.hpp` gets both: it multiplies each voice's samples by
  `amplitude(voice, offset)`, and a choked voice fades over 3 ms before it ends.
- **Pitch bend and the mod wheel:** apply MIDI pitch bend per channel, to held and released
  voices, without zipper noise. An instrument built on the SDK keeps both per channel; calling
  `followControls(voice)` each sample moves the voice's `bend` (-1 to 1 of the instrument's
  range) and `modWheel` (0 to 1) smoothly toward its channel's. The instrument sets the range
  and what the wheel does; Basic Synth bends ±2 semitones by default and uses the wheel for
  vibrato. Per-note bend (`CLAP_NOTE_EXPRESSION_TUNING`, MPE) is not applied by the SDK.
- **Say when you are silent:** return `CLAP_PROCESS_SLEEP` from `process` when the plugin will
  make no sound until it gets input or events (an instrument with no voice playing, an effect
  whose tail has ended). A plugin switched off by a scene, or left behind by a Performance
  change or a Sound loaded into its part ([RFC 0021](rfcs/0021-sounds-performances-and-library.md#seamless-switching)), plays
  out its held notes and tail and stops once it is idle: one that sleeps stops as soon as it
  is done; one that never does waits for three seconds of silence. Until then it runs beside
  the new Performance, so memory and CPU for both are needed for a moment; when both would not
  fit the device's budget, the change is a cut instead. The host does not read `clap.tail`: a
  tail that is silent for three seconds in the middle (a very long delay) ends there. A setlist
  prepares its next
  Performance while one plays: that one's plugins are created, activated and given their saved
  state, and get their main-thread callbacks, perhaps minutes before they first process.
- **Asleep means not called:** after a block that returned `CLAP_PROCESS_SLEEP`, the host does
  not call `process` again until something comes for the plugin: audio input that is not
  silent, an event (notes, parameters, MIDI), or a transport change (play, stop, tempo, a jump).
  The beat and harmony events do not wake it: a plugin that asked for them gets them with the
  block that does (the beat at the free-running position of that block, the part's harmony if
  it changed while it slept), so an idle arpeggiator that returns `CLAP_PROCESS_SLEEP` is not
  called while idle but on a transport change. Blocks it sleeps
  through still count in `steady_time`. This holds in the
  engine's process and in a plugin worker, where an uncalled block also saves the round trip.
  The host also calls `process` on the block after an accepted `select` (sound contexts), a
  queued `choke_retiring`, `request_process` or `request_flush`, a host command (a parameter
  set, a gesture, an event sent outside a block) or a panic, even if the last status was
  `CLAP_PROCESS_SLEEP`. New voice limits (`oscairn.voice-budget`'s `set_limits`) do not wake a
  plugin; it takes them with its next block. A plugin that owes `CLAP_EVENT_NOTE_END`s after
  a state load (notes it ended while asleep) calls `request_process` so it gets a block to send
  them in.
- **Loading while others play:** while a Performance loads, the player's notes keep reaching
  the Performance playing, and its meters are read
  ([Long requests](control-protocol.md#long-requests)), as the host creates the new instances
  and gives them their state. Every call to a plugin still comes on its main thread (the
  engine's control thread, or the worker's): the host never creates or restores an instance on
  another thread. A plugin playing may so get notes on the audio thread while another
  instance of it, in the same process, loads its state on the main thread: keep
  nothing shared between instances that a load changes without a lock of the plugin's own.
- **Expect a second life:** an instance that has played may be given another Performance's
  state instead of the host loading a new instance
  ([RFC 0021](rfcs/0021-sounds-performances-and-library.md#free-instances-across-a-change-and-instances-kept-warm)):
  once it is silent, the host resets it (`reset`), deactivates it, loads the state and activates
  it, under a new node. More often it is kept loaded, out of the graph, and later reset and played again with
  its own state; it is given another's at a cut, or when keeping it would not fit. It must then sound exactly as a fresh instance given that state, sample for sample (the
  host's render comparison checks the bundled plugins for it): clear voices, delay lines, filter
  memory, envelopes, LFO phases and random seeds on `activate` (and on `reset`), and keep nothing
  from the last state that the new one does not set. `reset` must take effect at once: a note
  in the next block after it must sound, so a voice fade it defers to later blocks would cut the
  notes played at the change. Before giving it the new state the host
  saves its own, and loads that back if the change fails, so saving state must work on an
  instance that has played, and loading it back must restore its sound.
- **A new sample rate while loaded:** when the audio device's rate changes, the host
  deactivates the plugin and activates it again at the new rate, on the main thread and never
  while it processes, in the engine or in its worker, without saving or loading its state
  (parameters and sounds stay as they were). Size rate-dependent buffers and coefficients in
  `activate`, not in `init`, and clear voices and tails there; a plugin that keeps its first
  rate plays out of tune. The maximum block size stays the same.
- **Keep your cost steady:** the host measures each plugin's CPU per block and its memory on
  the device, by plugin ID, version and build, and refuses a Performance, or
  an added plugin, that would go over the device's budget, saying why
  ([RFC 0025](rfcs/0025-resource-budgets.md)). CPU is a running mean of its own CPU time per block
  (its worker's audio thread's; in the engine's process the time of its `process` call), as a share
  of the block period, so a stall of the thread is not counted against it, split into a
  cost at rest (no key held and its output silent for half a second: a release tail is not rest) and a cost per sounding note, with the busiest
  recent load for a part with no note limit; in a part with a note limit, the estimate is at rest plus that many
  notes, so keep your per-voice cost proportional to the voices actually sounding. In a worker,
  memory is what the worker holds of its own (on Linux, not the worker binary and libraries every
  worker shares, which count once); in the engine's process, it is what the process grew by
  while the plugin loaded. A plugin never measured on the device counts as 2% of the block's
  time until it is, and as memory what it declared through `oscairn.memory` when it last played
  on the device, else its package's estimate, else 8 MiB plus the size of its binary (a locked
  worker holds the binary's code resident); so declaring your memory makes the guess yours. A new version starts unmeasured, and so does a new build of the
  same version: the build is the SHA-256 digest of the plugin's files (its bundle on macOS), as
  the Performance lock records it, taken again when any of them is written, so a rebuilt 0.1.0
  is measured again without a version bump. A Performance not open is estimated from the build
  at its saved path; where none is there, from the most any build of that version measured.

## In a worker process

The desktop app runs each CLAP plugin instance in a worker process of its own
([RFC 0010](rfcs/0010-plugin-worker-isolation.md)), so a crash, hang or overrun silences only
that plugin. Effect contexts made from an instance share its worker. LV2 plugins stay in the
engine. The worker is chosen by the app's engine helper (`oscairn-engine`);
`OSCAIRN_PLUGIN_WORKER` names another worker program, and set but empty runs plugins in the
engine. Other hosts (`oscairn-render`, a program using
`Session` directly) run plugins in the engine unless `OSCAIRN_PLUGIN_WORKER` names the worker.
Test your plugin both ways.

What changes for the plugin:

- **Its main thread is the worker's.** Calls arrive over a socket; audio and events through
  shared memory.
- **Time limit:** in real time, a block may take half the block's time (the worker's allowance,
  `OSCAIRN_WORKER_BUDGET_US` or a profile's `compute.workerAllowance` to try others), counted
  from when the engine hands it over; a later one is silenced, and `session.status` counts it as
  a silent block apart from one played late. A late block is not a reset: the plugin finishes
  it, its sound is discarded (its output events come at the start of the next block heard), and
  its voices, envelopes and held notes go on; the dropout fades out and in over about 1 ms. While
  the plugin is still busy with a late block, the engine hands it no new one and keeps those
  blocks' events (at most one block's, releases kept first) for the next block it hands over,
  each at time 0: after a stall, notes and note offs may arrive one or more blocks late, dropped
  only past that bound, where a release that does not fit resets the plugin ([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#the-miss-policy)). A plugin listed in the experimental
  `OSCAIRN_WORKER_EXTRA_BLOCK` gets a period more for each block and is heard one block late:
  it sees the same blocks, events and transport, so a plugin that follows the transport (an
  arpeggiator, a sequencer) sounds a block behind the others
  ([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#one-block-late-for-one-part)). Plugins that do not feed each other render at
  the same time, each in its worker ([RFC 0034](rfcs/0034-parallel-graph-rendering.md)); effect
  contexts of one instance never do. A worker stopped for 250 ms, a block unanswered and no
  other of its plugins handed one, is a failure; one that is only slow never is: its late blocks are silenced and counted,
  and the engine gives up voices to bring it back. Late blocks in the first two seconds after a load, a Performance
  opened or the first restart within a minute are not measured as the plugin's cost.
  Offline rendering waits instead.
- **Output range:** a block with a sample past +120 dBFS (a million) is not heard, in a worker or in the
  engine: it fades out over 1 ms from the last good samples, the plugin playing on unrestarted,
  counted in `session.status`'s `badOutputBlocks`; a quarter second of such blocks in a row lists
  the plugin among `failures` until its output is back in range. A sample that is NaN or infinite
  stops the plugin at once, as before.
- **Memory limit:** 4 GiB by default (`OSCAIRN_WORKER_MEMORY_MB` changes it; 0 is none), read
  every 10 ms as the physical footprint on macOS and on Linux as resident memory less what the
  worker held at its start, before your plugin loaded. When every
  plugin in the worker declares its memory (`oscairn.memory`), the limit is what they declare
  plus half again and 64 MiB. Before each activation the worker sends the engine the new
  declaration and waits while the engine raises the limit, so a mode that needs more (a restart
  the plugin asked for included) is allowed it before it allocates. A smaller mode lowers it
  after the operation, no further than what the worker then holds plus 64 MiB. Each sound
  context prepared after activating adds its declared context bytes to the declaration, and the
  limit is raised for it before the plugin prepares it (for a snapshot prepared beside, for
  every free context until the plugin has said how many it made). A declaration over four
  times the flat limit (1 TiB with none), its sounds included, is refused before the plugin activates or prepares. Past the
  limit the worker is stopped like a crash. On Linux the worker also sets `RLIMIT_AS` to four times the flat limit, and with `OSCAIRN_CGROUP` the
  limit is the worker's cgroup `memory.max`.
- **Restart:** after a crash, hang or too much memory, the worker is
  restarted. Each plugin gets back, in this order: its state as last loaded (with native sounds,
  a snapshot of the whole instance taken when sounds were last prepared beside the playing ones),
  the sounds prepared since and those discarded since, each channel's selection, its parameter
  values as last published (only where every channel selects the same sound: on an instance
  parts share they are one sound's), its active output ports and its voice limits. Then, at the
  start of its first block, before that block's own events, it gets again what it keeps only in
  memory (its controllers, bend and pressure since it was last reset): on each channel the last mod wheel, breath, foot, expression, sustain, sostenuto and soft
  controllers, pitch bend, channel pressure and channel-wide note expressions, and every
  parameter value and non-zero modulation sent to a channel (or to all) since that channel last
  selected a sound or a state was loaded: a shared sound's bus event, edits, values and
  modulation from controls. So apply queued selections before the block's events, and a
  channel-addressed event to the sound that channel selects then. Its output fades in. Held notes
  and tails are lost and notes are not played again: a note restarted from its attack would be
  heard as a wrong note, where the controllers keep the next notes as they were. After three
  restarts within a minute it stays silent.
- **Sharing a process (plugin hosts):** with `OSCAIRN_PLUGIN_HOSTS` (a device profile's
  `compute.pluginHosts`; 3 on the FANTOM-07) several instances, of any plugins, share one worker
  process, a plugin host ([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#plugin-hosts-and-resident-instances)).
  Nothing new may be assumed: a plugin already had to keep nothing per process in globals
  shared between instances, and that now covers other plugins too (another plugin's libraries,
  allocator use and threads are in the same process). Every instance in a host is processed on
  that host's one audio thread, one after another, never two at once, and on a device the time
  limit is the audio callback's deadline, which the host's instances share, not half a block each; instances are loaded into
  and unloaded from a host on its main thread while the others keep playing. A crash or hang in
  any plugin takes the whole host down: every instance in it is restarted as above, and the
  plugin it was put down to gets a worker of its own from then on: for a crash, the one the
  crashing thread was in (the host's audio thread's block or its main thread's call; none for a
  thread of a plugin's own); for a hang, the block or call not finished; for a load that never
  answered, the plugin being loaded. A host failing three
  times in a minute for no plugin known (memory over its limit, a crash on a plugin's own thread)
  is not given up: its plugins each go to a worker of their own, which give up alone. The memory
  limit is the host's, from every declaration in it; `session.status` shares the host's CPU time
  and memory among its instances.
- **Parameter info:** an info rescan is forwarded with the worker's next service. A rescan
  that changes the parameters' IDs or order is ignored until the plugin is loaded again.
- **Reporting:** `session.status` lists each plugin in a worker with its CPU time and memory.
- **Your own threads:** a plugin may start threads of its own in a worker, as in the engine (an
  EQ matching its coefficients, a sampler streaming from disk). Only the worker's audio thread
  has real-time priority; yours run at normal priority. Their memory counts toward the worker's
  memory limit. Thread-check reports them as neither the main nor the audio thread, so call the
  host from them only through CLAP's thread-safe functions (such as `request_callback`), and
  stop them by `destroy`. On a device each one's stack is locked whole, so give it a size: Rust's own
  2 MiB (`std::thread::spawn`) costs 2 MiB of the worker's memory. A restart ends the process and them with it. `process` must not wait
  for them: a block that does is late like any other.
- **Locked memory and large files:** on a device (the instrument and pass-through levels, Linux)
  the worker locks its memory before it loads a plugin: `mlockall(MCL_CURRENT | MCL_FUTURE)`,
  `MCL_FUTURE` where `RLIMIT_MEMLOCK` is unlimited, as on an Oscairn image ([RFC 0025](rfcs/0025-resource-budgets.md)).
  So everything you allocate is resident and locked from the moment it is mapped, which is what
  the audio thread needs, and so is every file you `mmap` readable: the kernel reads the whole
  file in at the `mmap` call and keeps it locked, unevictable, counted in the worker's resident
  memory and its memory limit. A sample pack is up to 1 GiB; mapped, it cannot fit a 1 GB
  device, and the out-of-memory killer ends your worker or others. So:
  - **Do not map large files** (sample packs, the paths `resolve_sample` gives). Open a
    descriptor and read them with `pread` (after `posix_fadvise(POSIX_FADV_WILLNEED)` if you
    like): what you need at prepare (each region's head, loop bodies) into memory you allocate,
    and what you stream on a thread of your own, never the audio thread, into a small fixed
    buffer you allocate once. That memory is locked, as it should be: declare it with
    `oscairn.memory`. The host never locks the page cache, so what `pread` reads through it can be
    taken back by the kernel, and nothing in the worker stops you opening and reading the store's
    files from your own threads.
  - **A mapping you want unlocked** (a small table of contents, an index): `munlock` needs no
    privilege and works under the lock, but after `mmap` the file has already been read in
    whole. Map it `PROT_NONE`, `munlock` the range, then `mprotect` it `PROT_READ`: nothing is
    read in by the `mmap`, its pages are read as you touch them and are not locked. Never touch
    such pages on the audio thread: a page the kernel took back is a disk read there.
  The engine reads the store's files the same way.
- **How their CPU counts:** the budget ([Behaving well](#behaving-well), RFC 0025) measures
  each block's `process` call on the worker's audio thread, in wall time, as in the engine; the
  time limit is how long the engine waits for the block. Neither counts a helper thread's CPU
  time, unless that thread slows the audio thread by taking its core. The worker's whole CPU
  time, every thread's user and system time, is what `session.status` reports (shared among the
  plugins in that worker), and the budget does not use it. So work moved off the audio thread
  is not charged against the budget; on a device with few cores it still competes with audio.
  On an Oscairn image the engine and every worker run only on the profile's audio cores (one of
  four on the EVK and the QEMU image; RFC 0035), so your threads share those cores with the
  audio threads, at a lower priority: a helper thread there gets the time audio leaves, not a
  core of its own.

## Packages and signing

- **Moving to another device:** an exported Performance or Sound
  ([archive](library-archive.md), format 4) carries every build of each CLAP plugin it uses
  that the exporting machine has: its own, and other platforms' added to its plugin store.
  Installing it puts them in the store (`Plugins/clap/<id>@<version>/<platform>/` in the data
  folder). A Performance records each plugin build's digest in its `lock`
  ([format](performance-format.md)). A Performance made on a Mac opens on Linux with a stand-in
  unless a Linux build of the same version went with it or is installed. Keep the ID and
  version stable across platforms, and keep everything the plugin needs inside its bundle;
  files it installs elsewhere do not go with it. Libraries too: a build may load only the
  system's libraries and its bundle's own (macOS: `/usr/lib/`, `/System/`, `@loader_path` and
  `@rpath` into the bundle; Linux: [the allowlist](#the-linux-allowlist) below), so link
  Homebrew's or `/usr/local`'s statically or bundle them.
  `oscairn-sign plugin-package` and `oscairn-plugin-check` check it
  ([the rules](library-archive.md#plugin-packages)). When a device's store already has a different
  build of the same version for a platform, it keeps that one and notes that the incoming build
  was not installed, so give a changed build a new version. The Catalog shows such a package as
  Installed (a different build), not as the repository's, and replaces it with the repository's
  build only when the user chooses to. LV2 plugins
  are not packaged; they must be installed on each device.
- **Signing your builds** ([RFC 0006](rfcs/0006-packages-and-portability.md#signatures)):
  `oscairn-sign key author.key` makes your key (keep it private; it is readable only by you),
  and `oscairn-sign build author.key clap <id> <version> <platform> MyPlugin.clap` writes
  `MyPlugin.clap.sig` beside the build, over its ID, version, platform and digest. Platforms
  are `linux-arm64`, `linux-x86_64`, `macos-arm64`, `macos-x86_64` and `windows-x86_64`. Ship
  the `.sig` beside the bundle: exports carry it. Re-sign after every rebuild; a signature over
  another build is left out. Publish your key's ID (shown by `oscairn-sign key`) so users can
  check it. `oscairn-sign verify archive.olib` lists who signed what in an archive.
  To ship the plugin alone, `oscairn-sign plugin-package --key author.key --license <spdx>
  --license-file COPYING --source <url> <commit-or-tag> MyPlugin.olib clap <id> <version>
  <name> <platform>=MyPlugin.clap...` packs your signed builds into a
  [plugin package](library-archive.md#plugin-packages), which installs them into the store,
  with its license texts and notices and where its source is (the store records the license
  expression, which `plugins.list` gives as `license`); a GPL, LGPL or AGPL plugin
  package is refused without its source and a license text
  ([license and source](library-archive.md#license-and-source)).
  A bundle holding several plugins is signed for all of them at once (`oscairn-sign build`
  takes the IDs comma-separated) and packed once, each plugin named with `--plugin <id>
  <name>`; a plugin whose version is not the package's is `<id>@<version>` to both. A preset-discovery provider in it is not a plugin and is neither listed nor signed.
  `--estimate <platform> <cpu> <memory-bytes>` gives a build its resource estimate
  ([RFC 0025](rfcs/0025-resource-budgets.md#status)), as `oscairn-plugin-check` prints it
  on that platform: a device that has not measured your plugin itself counts it at this,
  not at the default of 2% of the audio time and its memory guess, when it checks what fits. Installing
  a Performance or Sound that will not fit says so, and the library marks it.
  A release that opens the sounds saved with your earlier versions says so with
  `--opens-state-from <id> <oldest-version>`, and what may sound different with
  `--sound-changes <id> "<text>"` (plain American English, at most 1,000 bytes, such as
  "Notes no longer stick when a chord is released during the glide."; leave it out when nothing
  sounds different) ([RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md#the-publishers-claim)).
  This is a promise, for a state saved by any version from `<oldest-version>` up to this one:
  it loads, the audio and note ports are the same, every parameter keeps its ID, value and
  meaning, nothing the state holds is dropped, and it sounds the same except as
  `--sound-changes` says. Only make it when all of that holds; a fix that changes a parameter's
  range or meaning, or drops a port, starts a new `<oldest-version>` at this release. Both
  versions must be dotted numbers (`0.4.6`, at most four parts). The claim is signed by the
  archive's signature only, so pack with `--key`, the same key that signed the builds: a device
  keeps it from no other archive (`plugins.list` shows it as `opensStateFrom`). Nothing moves
  on its own: the claim lets a musician move their sounds to the new version on purpose.
  A sound saved with a version that is not installed plays at the newest installed (or bundled)
  version of the same major version that is not older, claim or not (#988, #996), unless that
  release's `opensStateFrom` is newer than the saved version. When both a sound-unchanged release
  and one carrying a cumulative `--sound-changes` note are installed, the sound-unchanged one is
  preferred; when only a release with `--sound-changes` is installed, it still plays rather than
  leaving the part silent, while Settings' Plugins page still surfaces `--sound-changes`. So a
  release whose state breaks with older ones of the same major version must say so with
  `--opens-state-from`, or move to a new major version.
  A move loads each saved state into your new version (in a worker of its own, offline), reads
  your parameters back to compare them with what the old version reads from the same state, and
  saves the state again with your new version's state save; so your state load must take every
  older state the claim covers, and your parameter values must be readable right after it.
  Check the claim before publishing: `oscairn-plugin-check NEW.clap <id> synth|effect
  --state-from OLD.clap <old-version> [--param ID=VALUE]... [--sound-changes]` plays your
  defaults (and, with `--param`, a state with those settings) in the old build, saves them, moves
  them to the new build as a musician's move does and plays them again. It fails when a state does
  not move (it does not open, or the ports changed), when a parameter reads back differently (named
  with both values), and, unless you pass `--sound-changes` because your release says what sounds
  different, when the new render differs by more than -60 dB below the old one; with it the
  difference is printed for you to judge. A parameter that only the new version has is reported as a
  note ("new parameter 45 at its default") and does not fail, when with the old state loaded it sits at
  its default and the render is unchanged within -60 dB; a changed value, a dropped parameter or a
  different render fails. `--state FILE`, `--asset NAME=FILE`, `--library FILE` and `--sound ITEM` work
  with `--state-from` as they do without it: the old build plays that content (`--param` edits it),
  which a sampler needs, as its defaults are silent. Give the old version as the plugin's own, not the
  package's: a package that bundles several plugins has a version of its own, and the check refuses a
  version the old build does not have, naming the plugin's ("give the plugin's own version, not the
  package's: ID is 0.2.10 in that archive"). A note effect (no audio out) is compared by the MIDI it sends instead of a render. The check needs `oscairn-plugin-worker` (beside it, or named by `OSCAIRN_PLUGIN_WORKER`), as a move opens plugins only in workers. Run it against every published version from your
  `--opens-state-from` version up to this one. It proves the states it played, not every sound a
  musician made. Give it edited states, not only your defaults: each `--param` setting a musician would change,
  as a default state can hide a parameter the new version reads differently. A state that is silent in
  the old build fails the check, as it would prove nothing.
  Samples or patches your plugin reads ship as an asset package (`oscairn-sign asset-package`),
  named by your plugin package with `--asset-dependency <library-id> <least-version>`: the
  Catalog lists it under Content, and one installed only because your package needed it says
  Installed with your package's name.
  Package format 4 ([RFC 0050](rfcs/0050-packages-with-multiple-part-types.md)) puts all of this in one
  package: `oscairn-sign package` (built as `package-cargo/release/oscairn-sign`) packs your
  builds, your asset libraries (`--assets`), your init library (`--library`) and example libraries
  (`--library ... --optional`) with one signature, and Oscairn installs it with `library.install` or
  from a repository: every required part, and the example libraries the user leaves ticked. Your asset
  library's ID is yours on a device: another publisher's package carrying the same ID is refused, and a
  version once published must keep its files (give changed voicings a new version).
  To publish to Oscairn's package repository, sign the archive too and follow
  [Publishing a package](developer-guide.md#publishing-a-package). Submit one archive holding
  every platform's builds, signed once; the repository stores it in pieces, so a device
  downloads only what all platforms share and its own platform's builds
  ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#pieces-the-format)), and makes a
  **ready-made archive per platform** of each version from them, with your manifest and
  signature unchanged and the other platforms' builds left out. Link to those from your release
  notes, never to a file in the submissions repository:
  `https://packages.oscairn.org/exports/<package ID>/<version>/<package ID>-<version>-<platform>.olib`
  (`<package ID>-<version>.olib` for a package with no builds), which sends a browser on to the
  file. An archive that leaves out builds its manifest lists is read only where the left-out builds
  are for other platforms: one for the reading device's platform must be there. `oscairn-sign
  verify` lists each left-out build as an `absent ...` line, and `--platform <platform>` requires
  that platform's builds; `oscairn-sign archive` refuses to sign such an archive again (its manifest
  would lose those builds), and the repository refuses it as a submission.
- **Installing code:** a device installs a build signed by a key its trust store trusts for
  plugins without asking. A build that is unsigned or signed by an unknown key is installed
  only after the user agrees (`acceptUnsignedCode`; the desktop's Install anyway). Installing
  from a repository a build signed by the key the repository lists as your publisher key, the
  desktop asks once whether to trust you to install plugins, naming you, the repository and
  your key's fingerprint, with no Install anyway; once trusted, your later builds install
  without asking. Nothing trusts a publisher on its own: the repository listing a package does
  not, and only the Oscairn project's own key is built in. A build
  signed by a revoked key is never installed. A repository's revocation list can withdraw a
  version of your package or revoke your key: that version, or everything your key signed, is
  then never offered or installed from it (from any repository when the official one revokes your
  key), and devices that have it installed keep it and tell their user who withdrew it and why
  ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#the-revocation-list)). A revoked
  build stops only its own platform: devices on it refuse it, and that platform's ready-made
  archive is no longer made; other platforms keep the version. An archive installed from a file
  is checked against the lists the device last read from the repositories it has on. To retire a
  bad release yourself, yank it: a yanked version still installs where a lock names it.
- **A plugin that is not here,** in another version, or that fails to load opens as a
  stand-in: silent, its ports and parameters as saved, its state written back unchanged, so
  installing the plugin later brings the sound back.

### The Linux allowlist

A Linux build (`linux-arm64`, and `linux-x86_64` too) runs on the device's image, so it may
load only what every image carries and need no newer glibc or libstdc++ than the image's:

- **Libraries (`DT_NEEDED`):** glibc's `libc.so.6`, `libm.so.6`, `libmvec.so.1`, `libdl.so.2`,
  `libpthread.so.0`, `librt.so.1` and the loader, `ld-linux-aarch64.so.1`
  (`ld-linux-x86-64.so.2` on x86-64);
  GCC's `libgcc_s.so.1` and `libstdc++.so.6`; ALSA's `libasound.so.2`; and the windowing and
  font libraries `libX11.so.6`, `libXext.so.6`, `libXrandr.so.2`, `libXinerama.so.1`,
  `libXcursor.so.1`, `libXrender.so.1`, `libfreetype.so.6` and `libfontconfig.so.1`. Each is in
  both images below. Link everything else statically, even what an image happens to have for
  the host (`libsndfile` is in the QEMU image's and not the EVK's): not `libGL` (no image has it).
- **No RPATH or RUNPATH.** A Linux `.clap` is one file, with nothing beside it to find.
  (`oscairn-sign` accepts `$ORIGIN` entries only so a build folder can find its own libraries;
  any other entry is refused. Oscairn's own releases have none, and the package repository's
  import refuses any.)
- **Symbol versions (`DT_VERNEED`):** none newer than the image's, and no `GLIBC_PRIVATE`:

  | Image | glibc | Newest `GLIBC_` | libstdc++ | Newest `GLIBCXX_` |
  | --- | --- | --- | --- | --- |
  | QEMU ARM64 (`oscairn_qemu_aarch64_defconfig`) | 2.44 | `GLIBC_2.44` | GCC 15.3.0's, `libstdc++.so.6.0.34` | `GLIBCXX_3.4.34` |
  | i.MX8M Mini EVK (`oscairn_imx8mm_evk_defconfig`) | 2.44 | `GLIBC_2.44` | GCC 15.3.0's, `libstdc++.so.6.0.34` | `GLIBCXX_3.4.34` |

  Both are Buildroot 2026.11 (`os/scripts/container-build.sh`) with its own toolchain: its
  `package/glibc/glibc.mk` has glibc 2.44 (`2.44-92-gc7f65355`), its default GCC is 15.3.0, and
  `readelf -V` of each image's `/lib/libc.so.6` and `/usr/lib/libstdc++.so.6`, built with Buildroot
  2026.08.1 (the same glibc and GCC releases), gave the newest versions above.
  `oscairn_qemu_aarch64_rt_defconfig` has the same toolchain lines and
  was not read built. A build made on GitHub's `ubuntu-24.04-arm` runner (glibc 2.39, GCC 13)
  fits: Oscairn Arpeggiator and Oscairn Effects built as their CI builds them need only
  `libc.so.6`, `libm.so.6`, `libstdc++.so.6`, `libgcc_s.so.1` and the loader, up to `GLIBC_2.38`
  and `GLIBCXX_3.4.32`. A build made on a newer distribution than the image can need a newer
  version, and then does not load on a device.

`oscairn-sign plugin-package` refuses a build that breaks any of these, reading each ELF file
itself (no `readelf`); `oscairn-sign verify` lists each problem as an `outside` line, which the
package repository's checks refuse, and `oscairn-plugin-check` reports it. The libraries and
the newest versions are in `core/package/rust/src/libraries.rs`, tested by `package-rust`;
raise the versions with the image's Buildroot, never ahead of it.

## The Rust SDK

New Oscairn plugins are written in Rust ([RFC 0048](rfcs/0048-plugin-sdk.md#4-the-sdk)) on the `oscairn-plugin`
crate in `sdk/rust` (MIT; [its README](../sdk/rust/README.md) has the whole API). A plugin is a type implementing
`Plugin` and exported with `oscairn_plugin::entry!(MyPlugin)`; the crate does the CLAP side, and so most of this
page:

- **Parameters** are one table (`const PARAMS: &[Param]`): id, name, module path, range, default, unit, stepped or
  named values, flags and the `oscairn.ui` hint (widget, priority, group, role, rich view field and index). From it
  come `clap.params` with value texts and the hints. `value_to_text` and `text_to_value` override the table's text
  both ways (`Err(())` refuses). Values are atomics, set by
  the host's events before the plugin sees them. The `oscairn-plugin-derive` crate (optional) declares the table as
  a `#[repr(u32)]` enum with `#[derive(Params)]`, each variant's discriminant its id and its `#[param(min = ...,
  max = ..., default = ..., ...)]` the `Param` builder calls, and checks it at compile time (`check_params`: equal
  ids, ranges, defaults, whole steps, a label for every step); sdk/rust/README.md has an example.
  A plugin whose models set defaults (a loaded model's) reports them through `Plugin::param_default`, which the
  param info reads, and calls `Host::rescan_params` (from `on_main_thread`, after `Host::request_callback` on the
  audio thread) with `CLAP_PARAM_RESCAN_INFO`, and `CLAP_PARAM_RESCAN_VALUES` when it set values too. The host takes
  the new default in place, within the parameter's range, and the editor marks what differs from it. Reading it waits
  for a block in progress; a plugin with no `param_default` or `param_hidden` of its own sets
  `DYNAMIC_PARAM_INFO = false`, and the host's questions are answered from the table without waiting.
- **Processing** is split at every event: `event` at its own sample (even out of order), `render` for each run of
  samples between two events, with the input copied into the output port of the same index first, so an effect
  works in place. Events in an event space the plugin did not ask for are ignored without splitting the render; `render` is called once
  at the end of every block for the remaining run, possibly with zero frames. MIDI notes arrive as CLAP note
  events. `block.note_end` sends NOTE_END at `start + at`, capped at the block's frames; `status` returning
  `Status::Sleep` is [asleep means not called](#behaving-well). Nothing the crate does on the audio thread
  allocates or locks; the plugin's own `render` and `event` must keep it so.
- **State** is the parameter values by id and the plugin's own body, with its `STATE_VERSION`: `load` is told which
  version wrote the body, a newer one than the build reads is refused, and `load_foreign` takes a state an earlier,
  non-SDK build saved, so a port keeps its users' sounds. A port whose states another build reads writes the whole state
  from `Plugin::save_state` (the crate then writes those bytes unchanged). That is what a release's
  [claim](#packages-and-signing) (`--opens-state-from`) promises; check it with `oscairn-plugin-check --state-from`.
- **Oscairn extensions** by a constant each: `oscairn.memory` (`DECLARES_MEMORY`), `oscairn.asset-dependencies`
  draft 2 (`LISTS_ASSETS`, and `Host::resolve` for `oscairn.assets`), and `oscairn.voice-budget` draft 1
  (`VOICE_BUDGET`, `HONORS_VOLUME`) or draft 2 (`VOICE_IMPORTANCE`), whose order over the plugin's own voices is the
  crate's `voices` module; `oscairn.effect-contexts` (`EFFECT_CONTEXTS`), `oscairn.item-choice` (`ITEM_CHOICE`), the
  output lanes of `oscairn.param-target` (`LANES`), widget data feeds of `oscairn.widget-data` (`FEEDS`,
  [above](#data-feeds-for-widgets)), `oscairn.beat` and `oscairn.harmony` events (`BEAT_EVENTS`,
  `HARMONY_EVENTS`), `oscairn.ui-channel` (`UI_CHANNELS`, [UI channels](#ui-channels)), and `oscairn.ui`'s tabs, icons,
  seconds and algorithms. A [layout file](layout-file.md) ships in
  `Layouts/` beside the build and binds the table's module paths, fields and indexes.
- **Notes** for an instrument's own voice pool are the crate's `notes` module, the note side of the C++ Engine: pass
  each event to `Notes::event` and call `Notes::advance` after each run. It picks the voice a note takes (a free one,
  else the one fading furthest, else the oldest, with its NOTE_END), holds released keys while the channel's sustain
  pedal is down, releases only the oldest held voice of a key on a MIDI note off (`Event::NoteOff`'s `midi`), fades
  chokes and CC 120 over 3 ms, releases pedaled voices too on CC 123, and keeps each voice's pressure and volume
  expressions and each channel's bend and mod wheel. The plugin's `Voice` starts and releases its sound, multiplies
  by `Slot::gain` and calls `Notes::finish` when its release has died away.
- **Sound contexts and snapshots** (`SOUND_CONTEXTS`, `SOUND_SNAPSHOTS`) are the crate's `contexts` module: the slots,
  the queued selections, and the pins that keep a sound while a voice of it sounds. The plugin says how a sound is
  built and read (`Sounds`) and keeps its own voices, calling `voice_started` and `voice_ended`.
- **CLAP's own**: latency, tail, render mode, port activation, preset discovery and loading, sysex, and notes,
  parameter changes and gestures sent out of a block.
- **What a host asks while a block runs** (the item choice, instance-dependent value texts, preparing a sound) goes to
  objects the plugin gives out once, `main_thread()` and `sound_contexts()`, never to `&mut self`: that would cost the
  block its audio. They share with the audio side by atomics or a queue.
- **An editor in a DAW's window** (`clap.gui`): `const GUI` says whether the editor embeds, floats, or both
  (`gui::Gui::ANY`), and `MainThread::editor(floating, controls)` makes a `gui::Editor` for each `create`, the
  toolkit's side; `controls` (`gui::Controls`) is what it edits: `edit(id, value)` and `gesture(id, begin)` store the
  value at once and tell the host at its next block or flush, as the plugin's own CLAP gesture and value events (one
  begun and ended between two blocks is told too), `params()` reads the values and `text(id, value)` their text.
  The crate answers the host:
  - **Embedded first:** `get_preferred_api` names this system's API, `cocoa` on macOS, `win32` on Windows, `x11` on
    Linux when `DISPLAY` is set (Xwayland's included). `set_parent` hands the editor the host's NSView, HWND or X11
    window as a `gui::Parent`, once, and only a window of that API, not null; the editor shows only once it has one.
  - **The floating fallback:** with no X server to embed into (a Linux desktop on Wayland alone), or a plugin that
    sets `floating` alone, the preferred API is floating: `x11` with a `DISPLAY`, else `wayland` with a
    `WAYLAND_DISPLAY`; `cocoa` and `win32` float too. A blank or missing API is the plugin's choice when floating.
    An editor that cannot embed into the window it was given returns `Err` from `attach`: the crate logs the reason
    and `set_parent` fails, so the host can destroy it and create a floating one. When the person closes a floating
    window, the editor calls `Host::gui_closed`. `set_transient` is refused, and `suggest_title` (UTF-8 or not, cut
    at 256 characters) reaches a floating editor only.
  - **Sizes:** `get_size` is the editor's, kept within 1 to `gui::MAX_SIDE` (16384). An embedded editor with
    `hints()` is resizable: `adjust_size` fits any size (zero or huge too) to its bounds, the axes it can resize and
    its aspect, and `set_size` takes only a size `adjust_size` would keep; a fixed-size editor takes only its own size.
    A floating one is not resized by the host (CLAP). `set_scale` passes only 0.25 to 16.
  - **Hostile calls:** before `create` or after `destroy`, every call fails; a second `create` without a `destroy`,
    null pointers and other systems' windows are refused; `destroy` may come twice. A panic in the editor drops it
    (the instance keeps playing), and a call made from inside another (a host answering `gui_request_resize` at once)
    fails rather than waits. An editor the host never destroys is dropped with the instance.
  - **The editor's own work:** all its calls are on the host's main thread; on Linux it registers its display
    connection or a timer with the host (`clap.posix-fd-support`, `clap.timer-support`) for its events, as
    [the plugin's window](#the-plugins-window) says. Oscairn's own DAW plugin embeds its whole UI into the same
    three APIs (`hosts/plugin-clap`, ctest's `plugin-clap-gui`), without the SDK.
  - **A UI module as the editor (floating-window fallback):** a UI built from [the Oscairn elements](elements.md)
    (`sdk/elements`) is the same program on Oscairn and in another host. Ship the module's program beside the plugin,
    set `GUI = Gui { embedded: false, floating: true }`, and return
    `gui::Module::new(<the program's path>, controls).with_size(w, h)` from `editor` (`plugin_path()` finds the
    folder). Shown, the editor runs `<program> --stdio` as a process of its own, in a floating window on macOS and
    Linux; hidden or destroyed, it kills it; a module that exits (its window closed) is reported to the host as closed,
    and the next show starts it again. The two speak a line wire over the module's standard input and output (the
    table, values, texts, sets, gestures and `title` from `suggest_title`, documented on `gui::Module`); the module's
    standard error goes to the host's log. A module's lines are checked: unknown ids, values that are not finite and
    other lines are passed over, and a line over 4096 bytes ends it. Not yet: embedding the module in the host's
    window, UI channels (meters stay at 0) and the theme. `tests/module.rs` and
    `examples/reactive-sine/tests/clap_gui.rs` test the full floating `clap.gui` lifecycle.
- **Two examples** are built and checked with every build: `sdk/rust/examples/gain` (an effect with a layout file)
  and `sdk/rust/examples/sine` (an instrument on `notes`, with the voice budget). ctest's
  `control-plugin-check-rust-effect` and `control-plugin-check-rust-instrument` run `oscairn-plugin-check` on them,
  and `rust-sdk-cargo` the crate's own tests, which load plugins through their `clap_entry` with the crate's test
  host (`oscairn_plugin::testing::Harness`).

Scaffold a new Rust plugin (with `#[derive(Params)]`, `Harness` tests, `Layouts/`, and multi-platform CI + signing) via
`python3 tools/oscairn-new.py my-synth --lang rust --kind instrument` (ctest's `sdk-oscairn-new`). A host extension
without a method is reached through `Host::as_ptr` and `oscairn_plugin::sys`.

## JUCE plugins

A JUCE plugin becomes a CLAP through [clap-juce-extensions](https://github.com/free-audio/clap-juce-extensions). It keeps
its own window on the desktop, and on a device it gets the generated editor: the wrapper turns the
`AudioProcessorParameterGroup` tree into module paths (so groups become pages and tabs), and value texts come from the
parameters' `getText`. `sdk/juce` ([RFC 0048](rfcs/0048-plugin-sdk.md#4-the-sdk), MIT) adds `oscairn.ui` hints from the
same parameters, without a change to the plugin's code. In the plugin's CMakeLists.txt, after
`clap_juce_extensions_plugin(TARGET MySynth ...)`:

```cmake
set(OSCAIRN_CLAP_INCLUDE_DIR path/to/oscairn-clap/include) # the folder with oscairn-clap/ui.h
include(path/to/oscairn/sdk/juce/oscairn-juce.cmake)
oscairn_juce_clap(MySynth)
```

What it fills in:

- an `AudioParameterBool` is a switch;
- an `AudioParameterChoice` is a list, where the CLAP range is the choices' indexes: build with
  `CLAP_USE_JUCE_PARAMETER_RANGES DISCRETE` (or `ALL`). With the wrapper's default (`OFF`) a choice is 0 to 1 in CLAP, and
  gets no list;
- parameters in one module whose names carry one envelope stage word each (`Delay`, `Attack` or `Atk`, `Hold`, `Decay` or
  `Dec`, `Sustain` or `Sus`, `Release` or `Rel`), the rest of their names the same (`Amp Attack`, `Amp Release`), are one
  envelope view and one group, when there is an attack and a release and no stage twice;
- when every time of such an envelope has a label of `s` or `ms` (`getLabel`), the view's stages are drawn by time,
  through the parameter's `NormalisableRange`.

Roles, priorities and value icons are left to the host's guesses from names and value texts, as for any plugin without
hints. A plugin that wants more (its own pages, roles, an FM view) implements `oscairn.ui` itself. The adapter reads the
JUCE parameters through each param info's cookie, the wrapper's `JUCEParameterVariant`, and takes the plugin's
`get_extension`, `activate` (hints are read again at each activation) and `destroy`; `get_extension` takes no lock and
allocates nothing. Its tests (ctest's `oscairn-juce`) run on stand-ins for JUCE's classes, so Oscairn's CI downloads no
JUCE; a build against real JUCE is not yet tested.

## The C++ SDK

For C++ (a port of existing DSP code), `sdk/cpp` is a header-only library, `oscairn-sdk/plugin.hpp` (MIT; [its
README](../sdk/cpp/README.md) has the whole API), on the CLAP headers and the extension headers in
`core/clap-ext/include` alone. In CMake link `oscairn_sdk`; elsewhere put `sdk/cpp/include`, `core/clap-ext/include`
and the CLAP headers on the include path. A plugin is a class with static tables, ended by `OSCAIRN_SDK_ENTRY(MyPlugin)`:

- **Parameters** are one table (`static constexpr oscairn::sdk::Param params[]`): id, name, range and default, then
  `.module()`, `.unit()`, `.stepped()` or `.labels()`, `.hidden()`, and the `oscairn.ui` hint (`.widget()`,
  `.priority()`, `.group()`, `.role()`, `.rangeHigh()`, `.view(view, field, index)`) and `.tab()`. From it come
  `clap.params` with value texts both ways, the hints (draft 6, also answered for drafts 3 to 5) and the pages and tabs
  of `static constexpr oscairn_ui_tab_t tabs[]`, so the [generated editor](#the-generated-editor) needs nothing else.
  A table with a repeated or zero id, a default outside its range, or labels that do not fill a stepped range does
  not compile. Values are atomics, clamped (stepped ones rounded) and set by the host's events before the plugin sees
  the frames after them; a value for one note, port, channel or key is not the parameter's value and is ignored.
- **Processing** is split at every event: `event(header, block)` at its own sample for every event but a parameter
  value, `render(block)` for each run of frames between two (`block.output(port, channel)` and `block.input()` already
  start at the run's first frame). An instrument's outputs start silent, so it adds into them; an effect writes every
  sample. `block.noteEnd()` sends NOTE_END. `status(inputSilent)` returning `CLAP_PROCESS_SLEEP` is
  [asleep means not called](#behaving-well). Nothing the SDK does on the audio thread allocates or locks.
- **State** is the Rust SDK's format, byte for byte: the parameter values by id and the plugin's own body
  (`save(body)`), with its `stateVersion`. `load(version, body, size, params)` is told which version wrote the body; a
  newer one than the build reads, a damaged state and one over 16 MiB are refused with every value left as it was;
  `loadForeign` takes a state of another format, an earlier non-SDK build's, so a port keeps its users' sounds. A
  state or preset load starts from every parameter's default.
- **Presets**: `using Presets = ...` (as in `oscairn-clap/preset-discovery-plugin.hpp`) adds preset discovery to the
  entry, and `loadPreset(kind, location, key, params)` adds `clap.preset-load`, telling the host when it loaded.
- **Voice budget**: a member `oscairn::sdk::VoicePool<N> voices` adds `oscairn.voice-budget` draft 2 (and draft 1):
  `voices.start(context)` gives a new note its slot by the budget's order (marking a voice past a limit `c.ending`,
  which the plugin fades out), the SDK gives up voices past a lowered limit at each block's start, and the voices'
  notes, count and importance list are reported from the pool. The plugin keeps each voice's `c.loudness`, `c.held`,
  `c.pedaled` and `c.ageMs` current; [Voice budget](#voice-budget) says what they mean.
- **Threads**: render and a load never run at once. The plugin object sits behind one flag that the audio thread only
  tries: a block that comes while the main thread loads a state or a preset is silent rather than late.

The example, `sdk/cpp/examples/sine` (sixteen voices with the pool, an envelope view, pages and tabs, two factory
presets), is built with every desktop build; ctest's `sdk-cpp` runs the SDK's tests on it through its `clap_entry`, and
`control-plugin-check-cpp-instrument` runs `oscairn-plugin-check` on it.

Scaffold a new C++ plugin (with `CMakeLists.txt`, `src/plugin.cpp`, `Layouts/`, and multi-platform CI + signing) via
`python3 tools/oscairn-new.py my-synth --lang cpp --kind instrument` (ctest's `sdk-oscairn-new`). Not in the header yet:
sound contexts (use `sound-contexts-plugin.hpp`), the FM algorithm, stage seconds and value icons of `oscairn.ui`, and
the other Oscairn extensions the Rust SDK has; `get_extension` of your own is the way to add one meanwhile.

### VST3 and AU

A plugin made with the SDK is a CLAP plugin; VST3 and, on macOS, AU v2 come from
[clap-wrapper](https://github.com/free-audio/clap-wrapper) ([RFC 0048](rfcs/0048-plugin-sdk.md#5-export-beyond-oscairn),
step 10), not from a converter of Oscairn's. `sdk/cmake/daw-formats.cmake` is the configuration, used when the build
has `OSCAIRN_DAW_FORMATS=ON`: it fetches clap-wrapper 0.18.0, the VST 3 SDK 3.8.0 and, on macOS, Apple's AudioUnitSDK
1.1.0 at pinned commits, runs the license check below, and gives two functions:

- `oscairn_add_vst3(<module> OUTPUT_NAME <name> BUNDLE_IDENTIFIER <id> BUNDLE_VERSION <version> [PATH_VAR <var>])`
  makes `<name>.vst3`.
- `oscairn_add_auv2(<module> OUTPUT_NAME ... INSTRUMENT_TYPE aumu|aufx|aumf MANUFACTURER_NAME <name>
  MANUFACTURER_CODE <4cc> SUBTYPE_CODE <4cc>)` makes `<name>.component` (macOS only; nothing elsewhere). Apple keeps
  all-lowercase manufacturer codes for itself, so the function refuses one.

`<module>` is a CMake `MODULE` library holding the plugin's `clap_entry`: the wrapper finds the plugin by looking the
symbol up in its own module, so the functions export it beside the format's entry points. For a Rust plugin, build
the crate once more as a static library (`cargo rustc --release -p <crate> --crate-type staticlib`), link that into
the module and keep the symbol (`-Wl,-u,_clap_entry` on macOS, `-Wl,-u,clap_entry` elsewhere).
`sdk/rust/CMakeLists.txt` does exactly this for the two examples (`oscairn-example-gain.vst3`, `.component` as
`aufx Exgn Oscn`; `oscairn-example-sine` as `aumu Exsn Oscn`). For now the configuration is used from this
repository's build; a template repository that carries it is still to come (issue 403).

What carries over: the parameters (the wrapper maps CLAP's by id, so a project's automation finds them again; the
list is fixed, as VST3 has no rescan of it, which is why `PARAMS` is one table) and the state (the CLAP state, kept
whole). What does not: Oscairn's own extensions, which only Oscairn's host asks for. The wrappers keep their own
copy of the values: after a state or preset load the SDK calls the host's `params.rescan` with
`CLAP_PARAM_RESCAN_VALUES`, without which an AU shows, and saves into the next project, the values from before the
load. A plugin written without the SDK must do the same. Steinberg's validator activates the plugin at rates up to
1,234,567.8 Hz; `Plugin::accepts_rate` refuses past 768 kHz by default, so the examples widen it (they size nothing by
the rate), and a plugin that does size buffers by it chooses its own bound.

Checks, in ctest with the formats built: `sdk-vst3-<example>` runs Steinberg's validator on each VST3, and
`sdk-vst3-host-<example>` and `sdk-auv2-host-<example>` load each format through its own API (the VST3 SDK's hosting
classes, AudioToolbox) with `oscairn-daw-formats-test --plugin`, automate a parameter, save the state, load it into
another instance and check the value came back, refuse torn and foreign states, and for an instrument check that a
note sounds; no block may allocate. CI's `daw-formats` job runs them and `auval -strict` on each Audio Unit.

**Licenses.** The configure stops unless the VST 3 SDK (and each of its parts the wrapper compiles: `base`, `cmake`,
`pluginterfaces`, `public.sdk`) is MIT and 3.8 or later, clap-wrapper is MIT and the AudioUnitSDK is Apache-2.0
(`sdk/cmake/daw-format-licenses.cmake`; ctest's `sdk-daw-licenses-*` show it refusing a GPL, an older and a
mislicensed tree). Under those licenses a plugin of any license, closed source included, may ship VST3 and AU: keep
their notices with the binaries. Before 3.8 the VST 3 SDK was GPLv3 or Steinberg's proprietary license, which the
check refuses. The check does not cover the trademarks: Steinberg's `VST3_Usage_Guidelines.pdf` (in the SDK) asks
that a product which names "VST" or shows the VST Compatible logo shows that logo next to the name (packaging, every
web page, documentation, About box), never puts "VST" in a company name, and credits Steinberg where the logo does
not fit; read it before you publish. Signing and notarization of each format are yours.

### A standalone app of your own (permissive)

[RFC 0048 step 11a](rfcs/0048-plugin-sdk.md#5-export-beyond-oscairn): `sdk/cmake/standalone.cmake` builds a plugin as
[clap-wrapper](https://github.com/free-audio/clap-wrapper)'s standalone app (MIT): the plugin linked in, the
platform's audio and MIDI (CoreAudio and CoreMIDI; WASAPI and WinMM; PipeWire or JACK and the ALSA sequencer), its
Audio/MIDI settings, and a window that shows the plugin's CLAP GUI. No Oscairn code is in it beyond the MIT SDK and
headers, so your license stands; for Sounds, the Library and import, the Oscairn-shell standalone (step 11, AGPL) is the
other choice. Build the crate as a static library (`cargo rustc --release --crate-type staticlib`), import it as a CMake
target, and:

```cmake
include(path/to/sdk/cmake/standalone.cmake) # fetches clap-wrapper 0.18.0
oscairn_add_standalone(my_synth_app LIBRARY my_synth_code PLUGIN_ID com.example.synth OUTPUT_NAME "My Synth"
    BUNDLE_IDENTIFIER com.example.synth.standalone BUNDLE_VERSION 1.0.0 CARGO_DIR ${CMAKE_SOURCE_DIR} PACKAGE my-synth)
```

Configuring runs the license check (`sdk/cmake/standalone-licenses.cmake`), and stops if anything the app carries is
not permissive: the wrapper, the CLAP and Oscairn extension headers, RtAudio and RtMidi when the build takes them (each
must be an MIT-style license, never the GPL), and every crate your package reaches in `cargo metadata` (MIT,
Apache-2.0, BSD, ISC or Zlib). Linux needs the X11 headers, PipeWire's or JACK's for audio (without either the
configure stops, unless `CLAP_WRAPPER_STANDALONE_RTAUDIO` and `RTAUDIO_SDK_ROOT` give RtAudio), and ALSA's for MIDI.
The SDK's sine and reactive-sine examples are built so with `-DOSCAIRN_DAW_FORMATS=ON`
(`oscairn_example_sine_standalone`, `oscairn_example_reactive_sine_standalone`; on Linux only with those audio headers).
`sdk-standalone-smoke` and `sdk-standalone-smoke-reactive-sine` play them through the app's own host, with an audio
device and a MIDI port of the test's own so nothing real is opened: the plugin opens by id, the MIDI input is opened by
default, silence before a note, sound for a note-on and silence after its note-off; `sdk-standalone-smoke-reactive-sine`
additionally verifies `clap.gui` (`get_preferred_api` and `is_api_supported`) on the standalone instance. The
`sdk-standalone-licenses-*` tests check the license check itself. The SDK's CLAP GUI shows a UI module in a floating
window (`gui::Module`, above); in-process embedding into the wrapper's own window is deferred.

## Testing

Copy the reference plugins' tests in `core/engine/tests/` and `plugins/`: deterministic
offline rendering with `oscairn-render`, rendering that never allocates, state round trips,
and the same tests with the plugin in a worker process (`control-rust-in-workers`). Run them
under AddressSanitizer and ThreadSanitizer. Two checks run on a plugin as built, without
writing tests:

- `oscairn-plugin-check PLUGIN ID synth|effect [--param ID=VALUE] [--state FILE] [--asset NAME=FILE]` (built as
  `build/control-cargo/release/oscairn-plugin-check`): the path a musician's sound takes. The plugin
  plays in a part, is saved to the library and opened again with every parameter as saved, is
  exported in an archive with its build, and is installed on a fresh device, where it opens
  from the plugin store and plays the same. `--juce-state NAME=VALUE` sets an attribute in a
  JUCE plugin's saved state, as choosing a program in its window would. With
  `--add-build linux-arm64=PATH --keep-archive FILE`, the archive also carries another
  platform's build; `oscairn-plugin-check --install FILE synth|effect` on that platform installs
  it and checks it opens from the store and plays. A note effect (CLAP feature `note-effect`,
  or note ports in and out with no audio output) is played notes, with the transport playing at 120 BPM
  for the first 1.5 s, and must send notes, through its part's MIDI out, instead of making sound: its
  own from the transport (a sequencer) or those it was given, transformed. An effect's side inputs are fed a 110 Hz sawtooth
  beside the main input's two tones, and the output names each. It prints one line per check, and what the
  plugin cost while it played (its busiest 256-frame block at 48 kHz as a share of the block's
  time, and its memory) as the `--estimate` for `oscairn-sign plugin-package`.
  The check renders faster than real time, so when the plugin offers `clap.render` and its
  `has_hard_realtime_requirement()` is false, every render (the first, the reopen, each comparison,
  `--state-from`) tells it `CLAP_RENDER_OFFLINE`, and a plugin that streams from disk can wait for
  its data; with a hard real-time requirement or no extension it renders in real-time mode as
  before. The first output line, `render mode:`, says which. Read-only parameters (outputs, not
  saved settings) are left out of the "every parameter as saved" comparisons and listed in the
  report (`read-only parameter ...: value (an output, not compared)`). `--install` on an
  archive still renders in real-time mode.
  **An instrument that is silent until it has content** (the Sampler with no sound) fails
  "plays" as any silent plugin does; the check has no allowance for it. Give it content:
  `--state FILE` is the plugin's state as it saves one (a CLAP state; for a plugin with sound
  contexts, a sound's `state.clap` from a library's `Sounds/.../nodes/<key>/state/`), and each
  `--asset NAME=FILE` is a sample (`.osp`, a one-record Oscairn Sample Pack named by its sample
  id) or waveform (`.owf`) that state names as `sample:<id>` or `waveform:<id>`. The check
  installs the files as a sample package installs them (with the sample item types), puts the
  state in the plugin's saved snapshot and opens it, so the state reaches the plugin as a saved
  Sound's does, before the first render. Every later step then runs with the content: the
  Performance is saved with the state, the export carries the samples and waveforms the plugin
  lists as its asset dependencies (so it must list them, `oscairn.asset-dependencies`), and
  "plays there" is on a fresh device that has only the archive. A state that names a sample not
  given fails with "the content (state and assets) did not produce sound". Only samples and
  waveforms are supported as assets, found through `resolve_sample` or `resolve` with an empty
  library; a plugin that reads files from an asset library by path is not covered.
  `--library FILE --sound ITEM` installs a library archive as a locked library and opens its
  Sound in the part as the library does. The check first installs the plugin under check in
  its temporary store as a plugin package, as a user has it, then the library; the Sound opens
  only when its node names that plugin ID and version, the audio ports the plugin reports and a
  `pathHint` that misses or names this build (the store finds it by ID and version). The export
  then carries the plugin, the Sound, its samples and the types. An archive checked with
  `--install` needs no content options: it holds the content.
- `core/lv2-host/tests/production/run.py PROBE OUT --case NAME,PATH,ID,synth|effect,PARAM,VALUE`:
  renders at 44.1 and 48 kHz, 37- and 512-frame blocks, offline and realtime, a fresh-instance
  repeat and a parameter edit that must change the sound
  ([how](../core/lv2-host/tests/production/README.md)). Its probe,
  `oscairn-lv2-production-probe`, is built only with `-DOSCAIRN_LV2=ON`, even for CLAP plugins.

### Running a plugin standalone

`oscairn-ui --standalone PLUGIN [--standalone-id ID]` (the desktop app's program, [RFC 0048](rfcs/0048-plugin-sdk.md)
step 11) runs one plugin as an app of its own: the engine opens a new, unsaved Performance of one part, named after the
plugin, playing a fresh instance of it (`--standalone-id` picks one plugin of a file holding several), started from its
init Sound when its package ships one ([The init Sound](#the-init-sound)). It does not reopen the last Performance. The
window is the DAW editor's thin shell: the Performance and the Library, with no Home, Setlist or Recorder. It opens on
the plugin's own page (Part Edit on the instrument), not Play, and is pinned to the plugin: Part Edit has no "+ Add",
the Parts list no "+ Part" or "+ Bus", a Sound makes no new part, and the Library neither opens nor imports a
Performance nor makes a part or Performance from a Sound. The part's Sound screen saves the plugin's state as a Sound
(Save, Save as new), opens a library Sound into the part, opens a Sound file in one step (Open a Sound file: the
one-Sound `.olib` chosen, its Sound installed into the Library and loaded into the part), and exports it to a one-Sound
`.olib`. Quick settings lead to Settings' Audio and MIDI controllers pages, the only Settings pages the standalone has;
the engine's own options (such as `--output-device`) still set where it starts. A file that is not a plugin, or an ID the
file lacks, stops the engine with `the standalone's plugin ...: why`. `oscairn-engine --standalone` does the same
without a window, for a script. The test is `engine-shell-standalone` (hosts/engine/tests/standalone.py).

Set `OSCAIRN_PLUGIN_WORKER=build/core/oscairn-plugin-worker` to run either check with the
plugin in a worker. On a running engine, `oscairn-engine-timing` prints each plugin in a worker
(an instrument with sound contexts once, with the parts it plays for), its block round trips as the engine sees them (p50 to the maximum), taken apart into the worker's
wake-up and its run, the CPU time its audio thread used in it and its page faults, beside the audio callback's own
([Tools](developer-guide.md#tools)). See
[Test before publishing a plugin](developer-guide.md#test-before-publishing-a-plugin).

## Examples

The bundled plugins are working references ([plugins](../plugins/README.md)):

- **Basic Synth** (`plugins/basic-synth/basic_synth.cpp`): an instrument on the SDK's
  `sound-contexts-plugin.hpp`. Native sound contexts with their snapshot as its state, factory
  presets through CLAP preset discovery prepared as contexts (`preset-discovery-plugin.hpp`), CLAP
  and MIDI note dialects, `oscairn.ui` hints with roles (Brightness is its cutoff, Level its
  level, the envelope's stages attack to release) and its envelope as an ADSR view, pitch bend and the mod wheel through `followControls`, choke fades through
  `amplitude`.
- **Test Delay** (`core/engine/tests/test_delay.cpp`, built for the tests, not bundled; Oscairn Delay ships from
  oscairn/effects): an effect with native effect contexts (`create` and
  `resources` with its tail), the state extension, and Wet declared as its `mix` role.
- **Step Sequencer** (`plugins/step-sequencer/rust/`): a note-only plugin with
  parameter-target lanes, in Rust on the SDK's CLAP bindings.
- **Example Gain and Example Sine** (`sdk/rust/examples/`): the [Rust SDK](#the-rust-sdk)'s effect (a
  parameter smoothed per sample, asleep on silent input, a layout file) and instrument (sixteen voices, NOTE_END,
  3 ms chokes, the volume expression, the voice budget's draft 1).
- **Example Reactive Sine** (`sdk/rust/examples/reactive-sine/`): the Rust SDK's reference instrument with a fully
  custom reactive UI ([step 14](rfcs/0048-plugin-sdk.md)). The same sixteen-voice sine DSP as Example Sine, plus a
  `UiChannel` sending peak output level, `gui::Gui` and `gui::Module` for the CLAP editor, and a Slint UI module
  (`sdk/elements/examples/reactive-sine-ui/`) built on the Oscairn elements (Knob, Meter). Exported to VST3, AU
  and standalone. Tests cover DSP, the UI channel and instance reuse.
- **Example Sine (C++)** (`sdk/cpp/examples/sine/sine.cpp`): the [C++ SDK](#the-c-sdk)'s instrument: sixteen voices
  in a `VoicePool`, NOTE_END, 3 ms chokes, an envelope view, a page with two tabs, and factory presets.
- **LFO** (`plugins/lfo/lfo.cpp`): a modulator with no audio or note output, a MODULATE lane
  sent every 32 samples or closer at high rates (to 1,357 Hz), a log-scaled rate with value texts
  in Hz, transport sync, and `oscairn.ui` hints.
- **Motion Sequencer** (`plugins/motion-sequencer`): a modulator in Rust alone, on the [Rust SDK](#the-rust-sdk): a SET lane, the
  host's beat, and measured curves in the state's body. Built for every target, the devices' too.
- **Envelope Follower** (`plugins/envelope-follower`): an effect in Rust alone that passes its sound unchanged and sends how
  loud it is on a SET lane, asleep once its level has fallen.

## Known limits

- **The plugin's window** is a window of its own beside the app's, never inside it. A plugin placed in the engine's process shows its window there: a menu or a drag that
  runs its own event loop holds the engine's requests, not its audio, until it ends.
- **Instant sound switching** for plugins without native sound contexts uses a whole extra
  instance per prepared sound (up to eight), and only for instruments: note input, audio
  output, no audio input, no note output.
- **Not implemented:** remote controls, voice info, note names,
  audio-ports configurations, and watching preset folders for changes (they are
  read when listed). (From the host's source; not exercised with a plugin.)
- **In a worker,** a restarted worker's parameter info shows only after its next rescan.
- **Declarations** are not yet distrusted after a plugin holds more than it declared, and
  `oscairn.memory`'s `current` is not used for budgets.

## Licenses

Keep a reused engine's license and notices with it and credit its authors in
[CREDITS](../CREDITS.md). Chillbeast's Modular shows the pattern: imported unchanged with its
history, wrapped as a CLAP plugin beside it.

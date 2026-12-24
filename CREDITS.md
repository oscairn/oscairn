# Credits and source provenance

Oscairn builds on work by the open audio software community. Dependencies and
reference implementations are distinguished here from source copied into this
repository. Existing copyright and license notices in individual files remain
authoritative.

## Plugin infrastructure

- **CLAP:** the CLAP contributors. The vendored API headers retain their
  [MIT license](core/clap-host/third_party/clap/LICENSE) and
  [pinned provenance](core/clap-host/third_party/clap/upstream.json).
- **Lilv and LV2:** David Robillard and the LV2 contributors. The optional LV2
  adapter links to Lilv and uses the LV2 API/Atom helpers. These are external build
  dependencies, not newly vendored source. See [Lilv](https://gitlab.com/lv2/lilv)
  and [LV2](https://lv2plug.in/); retain the notices supplied with the versions
  distributed in any binary/image. The independent eg-amp and eg-fifths test
  plugins are upstream LV2 examples, installed separately.
- **clap-wrapper:** the free-audio contributors ([free-audio/clap-wrapper](https://github.com/free-audio/clap-wrapper),
  MIT). With `OSCAIRN_DAW_FORMATS`, it carries the DAW plugin's CLAP shell into Oscairn.vst3 and Oscairn.component;
  fetched at the commit `hosts/plugin-clap/CMakeLists.txt` pins, not vendored.
- **VST 3 SDK:** Steinberg Media Technologies ([steinbergmedia/vst3sdk](https://github.com/steinbergmedia/vst3sdk),
  MIT since 3.8). The parts clap-wrapper builds into Oscairn.vst3, its validator for the plugin-vst3 tests
  and its hosting classes in the plugin-vst3-host ones; fetched at a pinned commit with `OSCAIRN_DAW_FORMATS`, not
  vendored. VST is a trademark of Steinberg Media Technologies GmbH.
- **AudioUnitSDK:** Apple ([apple/AudioUnitSDK](https://github.com/apple/AudioUnitSDK), Apache-2.0). The AU base
  classes in Oscairn.component (macOS); fetched at a pinned commit with `OSCAIRN_DAW_FORMATS`, not vendored.

## Signal processing

- **Split's crossovers** ([plugins/splitters](plugins/splitters/splitters.cpp)): second-order
  sections from Robert Bristow-Johnson's *Audio EQ Cookbook* (the published formulas; no
  source copied), arranged as Linkwitz-Riley crossovers (Siegfried Linkwitz and Russ Riley)
  with allpass compensation so the bands sum flat.

## Instrument engines

- **Modular:** chillbeast ([chillbeast/0700-AAM](https://github.com/chillbeast/0700-AAM)),
  AGPL-3.0-or-later. The engine, module library and patch code of Oscairn Modular are imported
  unchanged with their history from his KICK firmware fork. The plugin is moving to a repository
  of its own ([#441](https://github.com/oscairn/oscairn/issues/441)); until then its source is in
  [plugins/modular](plugins/modular/README.md), and Oscairn does not build it.
- **Pad layouts:** the in-key pad fills (rows continuing, up a fourth or up a third, in key or
  chromatic) in [core/control/src/pads.cpp](core/control/src/pads.cpp) follow chillbeast's
  `PadLayout` in the same fork (`kick_pad_layout.h`, AGPL-3.0-or-later). The per-pad note,
  channel, velocity and pressure settings follow the stock KICK firmware's MIDI Control mode.

## Interface font

- **Inter** 4.1, by Rasmus Andersson and the Inter Project Authors
  ([rsms/inter](https://github.com/rsms/inter)), SIL Open Font License 1.1. The built-in
  themes and the Midnight example carry `Inter-Regular.ttf` and `Inter-Bold.ttf` unmodified
  from the release's `extras/ttf/`, with the license as `fonts/OFL.txt`. Release archive
  `Inter-4.1.zip` SHA-256 `9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e`;
  `Inter-Regular.ttf` `40d692fce188e4471e2b3cba937be967878f631ad3ebbbdcd587687c7ebe0c82`,
  `Inter-Bold.ttf` `288316099b1e0a47a4716d159098005eef7c0066921f34e3200393dbdb01947f`.

## Interface icons

- **Lucide** 0.460.0, by the Lucide Contributors, with portions by Cole Bemis as part of
  Feather (MIT) ([lucide-icons/lucide](https://github.com/lucide-icons/lucide)), ISC license.
  [hosts/standalone/icons](hosts/standalone/icons) carries these SVGs unmodified from the
  `lucide-static@0.460.0` package's `icons/` (fetched from unpkg), with its license as
  `LICENSE` (SHA-256 `1e7290b35280a048667bbf0ebabac1c7fd52a75300e8b2946ac165715997f2bc`).
  The UI recolors them as it draws them; the files are not changed. SHA-256:
  `chevron-down.svg` `c1032432d9942c344c9f80008b3028458c07580c1f2895830782f6b720075f53`,
  `chevron-right.svg` `856bf29117b586fa854be23f4c6cc9249557a1a5d7cadcbc466f9fdfd7dc699f`,
  `redo-2.svg` `512e9f81b19a3e739b240a413d61f798dbda02e788b5a81db2926543713ebbf7`,
  `undo-2.svg` `63030cafa632c7cce406680b920d286696f136b3ea58218bdb21b6897a31eea9`,
  `house.svg` `9a58539fef2871ca76cae55ae876273db11caa5d3ae9e92630ff22fc00dd9feb`,
  `piano.svg` `1faf752aab14fbc3ac73fd8e4c00b50139b6f2399c3572beb1eab842ec891a10`,
  `library-big.svg` `731e42d894afa7ae0fb3fa659152a7d4e9db9f2ec0a05472cd6aeeb1e1563c42`,
  `list-music.svg` `44294e91e13c683726ff88b8be763f08ad005d2dc37574b6f025d56339d8e85d`,
  `ellipsis-vertical.svg` `04875f5341ff6fb2ad54cb5a5efcb76f530521e4b800be42c20bcaf955fee8b6`,
  `history.svg` `bd6e284ca26e67a35dff106e519f74af7241bb38f0d60654c2f74be8fc2b1510`,
  `audio-lines.svg` `d4ff831aee48c9d1fb7ace29409aa67b4989ce3b71b3bc119391a90235369a8a`,
  `settings.svg` `84c7db2736977ab865c2ca0b10684d8741551a734429c49c9495498837711fa2`,
  `app-window.svg` `18ae537ec0ee4339aac93cec5bf43bfc12f87bc867e1068931eda1361d2c3b8f`,
  `layers.svg` `ac5db701628c809cb3176bfaff319e7ceac602be902c3e3d0a7693e3e9bf417b`,
  `lock.svg` `b0001b252d0bd91163b15bb3c87815622d93a7c245b93eaacdca1ce780d82650`.

## The device's compositor

- **Smithay:** Victor Berger, Victoria Brekenfeld and contributors
  ([Smithay/smithay](https://github.com/Smithay/smithay), MIT). `ui/compositor` is built on it, with
  the drm and input crates of the same project; fetched by cargo as the Rust UI's crates are.

## Audio devices

- **cpal:** the RustAudio contributors ([cpal](https://github.com/RustAudio/cpal), Apache-2.0).
  The engine's audio devices (`hosts/audio-device`) are built on it, with its dependencies
  (ALSA bindings on Linux, Core Audio bindings on macOS), fetched by cargo as the Rust UI's
  crates are; the device bundle lists them in `oscairn-ui-crates`.

## Sample decoding

- **samplepack:** the Oscairn contributors ([oscairn/samplepack](https://github.com/oscairn/samplepack),
  MIT). The reader of Oscairn Sample Packs (`.osp`) and waveforms (`.owf`), with its FLAC subset
  decoder, in Rust behind a C interface; built from its source at the commit the top-level
  `CMakeLists.txt` pins (`OSCAIRN_SAMPLEPACK_COMMIT`) and linked into the host:
  fetched when Oscairn is configured, and from the `oscairn-samplepack` package in the OS image.
  The Rust control layer builds the same source from a copy in `core/control/rust/vendor`.

## Archives

- **miniz:** Rich Geldreich, RAD Game Tools and Valve Software
  ([richgel999/miniz](https://github.com/richgel999/miniz), MIT). The unmodified 3.0.2
  `miniz.c` and `miniz.h` are vendored to read and write library and export archives
  (RFC 0021), with their [license](core/control/third_party/miniz/LICENSE) and
  [pinned provenance](core/control/third_party/miniz/upstream.json).

## The library's index

- **SQLite:** D. Richard Hipp and the SQLite developers ([sqlite.org](https://www.sqlite.org),
  public domain). The unmodified 3.46.1 amalgamation's `sqlite3.c` and `sqlite3.h` are vendored
  for the library's index (RFC 0023), with their
  [pinned provenance](core/control/third_party/sqlite/upstream.json). Archive
  `sqlite-amalgamation-3460100.zip` SHA-256
  `77823cb110929c2bcb0f5d48e4833b5c59a8a6e40cdea3936b99e199dbbe5784`; `sqlite3.c` SHA3-256
  `186a1baa476b6d546de155160ca6d30ff7b7e6ee375f0bb6445e1a3d180a7dad`, as its release log gives it.
- **SQLite, bundled in libsqlite3-sys:** the Rust port of the library (`core/control/rust`, RFC 0049
  step 2) reads the same index through **rusqlite** with its `bundled` feature, which compiles the
  SQLite amalgamation that **libsqlite3-sys** carries (public domain) at the version `core/Cargo.lock`
  pins. It is built for the desktop tests only; the device image does not build the Rust control
  layer yet.

## Signatures

- **Monocypher:** Loup Vaillant, Michael Savage, Fabio Scotoni and the Monocypher contributors
  ([monocypher.org](https://monocypher.org), BSD-2-Clause or CC0-1.0, either). The unmodified
  4.0.2 `monocypher.c` and `monocypher.h`, and the optional `monocypher-ed25519.c` and
  `monocypher-ed25519.h` (Ed25519 with SHA-512; Monocypher's own EdDSA uses BLAKE2b), are
  vendored to sign and check packages (RFC 0006), with their
  [license](core/control/third_party/monocypher/LICENCE.md) and
  [pinned provenance](core/control/third_party/monocypher/upstream.json). Release tarball
  `monocypher-4.0.2.tar.gz` SHA-256 `38d07179738c0c90677dba3ceb7a7b8496bcfea758ba1a53e803fed30ae0879c`;
  `monocypher.c` `afe2b098c8569577a84488e0b98d276d1fba6506adea68bb9241a52111734c59`,
  `monocypher.h` `f78bb31255cfb7beba66afd2137f5194c8a025cf40488b6cc1e295234d43f374`,
  `monocypher-ed25519.c` `7c9b16056cbd27521919e8a6f56a228808b9e718afc42e3d33f28c08e5abdee2`,
  `monocypher-ed25519.h` `bd546edcd468d64e28caa3dbf4b1d6bfad7435c0ce994723fd81aae26405121b`.

## The package reader in Rust

- **Rust crates from crates.io**, unmodified, for the package reader and writer (`core/package/rust`,
  RFC 0049 step 2, RFC 0050), fetched by cargo, and for the device bundle downloaded by the
  oscairn-ui-crates package with the UI's: **ed25519-dalek**, **curve25519-dalek** and **ed25519** (the dalek
  cryptography contributors, BSD-3-Clause), **sha2**, **digest** and the RustCrypto crates they use
  (the RustCrypto developers, MIT or Apache-2.0), **serde** and **serde_json** (MIT or Apache-2.0),
  **argon2** and **chacha20poly1305** (the RustCrypto developers, MIT or Apache-2.0; a backup's sealed keys, RFC 0038),
  **miniz_oxide** (Frommi, oyvindln and Rich Geldreich, MIT, Zlib or Apache-2.0), for the Rust control
  layer (`core/control/rust`) **rusqlite** and **libsqlite3-sys** (the rusqlite developers, MIT;
  libsqlite3-sys bundles SQLite, public domain, above), **hashlink** and **hashbrown** (MIT or
  Apache-2.0) and **foldhash** (Orson Peters, Zlib), and their
  dependencies as `core/Cargo.lock` pins them, each under permissive terms (MIT, Apache-2.0, BSD,
  Zlib, Unlicense or Unicode-3.0; each crate's own license files).

## LV2 host reference work

The [LV2 audit](core/lv2-host/AUDIT.md) records pinned revisions, source files and
specific findings. No implementation chunks from these hosts were imported by
that audit.

| Project | Credit | Notices in the inspected sources |
| --- | --- | --- |
| Jalv | David Robillard and contributors | Mapper, symbol map, event buffer, Worker and state sources carry ISC notices. |
| MOD mod-host | MOD Audio and mod-host contributors; David Robillard for the Worker/event-buffer lineage | `effects.c` and `uridmap.c` carry GPL-3.0-or-later notices; `worker.c` retains David Robillard's ISC notice. Licensing is file-specific. |
| Carla | Filipe Coelho and contributors | `CarlaPluginLV2.cpp` and the inspected utility sources carry GPL-2.0-or-later notices. |
| Ardour | Carl Hetherington, Paul Davis, David Robillard, Robin Gareus, John Emmas, Michael R. Fisher, Tim Mayberry, Damien Zammit, Nick Mainsbridge, Johannes Mueller and contributors | Names from the inspected `lv2_plugin.cc` header; it and `worker.cc` carry GPL-2.0-or-later notices. |

## Adapted Worker implementation

Following that audit, [Worker.cpp](core/lv2-host/Worker.cpp) and
[Worker.h](core/lv2-host/Worker.h) adapt **David Robillard's Jalv Worker design** into
Oscairn's C++ host. They retain ISC notices, with the full
[license](core/lv2-host/third_party/jalv/ISC.txt) and
[source revision/path/modification record](core/lv2-host/third_party/jalv/upstream.json).
The adaptation replaces Zix infrastructure, bounds packet/response work, and changes
offline and shutdown handling. It is not an unchanged vendored copy. LV2-enabled CMake
installs include the ISC notice; the Buildroot package records it in license metadata.

The independent Worker test builds the unmodified **LV2 eg-sampler** from source
revision `0bcde338db1c63bbc503b4d1f6d7b55ed43154af` (v1.18.10). Its source credits
David Robillard, Gabriel M. Beddingfield and James Morris under ISC. The checkout
remains external and retains its own notices; it is a test dependency, not shipped
Oscairn plugin code.

## When importing source

For copied or adapted upstream code, retain the original authors' copyright and
license notices in the files, include the applicable license text, and record the
repository URL, exact revision, upstream paths, local paths and modifications in
this file or a linked provenance manifest. Identify copied/adapted work separately
from reference-only work. Check the actual files' licenses and compatibility
before import; a project-wide license label is not a substitute for those notices.

These credits do not relicense upstream code. Oscairn's own license remains
[AGPL-3.0-or-later](LICENSE).

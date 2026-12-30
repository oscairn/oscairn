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

- **Ableton Link:** Ableton AG ([Ableton/link](https://github.com/Ableton/link), GPL-2.0-or-later). The peer in
  [core/control/rust/src/link](core/control/rust/src/link/peer.rs) is written in Rust after its source, which
  documents the protocol: the messages, the measurement of a session's clock and the rules by which sessions
  join. No Link source is included. Link is a trademark of Ableton AG.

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
  [plugins/modular](plugins/modular/README.md). Oscairn builds and tests its Rust port there but does not install it.
- **Pad layouts:** the C++ control layer's in-key pad fills (rows continuing, up a fourth or up a third), gone with it,
  followed chillbeast's `PadLayout` in the same fork (`kick_pad_layout.h`, AGPL-3.0-or-later); the scales
  (`PAD_SCALES`, [core/control/rust/src/session/parts.rs](core/control/rust/src/session/parts.rs)) come from that file. The per-pad note, channel, velocity and pressure settings
  ([core/control/rust/src/session.rs](core/control/rust/src/session.rs)) follow the stock KICK firmware's MIDI Control mode.

## User interface toolkit

- **Slint** 1.18.1, by SixtyFPS GmbH and contributors
  ([slint-ui/slint](https://github.com/slint-ui/slint)),
  `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0`.
  Oscairn's Rust UI (`ui/`) uses Slint under its GPL-3.0-only option. Three crates are
  vendored with small local patches in [ui/vendor](ui/vendor/README.md):
  `i-slint-backend-linuxkms`, `i-slint-core`, and `i-slint-renderer-software`
  (pinned to upstream commit `372cf0ee5577c3dfec309a45e7b778ba4e81b734`; see
  [ui/vendor/README.md](ui/vendor/README.md) for crates.io hashes, license texts in
  each crate's `LICENSES/`, and the applied patches).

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
  `lock.svg` `b0001b252d0bd91163b15bb3c87815622d93a7c245b93eaacdca1ce780d82650`,
  `arrow-left.svg` `36e308511d88b74cf4f32714a12a7259b60c0db0b62bfb0c93fb58e8cc326161`,
  `octagon-x.svg` `0c4e88560562eae840120c3ec2465faa568a4b69dad62aadedd50927bb48edba`,
  `x.svg` `8ff3a4200c8dd2f2fdbdb0a490607c50aaab8913158809c250d19ec7ee808b48`,
  `trash-2.svg` `24d21d148a2755b1745465a694662765c50ddefb3b3624c23cfc20878fc85522`,
  `pencil.svg` `5e0740d90047e03088c2c1130122b51c68c7134a66ac219f6aba46a492ce91f2`,
  `save.svg` `90cdb9c01f747c9d80380cde096bc122675448e0c2dc0671b597330509a40bf2`,
  `play.svg` `a82c6cedb32c2ef84f6a8f3608714f1a712455e6b3afb796a587ccd204da43be`,
  `square.svg` `4645687b40de37b41c497e6b7f48e42a7d4bd7d6a8d5364c6101d46aedd9c400`,
  `copy.svg` `86b3f682398f7c4a523c1285fdb62478b3c9e72fe6cf856f3cc88984cec2d2cc`,
  `star.svg` `ebc8483f1006df4cc16551ccbefc511e3cca2e17c7f3a727842e422fdac7a9b0`,
  `plus.svg` `bf6084d1cb578acf5b8fa48831ecba8ae8f860957b9289ba81ab562f22604df6`,
  `grip-vertical.svg` `9c04a1e5b778804ffa8fc23fe6277b9f56806e08607537ded7c956db38aba0a4`,
  `chevron-up.svg` `6bb0adce788c3338278172e7a19937707e98ebb06284554a1fa28dc86e78f505`,
  `git-branch.svg` `3f27f87e3fcfa927f88a8bf0c0b257e5ba457b952932fa3f33a3161ddddc55b7`,
  `download.svg` `cdda733743d5c37fe1ab67dcbd7092c6402adf27dc59f15a8fa41880916f6243`,
  `folder-down.svg` `e44439fc2ae5aab87a5631f9a48d676cccc85c291013dc8a8675dba3bcc5736d`,
  `check.svg` `03c8e362a064c4a094016be85e63289825cf3ecbccb73714138df2b7df2d5026`.
  [ui/slint/icons](ui/slint/icons) carries one more, unmodified from the same package:
  `flame.svg` `bf6ad66347ac9072436062b9722eaf801ee10f9c205fb95aa341982bc2621a04`.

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

## The library's index

- **SQLite:** D. Richard Hipp and the SQLite developers ([sqlite.org](https://www.sqlite.org), public domain). The library's
  index (RFC 0023) is read and written through **rusqlite** with its `bundled` feature, which compiles the SQLite
  amalgamation that **libsqlite3-sys** carries at the version `core/Cargo.lock` pins.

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

Following that audit, [worker.rs](core/lv2-host/rust/src/worker.rs) adapts **David Robillard's Jalv Worker design** into
Oscairn's LV2 host. It retains the ISC notice, with the full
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

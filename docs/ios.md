# Oscairn on iPhone and iPad (#965)

Status: a foundation, not an app. What exists is listed under [What is built](#what-is-built); everything under
[Not built yet](#not-built-yet) is still to do. The App Store app is post-1.0 work, a companion to
[RFC 0040](rfcs/0040-ios-developer-builds.md)'s developer builds (#256), whose one-process design it shares.

## The App Store boundary (Guideline 2.5.2)

An App Store app may not download and run code. On iOS and iPadOS Oscairn therefore:

- **Links its first-party engines into the app binary.** Each one is registered with the CLAP host as a static entry
  and is found, loaded, saved and played through the same host code as a `.clap` binary on other systems.
- **Never loads a downloaded plugin binary.** On `target_os = "ios"` the CLAP host refuses, at scan and at load, every
  binary outside the folder of the app's program (its bundle, signed with it), with the reason `only the plugins
  built into the app load on this platform`. A `.clap` copied onto the device is listed as a failure, never opened.
  Binaries inside the bundle still load, as RFC 0040's developer builds need for the plugins they sign in.
- **Downloads data freely.** Libraries, Sounds, wave and model packages (`.olib`, `.osound`, `.owf`,
  `.opiano-model`) are data, not code, and install from repositories as on every other device, with no DRM and no
  sharing limits. A package's plugin build parts are never fetched, read or unpacked there (they could never load); its
  data parts install as anywhere else.
- **Plays third-party plugins as AUv3 Audio Units**, which the user installs from the App Store as apps of their own.

## Linked-in engines

`oscairn_clap_host::register_static_entry(bundle, &clap_entry)` (`core/clap-host/rust/src/library.rs`) registers a
plugin linked into the program. `bundle` is an existing folder named like a `.clap` bundle: it holds the plugin's
files (its `Layouts` and the like) but no binary, and it stands for the plugin wherever a binary's path would: in a
scan's results, in a Performance's saved plugin path, and in `Instance::load`. The entry is the plugin's own
`clap_entry` (an SDK plugin's crate is an `rlib` as well as a `cdylib`, so the app can link it). A scan lists every
registered plugin, inspected in the scanning process (no scan helper: it is the app's own code), whether or not the
scan's folders hold its bundle.

Whether binaries load from any folder is `dynamic_loading_allowed()`: false from the start on iOS, true elsewhere
until `forbid_dynamic_loading()`, which lets a test on any system run under iOS's rule; neither can be undone in a
process. Where it is false, `binary_may_load(path)` lets only binaries inside the program's folder load.

The app registers every first-party engine it links in with one call at startup, before the first scan:
`oscairn_ios::register_built_in_engines(plugins)` (`hosts/ios/rust`), where `plugins` is the app's folder holding each
engine's bundle folder (`oscairn-basic-synth.clap`, `oscairn-modular.clap`). The SDK crate is built there with its
`linked` feature: the SDK's `entry!` otherwise exports each plugin's entry as the one symbol `clap_entry`, and with two
plugins in one program the linker binds both crates' entries to one plugin (seen on macOS: both registered folders scanned
as Modular). With `linked` the program reaches each entry through its crate's path; a plugin's own binary is unchanged.
`hosts/ios/rust/tests/built_in_engines.rs` registers both engines once binaries are forbidden, scans them under their
own IDs beside a refused downloaded binary, and loads and plays a block of each.

`core/clap-host/rust/tests/static_entries.rs` links the SDK's Example Gain this way and proves the whole path: the
scan finds it, it plays at its default and at a changed level, its state is loaded by a second instance, and once
binaries are forbidden a binary outside the program's folder is refused at load and at scan (without reaching the
scan helper), one inside it is still tried, and the linked-in plugin still loads.

## A CLAP node played by an AUv3

`core/control/rust/src/auv3.rs` decides what plays a CLAP node of a Performance or library on iOS, from the node's
plugin ID and saved version and the Audio Units installed:

1. **A wrapper of the same CLAP plugin** (built with clap-wrapper or the Oscairn SDK): the newest such Audio Unit, given
   the node's saved CLAP state unchanged. When its version is below the saved one it is marked `older`, so the UI can
   say the state may not load in full.
2. **An alias the user chose**: an alias file maps a CLAP ID to an Audio Unit's type, subtype and manufacturer. The
   Audio Unit starts from its own defaults, since the saved state is another plugin's. An alias to an Audio Unit
   that is not installed counts as none.
3. **Nothing**: the node stands in, silent, as any missing plugin does, and the Performance opens.

The alias file is read as hostile input: at most 64 KiB, strict JSON nested at most 8 deep, `format`
`oscairn.auv3-aliases` and `version` 1, each CLAP ID 1 to 255 bytes without control characters and named once, each
code exactly four printable ASCII characters:

```json
{ "format": "oscairn.auv3-aliases", "version": 1,
  "aliases": [ { "clap": "com.example.synth", "type": "aumu", "subtype": "Exsy", "manufacturer": "Exmp" } ] }
```

Types: `aumu` an instrument, `aufx` an effect, `aumf` a music effect, `aumi` a MIDI processor.

The same file has the lifecycle around the resolver, behind a trait, so it is tested on every system with a fake of the
Swift shell: `AudioUnits` lists the installed Audio Units (`Listed`, laid out as `oscairn_ios_au_component`) and opens one;
`AudioUnit` renders a stereo block and closes when dropped. `installed` reads at most 1024 listed and leaves out any whose
codes are not printable ASCII; `open_node` lists, resolves and opens, or gives None when the node stands in (nothing
plays it, or the Audio Unit does not open); `stereo_frames` checks a block's channels are one length, 1 to the frames
the unit was opened for. On iOS `oscairn_ios::audio_units::System` (`hosts/ios/rust/src/audio_units.rs`) implements the
trait over `oscairn_ios.h`'s `oscairn_ios_au_list`, `_open`, `_render` and `_close`, building the two `AudioBufferList`s
of a block on the stack, so a render allocates nothing.

## The device profiles

`ios` (iPhone) and `ipad` (`hosts/common/profiles/`) are built-in profiles. Both are touch-first: a touchscreen and no
knobs, encoders or jog, so rows keep a touch target's height; the on-screen playing keyboard is offered; text is
typed on the system's keyboard (`textEntry` is left at `keyboard`); the UI draws at up to 60 frames a second. The
iPhone's top bar spaces its icons 16 units apart (#961), as the FANTOM-07's small screen does. Neither has a
`runtime` (it is an app, not an Oscairn image), an Update page (the App Store updates it) or a fixed audio device.
Their reliability is `desktop`: plugins run in the app's process without worker isolation, the level below
`instrument` (RFC 0040, One process). Audio asks for 48 kHz in blocks of 256 frames. The screens are a current
iPhone and iPad in landscape; the app will take the real screen at run time. `compute`, `audio` and `screens` are
marked `estimated`; RFC 0040 takes the memory budget from what iOS reports (`os_proc_available_memory`), not from
`compute.memory`.

## The Swift shell (`hosts/ios`)

`hosts/ios/include/oscairn_ios.h` is the contract between the Swift shell and the Rust, and `hosts/ios/Sources` the
Swift side:

- `AudioSession.swift`: the `AVAudioSession`, `playback`, or `playAndRecord` when something records or processes
  the input, asking for 48 kHz and 256 frames and returning what the hardware gave.
- `MIDI.swift`: a CoreMIDI client whose input port takes MIDI 1.0 universal packets from every source and hands
  their words to `oscairn_ios_midi`.
- `AUv3Host.swift`: the installed instruments, effects, music effects and MIDI processors listed for the Rust
  (`oscairn_ios_au_list`, read as `auv3::Installed` by `Component::from_os_types`), one instantiated with its render
  resources allocated off the audio thread (`oscairn_ios_au_open`), rendered on it (`oscairn_ios_au_render`, which
  allocates nothing: its input pull block is made once when the unit is opened) and closed.
- `main.swift`: the session and MIDI started, then `oscairn_ios_main`, the Rust UI and engine, which keeps the main
  thread.

`hosts/ios/rust` (`oscairn-ios`, a member of the core workspace) is the app's Rust: the engines linked in and the Swift
side's Audio Units. Its tests run on every system with the control layer's (`control-rust`).

The Swift is type-checked against the iOS SDK:

```sh
swiftc -typecheck -sdk "$(xcrun --sdk iphoneos --show-sdk-path)" -target arm64-apple-ios17.0 \
  -import-objc-header hosts/ios/include/oscairn_ios.h hosts/ios/Sources/*.swift
```

## What is built

- The static entry registry and the iOS loading rule in the CLAP host, with their test.
- The CLAP-to-AUv3 resolver and the alias file reader, with their tests.
- The Audio Unit lifecycle (list, resolve, open, render, close) behind a trait, tested with a fake; its iOS
  implementation over `oscairn_ios.h`, type-checked on macOS only (no iOS Rust target is built yet).
- `register_built_in_engines` for Basic Synth and Modular, and the SDK's `linked` feature, with their test.
- Package installs where binaries may not load: build parts unread (the package reader's `Selection::no_builds`), data
  parts installed, with a test in each.
- The `ios` and `ipad` profiles, read by the engine's and the UI's profile readers, with a UI test.
- The Swift shell's sources, type-checked, never built into an app or run.

## Not built yet

- **The rest of the Rust side of `oscairn_ios.h`.** `oscairn_ios_main` and `oscairn_ios_midi` do not exist, so the
  Swift does not link. They need `oscairn-ios` built as an iOS static library of the UI and engine for
  `aarch64-apple-ios`, and an Xcode project that signs the app.
- **Plugins in the engine's own process, always.** An iOS app may not start processes, so every plugin, linked-in or
  AUv3, runs in the engine's process (RFC 0040, One process; the engine can already host plugins itself, as
  `oscairn-graph-bench` does without `OSCAIRN_PLUGIN_WORKER`). No profile setting says so yet, and the AUv3 node is not yet a node kind of the graph.
- **Shipping the engines' folders.** Nothing calls `register_built_in_engines` yet (`oscairn_ios_main` will). The
  bundle folders (with their `Layouts`) must ship inside the app.
- **One plugin path per program.** The SDK keeps the path the host gives `clap_entry.init` once for the whole
  program, so with several plugins linked in `plugin_path()` is the first one's folder. Neither engine reads it today;
  one that does needs the path kept per entry.
- **Handing the CLAP state to a wrapper.** The resolver says when the saved state goes to the Audio Unit; how a
  clap-wrapper or SDK Audio Unit takes it (which key of its `fullState`) is not yet checked against clap-wrapper's
  sources, so the Swift does not set it.
- **Reading a wrapper's CLAP ID.** `auv3::Installed::clap` is filled by the Swift only once it is known where a wrapper
  declares the CLAP plugin it wraps; until then every Audio Unit resolves through an alias.
- **This platform's name.** `oscairn_package::rules::platform()` has no iOS name and says `linux-arm64` there; installs
  skip build parts whatever their platform, but a repository's offer and an app part are still matched to that name.

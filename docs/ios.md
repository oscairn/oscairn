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
  sharing limits.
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

The Swift is type-checked against the iOS SDK:

```sh
swiftc -typecheck -sdk "$(xcrun --sdk iphoneos --show-sdk-path)" -target arm64-apple-ios17.0 \
  -import-objc-header hosts/ios/include/oscairn_ios.h hosts/ios/Sources/*.swift
```

## What is built

- The static entry registry and the iOS loading rule in the CLAP host, with their test.
- The CLAP-to-AUv3 resolver and the alias file reader, with their tests.
- The `ios` and `ipad` profiles, read by the engine's and the UI's profile readers, with a UI test.
- The Swift shell's sources, type-checked, never built into an app or run.

## Not built yet

- **The Rust side of `oscairn_ios.h`.** `oscairn_ios_main` and `oscairn_ios_midi` do not exist, so the Swift does
  not link. They need an iOS static library of the UI and engine, built for `aarch64-apple-ios`, and an Xcode project
  that signs the app.
- **Plugins in the engine's own process, always.** An iOS app may not start processes, so every plugin, linked-in or
  AUv3, runs in the engine's process (RFC 0040, One process; the engine can already host plugins itself, as
  `oscairn-graph-bench` does without `OSCAIRN_PLUGIN_WORKER`). No profile setting says so yet, and the AUv3 node is not yet a node kind of the graph.
- **Registering the engines.** Nothing calls `register_static_entry` for the first-party engines yet. Their bundle
  folders (with their `Layouts`) must ship inside the app.
- **Handing the CLAP state to a wrapper.** The resolver says when the saved state goes to the Audio Unit; how a
  clap-wrapper or SDK Audio Unit takes it (which key of its `fullState`) is not yet checked against clap-wrapper's
  sources, so the Swift does not set it.
- **Reading a wrapper's CLAP ID.** `auv3::Installed::clap` is filled by the Swift only once it is known where a wrapper
  declares the CLAP plugin it wraps; until then every Audio Unit resolves through an alias.
- **Package installs.** A package's plugin builds are still staged on iOS; they never load there (they are outside the
  app's bundle), but take space for nothing.

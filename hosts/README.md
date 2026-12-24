# Hosts

Programs built on the core: a file renderer, a live audio/MIDI engine and a desktop UI.

- `render/`: `oscairn-render`, the headless file renderer used in CI, in Rust (`render/rust`) on the Rust graph.
- `engine/rust/`: the engine's shell in Rust, `oscairn-engine-rust`: all the C++ shell does (command line, device profile,
  managed lease, control socket, main loop, audio devices, MIDI, controllers, panel and keyboard) on the Rust `Session`. Built with
  `OSCAIRN_CONTROL=rust` (below), and held to the C++ shell's own tests and answers (`engine-shell-*`).
  It is what `oscairn-engine` installs as; `-DOSCAIRN_ENGINE_SHELL=cpp` installs the C++ shell instead, the way back until
  RFC 0049's step 5. On Windows it ends on its stop event (`Local\oscairn-stop-PID`) and refuses `--managed`, as the C++ shell does.
  Its library (`src/lib.rs`, `engine/RustHost.h`) is the Rust that C++ shell links: the `Session` and its socket server, and
  around them web repositories, a profile's session setup, preinstalled packages and Mackie surfaces.
- `audio/`: shared audio/MIDI adapter. It opens the audio output (cpal, through `audio-device/`,
  behind the `AudioBackend` interface of `AudioBackend.h`) and all MIDI inputs and outputs (midir through the
  same library, on the desktops, and ALSA raw MIDI where a Linux kernel has no sequencer),
  converts arrival timestamps, and services the JUCE-free core `Session` from its own main loop
  (`ControlLoop.h`: it sleeps until a request wakes it or the next 5 ms tick).
- `audio-device/`: the audio devices on Rust's cpal, a shared library (`liboscairn_audio_device`)
  the engine loads from beside the program (`CpalBackend.cpp`; an `OSCAIRN_AUDIO_DEVICE_LIB` path
  overrides it). A C table (`include/oscairn_audio_device.h`) lists devices (names as the hint
  describes them, or an ALSA address), asks what a device offers, opens a stream stopped and counts its
  xruns; the device thread converts the engine's planar floats to the device's format (f32, i32 or i16)
  with everything allocated when the stream opens, and a duplex stream's input crosses a lock-free ring.
  MIDI ports, by identifier and name, are listed, opened as a receiving callback or a sending connection, and
  noticed coming and going by a poll of the library's own. Its tests (`audio-device-cargo`) run without a device, with a counting allocator proving a callback
  allocates nothing. The table is a thin layer over the crate's Rust API, which the Rust engine shell's
  `CpalBackend` (`audio/rust/src/cpal_backend.rs`) calls directly; on Linux that crate's `cpal_live` test plays real
  cpal streams on ALSA's `file` and `null` plugins and compares each answer with `CpalBackend.cpp`'s.
  Its own `Cargo.lock`; the device bundle builds it offline from `oscairn-ui-crates`.
  On Linux without the ALSA sequencer it reads ALSA raw MIDI devices itself (`RawMidi.h`,
  parsed by `MidiStream.h`) into the same path.
  The startup Performance has two parts: Synth (the keys play the Basic Synth)
  and Sequencer (the step sequencer, also playing that synth). Its nodes are named
  `sequencer` and `synth`, which the panel layouts bind to. The step sequencer is moving to a
  repository of its own (#441): when its file is not in the plugins folder there is no Sequencer part.
  MIDI notes, polyphonic/channel pressure, sustain (CC64), emergency releases (CC120/123)
  and optional MIDI clock enter here.
  `rust/` is its Rust port (RFC 0049), beside it until step 5 deletes it: the parts, their tests against the C++, and
  `AudioEngine` (`rust/src/audio_host.rs`), the same adapter on the Rust `Session`, which the Rust shell above runs.
- `engine/`: `oscairn-engine`, a console process that owns that audio/MIDI adapter and a
  local JSON-RPC server, on the Rust `Session` (`RustSession.h`, `RustEngine.h`). `-DOSCAIRN_CONTROL=cpp` builds it, the DAW
  plugin and `control-replay` on the C++ one instead, until [RFC 0049](../docs/rfcs/0049-control-layer-in-rust.md)'s step 5
  deletes that; it is still the default in a sanitizer build. A build folder configured before the default
  changed keeps `cpp` in its cache. No JUCE GUI modules are linked. Closing a connected controller
  does not close the audio engine or reset its transport/held notes.
- `plugin-core/`: the DAW plugin's core ([RFC 0047](../docs/rfcs/0047-daw-plugin.md) step 1),
  a library every plugin format wraps: one Performance per instance, picked from the library and
  loaded on a control thread of its own while the DAW's blocks keep playing, its state the whole
  Performance as the engine saves it. No device layer: the DAW's blocks are the clock.
- `plugin-core/rust/` and `plugin-clap/rust/`: the same core and its CLAP shell in Rust on the Rust `Session`
  ([RFC 0049](../docs/rfcs/0049-control-layer-in-rust.md)), which make `Oscairn.clap` and the VST3 and AU around it (`plugin-core-rust`,
  `plugin-core-workers-rust`, `plugin-clap`, and with `OSCAIRN_DAW_FORMATS` `plugin-vst3-host` and `plugin-auv2-host`). They alone
  follow the DAW's tempo and transport, play every event of a dense block and reset (`plugin-clap-transport`). With
  `OSCAIRN_CONTROL=cpp` those are the C++ core's and shell's, and the Rust ones are built and tested beside them, their tests'
  names ending in `-rust`.
- `process/`: process startup and lifetime locks for the engine, independent of JUCE (`EngineLease` for a `--managed`
  engine, `spawnChild`). The desktop app's own start and supervision of the engine is in the Rust UI (`ui/src/desktop.rs`).
- The Rust UI, `oscairn-ui`, is in [`ui/`](../ui) and is not built by default ([Rust UI](../docs/rust-ui.md)).
- `common/`: what the engine and the apps share, apart from any UI: device profiles (`Profile`, `profiles/`),
  session setup (`SessionSetup`), app manifests (`AppManifest`), `Executable.h`, the built-in themes (`themes/`,
  which the Rust UI embeds) and their tests (`common-profile`, `common-executable-file`). They use the core's JSON and `std::filesystem`, no JUCE.
  `common/rust` is their Rust port (#23), checked against the C++ by `common-rust-differential`; the C++ engine still uses the C++.
- `standalone/`: the desktop app's build: no program of its own. `oscairn-ui` ([Rust UI](../docs/rust-ui.md), "On a computer")
  is the app; it starts `oscairn-engine` from beside it, restarts it when it ends, and stops it on quit. The folder holds
  the CMake target that puts them together (the macOS bundle `Oscairn.app`, or a folder), the bundle's `Info.plist.in`, the
  `icons/` the UI embeds and the `desktop-rust-ui` test.

## Sequencer tracks and patterns

The display has two tracks and two patterns, A and B. Choose a track, its MIDI channel,
length (1–16 steps), and mute state. Track 2 starts muted. Length, notes, on/off and locks
belong to the edited pattern; channel and mute belong to the track across both patterns.
Steps past the length are dimmed but remain editable and saved. Both tracks share tempo.

**Edit A/B** changes the pattern shown without interrupting playback. **Launch pattern**
requests that pattern for both tracks at the next bar boundary (immediate while stopped).
Playing/Queued labels show engine state; the step cursor appears only on the playing
pattern. A launch restarts both track cycles, releases outgoing notes and preserves synth
release/effect tails. Mute or a MIDI-channel edit releases the track's existing notes using
their original channel and note IDs. Unmuting joins the next step without resetting phase.

**Use sound** assigns the chosen patch to the selected track's channel. Tracks sharing a
channel share its selected sound. Different sounds need different channels; independent
brightness locks also need separate sound contexts because parameters belong to a context.
All musical settings are saved in the [Performance folder](../docs/performance-format.md).
The selected editor tab is view state and is not saved.

Development saves are disposable across incompatible changes. Recreate test Performances
with the current build; the loader rejects mismatched versions and preserves the current
session and source folder. Earlier Oscairn builds are not a compatibility target; see the
[development policy](../docs/developer-guide.md#initial-development-compatibility-policy).

A repeatable two-sound/shared-effect example and the deferred listening checklist are in
[queued listening tests](../docs/listening-tests.md). No listening has been signed off for
this milestone yet.

## Desktop sound picker

Every panel display now has a picker for the loaded `synth` instrument. **Prepare...**
adds a ready sound without changing playback. Every prepared instrument offers its default and
the presets it publishes (CLAP preset discovery, or LV2 presets): the Basic Synth's are Warm,
Bright, Pressure swell, Detuned saws and Square vibrato, prepared as native sound contexts
([RFC 0005](../docs/rfcs/0005-sound-contexts.md#presets)). Choose a prepared sound, then **Use sound** to send new
notes on the selected sequencer track’s MIDI channel to it. On-screen pads follow that
track too; physical MIDI retains its incoming channel. The Playing label reflects engine readback; browsing alone
does not switch sounds. Held notes, sustain and releases retain their existing ownership.

**Remove** retires an unselected sound once no notes own it. Ordinary plugin instances
may have unknown effect tails, so removal then asks before cutting that tail. The default
context remains reserved. Capacity exhaustion, invalid presets and changed/removed contexts
are reported without replacing the playing sound. Prepared sounds live in the engine and
survive UI reconnection. Save a Performance to retain them across an engine restart.
**Brightness locks** is off by default. Enable it to map the selected track's channel-scoped lock lane to
the Basic Synth's brightness; the orange step bars and picker notice show the override.
Locks write into the selected sound, so disabling them stops further changes but does not
restore its previous brightness. Adjust Brightness or prepare a fresh variation to restore it.

Managed mode and `--connect` perform picker requests through a separate worker-owned control
connection. The UI remains responsive while the engine prepares a preset; existing UI
commands wait in order until the request finishes. Physical MIDI and audio continue on their
existing paths. Failed connections do not replay uncertain mutations. A pending preparation has the control API's 30-second timeout; closing
the UI waits for its outstanding request before destroying the adapter.

`desktop-sound-picker` checks real remote preparation/selection/retirement, held-note
ownership, failure/capacity preservation and reconnect readback. It also renders Warm/Bright
through the sequencer and subsequent pad notes, checking that they stay distinct with locks
off and are overridden with locks on. `desktop-sound-picker-lv2`
checks preset enumeration/restoration, failed preparation and explicit tail retirement.
The KICK controls were exercised in the app; live reconnect and scripted Warm/Bright note
overlap ran at 48 kHz/128 frames with zero reported deadline misses or event drops. Jacob
confirmed that the switching/overlap playback sounded normal on October 29, 2026. Physical
KICK hardware and MIDI-controller input were not exercised in this picker check.
The detuned-saw/square-vibrato follow-up exercised sequencing, held-note switching and
two simultaneous channel parts at 48 kHz/128 frames, also with zero reported deadline
misses or event drops. Jacob confirmed distinct sounds and working overlap on October 29, 2026.

## Build and connect

### Audio buffer size

Desktop builds request **128 frames** when opening the default device.
The device library clamps it to a size the device supports if it cannot provide that request; the startup
log reports the actual size and notes any difference. Sample rate still uses the
device/backend default. At 48 kHz, 128 frames span about 2.67 ms, excluding other
device/driver latency.

A device profile ([RFC 0024](../docs/rfcs/0024-device-profiles.md)) names the block its
device asks for (`audio.block`), and `--buffer-frames N` (16 to 8192) overrides it for a run;
both reach the managed helper as its `--buffer-frames`. Without either, the build's request
applies: configure another with `-DOSCAIRN_AUDIO_BUFFER_FRAMES=256`, or use `0`
for the backend/device default. The setting applies to both the managed audio helper
and in-process mode. It takes effect when a newly built engine starts; reconnecting a
UI to an already-running engine preserves that engine's existing settings. The actual
values are exposed by `session.status` as `bufferSize` (frames) and `sampleRate` (Hz).

The engine's internal `maxFrames = 512` is a separate processing/allocation ceiling.
Device callbacks larger than 512 are split into smaller processing calls; callbacks
below 512 stay smaller. Splitting does not reduce the device's buffering latency.
At 48 kHz, 512 frames span about 10.7 ms, excluding other device/driver latency.

The control API's `audio.devices` and `audio.set` ([control protocol](../docs/control-protocol.md#requests-and-responses))
list the devices and choose the device, sample rate and buffer size while the engine runs; the
choice is saved in the data folder (`audio.json`) and wins over the profile, `--buffer-frames`
and the CMake setting at the next start (a profile's device with its channel map stays fixed).
The Rust Settings app's **Audio** page uses them ([Rust UI](../docs/rust-ui.md)). When the device restarts at another sample
rate (its rate changed from outside, for example in macOS's Audio MIDI Setup), playback is
silent while the engine activates every plugin again at the new rate on its control thread,
keeping their state, and then goes on (`Session::setSampleRate`); the log says
"audio now at N Hz". This path is tested offline, not yet with a device changing rate.

Buildroot Linux on hardware uses this same engine through ALSA. Its package explicitly
sets `OSCAIRN_AUDIO_BUFFER_FRAMES=128`, matching the desktop's request, and the image's
device profile asks for its own block (128 in the built-in profiles); it should be chosen
using measurements on the actual codec/driver under load.
The QEMU dummy sound card cannot establish real-hardware latency or reliable settings.

The offline renderer is independent: it defaults to 512 frames at 48 kHz and accepts
`--block` and `--rate`. LV2 Atom buffer capacities are a separate message-memory policy.

### Launching

`--profile NAME|FILE` names the device the app runs on ([RFC 0024](../docs/rfcs/0024-device-profiles.md)):
`qemu-aarch64`, `imx8mm-evk`, `kick`, `ignite`, `modx-m` or `fantom-07` (built in, in `common/profiles/`), or a profile file
([schema](../docs/profile.schema.json)). Without it the app makes a profile of the computer.
Its `apps` decide Home's tiles; its block is the audio request.

Settings is the Rust UI's app (the JUCE Settings app process is gone, #285). Its
Signing keys page lists the
signing keys ([RFC 0006](../docs/rfcs/0006-packages-and-portability.md#signatures)) by name and
fingerprint, never a private key, and makes one. **Export Performance...** asks
whether to sign: Not signed unless a key is chosen, or **Make a key...**; the item and the
whole archive are then signed. Installing names the archive's signer, and whether this device
trusts the key.

External MIDI controllers have profiles of their own ([RFC 0024](../docs/rfcs/0024-device-profiles.md#controllers)):
`smk37-elite` (the SMK37 Elite with its stock firmware, read from a unit with the monitor below;
its buttons not described yet) and `modx-m-usb` (estimated) are built in, and `--controller FILE`, given as
often as wanted, adds one or replaces the built-in of its id; the app passes those files to the
engine it starts (`oscairn-engine --controller FILE`), which reads the profiles itself. Where
two profiles match an input, the Settings app's (the Rust UI's) **MIDI controllers** page chooses between them
(or none, or each by MIDI channel), and ignores a port; the engine keeps both per port name in
its data folder and plays them at once. Until a choice is made the first by id takes it.
A port the profile marks `ignore` (a duplicate, like the SMK37's `-Private`) is left out by
the engine, so its notes do not play twice. While a MIDI input whose name
matches a controller's port is connected, the engine plays it and the controller's groups
join the device's: its knobs play the banks of the part Play's knobs follow (and the page Play
shows, when they are Play's knob row, as on the desktop; else the first), its faders part
levels, its scene buttons scenes, with pickup for absolute knobs and faders and the relative
encodings decoded; a control the Performance or a part's Sound assigns plays that instead, and
learn takes its moves. Notes reach the parts through the engine's own inputs, as pitch bend and
the standard controllers (the mod wheel's CC 1, sustain) do where the engine's input filter passes
them. Plugging or unplugging a controller
opens or closes it. None of this has been tried with a controller connected yet: the SMK37's
numbers were read with the monitor, not played through the app.

To read what a controller sends, build `oscairn-midi-monitor` (with the app or the engine) and
run it from the build folder, for example `build-app/midi-monitor-cargo/release/oscairn-midi-monitor`:
it lists the MIDI inputs, prints every message (port, channel, type, number, value), and on Enter
or Ctrl-C a table with a row per control (count, lowest and highest value, the values sent),
ready to paste into a profile. `--list` only lists the inputs. Where there is no keyboard input
(a shell that runs one command and shows its output), `--seconds 60` listens for a minute and then
prints the table.

A part sends its MIDI to hardware from the Part page's **MIDI out** tile
([RFC 0012](../docs/rfcs/0012-sync-external-midi-and-multi-device.md#step-1-status)): the
connected outputs by name, and the channel (Own channels keeps each message's). **Clock out**,
chooses the outputs the tempo, Start and Stop go to (the engine keeps them; the JUCE chooser
went with the Groovebox, #358);
it is the device's cabling, not saved with the Performance.

The desktop app is the Rust UI, which has the window, Home, the Performance and parts views and the on-screen keyboards, and
starts the engine itself (#283, #285).
Before an app opens, the shell asks the engine to admit it
([RFC 0025](../docs/rfcs/0025-resource-budgets.md#memory-reserved-committed-and-opportunistic));
refused, a notice says why and what closing would free, and offers **Let the next song go** when
only the prepared next setlist entry is in the way. The desktop has no memory classes, so every
app opens there.

### Apps as processes

RFC 0022's apps that run as programs of their own have no built-in instance any more: the JUCE Setlist
and Settings app processes, their supervisor (`AppProcesses`) and their manifests are gone (#285), the Rust
UI having both screens. The engine still reads app manifests (`common/AppManifest.h`: `Apps/` beside the
program, else `share/oscairn/apps`) for the memory an always-available app reserves
(`SessionSetup.cpp`); none ships.

The Rust UI is their host (`ui/src/apps/`, RFC 0022 step 3). It reads the manifests in `OSCAIRN_APPS`, else the same
folders, and starts an app when it is asked for something: on a connection of its own to the engine it asks for the
app's (`apps.connect`, with the manifest's `permissions`), and starts the app's build with that connection as
descriptor 3 (`OSCAIRN_CONTROL_FD`), its data folder (`OSCAIRN_APP_DATA`, `AppData/<id>/`) and its stdout and stderr
appended to `Logs/apps/<id>.log` (begun afresh past 1 MB). An app's own requests go to the app the musician chose for
the action. Where two apps or more offer one action (the Library's Add to setlist, which the shell's own Setlist
offers too), the first request asks which, and the choice is kept in `apps.json` in the configuration folder, changed
on Settings' Apps page. Quitting the UI stops its apps. Not yet: the step 2 supervision the JUCE supervisor had
(restarts bounded, the hang rule, the memory limit; an app that exits is started again when next asked), and apps on
Windows (no descriptor passing).

`-DOSCAIRN_STANDALONE=ON` builds both the desktop and helper. To build only the live
engine, use `-DOSCAIRN_ENGINE=ON`. Both options default to OFF. Their audio and MIDI devices are Rust crates (`audio-device/`) cargo fetches, and no JUCE. Linux and macOS are supported.
On Linux they also need libcurl's development files, for HTTPS to package repositories
(Debian and Ubuntu: `libcurl4-openssl-dev`), and ALSA's (`libasound2-dev`); configuring
stops and says so when they are missing.

Opening the built app starts the engine automatically (`oscairn-ui`, which runs it from beside itself). The macOS bundle
contains the engine beside the UI executable and the demo plugins in `plugins/`.
On Linux, installed hosts use the sibling `oscairn-engine` and `../lib/clap` plugins. `--plugins DIR` names another folder.

For explicit, externally managed operation, from the repository root on macOS:

```sh
cmake -S . -B build-app -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo -DOSCAIRN_STANDALONE=ON
cmake --build build-app
mkdir -p "$HOME/.oscairn"
chmod 700 "$HOME/.oscairn"
build-app/hosts/engine/oscairn_engine_host_artefacts/RelWithDebInfo/oscairn-engine --socket "$HOME/.oscairn/control.sock"
```

Keep that process running. In another terminal, start the UI against it:

```sh
build-app/ui-cargo/release/oscairn-ui --socket "$HOME/.oscairn/control.sock"
```

(`--socket` makes the UI use that engine and start none). Without `--socket`, `oscairn-ui` on a computer starts its engine and
connects to it.

The socket parent must be private and owned by the user. Explicit `--socket` servers
never replace existing endpoints. SIGINT/SIGTERM stops the helper and removes its own socket.
After an engine crash, verify it has stopped before removing its stale endpoint and
starting a new helper. Reconnecting a UI preserves a running engine's state; restarting
an engine starts the demo graph afresh; use Performance → Open Performance to restore a
[saved folder](../docs/performance-format.md). An engine not `--managed` opens the Performance last open as it starts,
unless `--startup-performance` or `--play`. A silent live-device
smoke test on macOS now verifies the actual KICK UI can be killed and reopened while
the same engine keeps processing; an audible listening check remains separate.

See the [wire contract](../docs/control-protocol.md) for framing, bounds, status fields
and timeout semantics. The socket carries JSON-RPC; no WebSocket or gRPC is involved.

## Audio device channels

The desktop and `oscairn-engine` both accept `--input-device`, `--output-device`,
`--audio-inputs` and `--audio-outputs`. Defaults are no capture and stereo playback.
`oscairn-ui` passes them to the engine it starts (a second launch uses the engine already running; the options configure
a new engine only).
For example, on an interface with at least six outputs:

```sh
oscairn-engine --socket "$HOME/.oscairn/deck.sock" \
  --input-device "Your interface" --output-device "Your interface" \
  --audio-inputs 0,1,2,3 --audio-outputs 0,1,4,5
```

Use the actual device names. Indices are **zero-based**. List order maps graph channels
onto physical channels: here logical output 0/1 uses physical 0/1, and logical 2/3 uses
physical 4/5. Reordering (for example `--audio-outputs 1,0`) is supported. Duplicates,
negative/out-of-range indices, unavailable explicit outputs and missing named devices
are rejected. `--audio-inputs none` disables capture; this host requires at least one
output. The default allows a mono output device and uses the left channel;
explicit output selections never fall back to mono or another device.

The helper exposes one external input port (ID 0, if enabled) and one external output
port (ID 0), each with the selected logical channels. `graph.connect` can route each range
independently; channels 2/3 can be cue without entering channels 0/1 master. The default
demo remains connected only to the first stereo pair. Enabled inputs are not automatically
monitored; connect them explicitly through the control API. That API can also connect
plugin main/aux/sidechain ports and direct input-to-output routes.

The adapter opens a contiguous physical channel prefix through the highest selected
index, so callback channel indices agree across backends. Unselected captured
channels are ignored and unselected outputs are cleared. The adapter passes selected
capture pointers into the graph, which copies capture once before processing. Playback
is staged until rendering completes, preserving aliased duplex buffers. Renderers must
write every logical output, including silence on failure; mapped physical outputs are
then overwritten without a redundant clear. Blocks larger than the core's
maximum are split with the same mapping, using preallocated storage. On macOS, enabling
inputs may require system microphone/audio-input permission; usage descriptions are
included in both the helper and desktop app. Default launches do not request capture.

Where the audio input does not open, or lacks a channel asked for, the Rust audio host
(`hosts/audio/rust`) opens the output alone: the graph's input is silent, `session.status` lists its
channels as unavailable and `audio.devices` says why in its `notice`. It is tried again when the
device is next opened (`audio.set`, or a device that stopped); an input chosen with `audio.set` must open, or
the device plays as it did before. The C++ host refuses such a stream.

`session.status` reports selected physical channel names/indices/availability and
`audioReady`; the desktop shows unavailable audio when the device changes incompatibly.
Sample-rate, device identity or channel-name changes suspend rendering rather than
silently applying old routes to a different device. Restart with the desired configuration
to change it. There is no routing editor, device-selection UI, or persistent project
format yet. Physical multichannel interfaces and target-board drivers still need testing.

A device profile can choose the device and its channels instead
([RFC 0024](../docs/rfcs/0024-device-profiles.md#what-a-profile-holds), `audio.device`): the app
turns it into these options for the engine it starts, unless the command line gives a device or
channels itself, and the OS image's headless session gives the engine the same
(`os/scripts/engine-args.py`, [headless](../os/README.md#headless)). Two more
options come with it: `--device-channels N` opens all N of the device's channels in each
direction used, mapped or not (a TDM link's slots), with every unmapped one kept silent, and
`--sample-rate HZ` asks for that rate and refuses to start at another. On Linux,
`--output-device` and `--input-device` also take an ALSA address (`hw:1,0`) or PCM name: the
engine opens that device (cpal lists the hardware cards itself, so no `defaults.namehint.extended`
is needed to name a `hw:` address) and lists it by the hint's description, as before: the description's lines
joined by "; ". On macOS they take a Core Audio device's name, as before.
For example, the FANTOM-07's profile gives
`--output-device hw:1,0 --audio-outputs 0,1 --device-channels 6 --sample-rate 48000`.

`--audio null`, on the desktop or `oscairn-engine`, opens the null device instead of any real one
(`NullBackend.h`): a thread of its own plays the engine's callback at the pace of its rate and
buffer (48 kHz unless `--sample-rate` says; the buffer as `--buffer-frames` or the profile asks),
and the sound goes nowhere, so meters, the transport, workers and deadlines run as on a device. It
opens no MIDI input or output either (its controllers' Mackie Control and feedback ports
included; the desktop app's own process opens none): a test sends its
notes with `notes.send`. A profile's panel and keyboard (`--panel-device`, `--keyboard-device`)
are still read: they are devices named on purpose, not found by listing. A
profile's device becomes the null device with that device's channels. The user's saved choice
(`audio.json`) is neither read nor written, `audio.devices` says `null` (its `source` and the
device's name) with the device `fixed`, and `audio.set` refuses another device. It is only ever
chosen by the option: a missing device still stops the engine with "no audio output". It reaches
a managed helper as its own `--audio null`, and the helper is identified by it, so a test never
attaches to an engine playing a real device. The `desktop-rust-ui` test and scripted release
checks use it.

The headless `audio-routing`/`audio-routing-lv2` tests check independent master/cue/record
buses, sidechains, explicit averaging, range/cycle rejection, live edits and mixed CLAP/LV2
ports under the allocation guard. `audio-device-channel-map` tests reordered/sparse
physical maps, callback splitting, aliased buffers and missing outputs. JSON and actual
socket tests verify route and device-status round trips. A muted macOS desktop test with
`--audio-outputs 1,0` passed on the Multi-Output Device at 48 kHz/128 frames, including
KICK UI crash/reconnect (the JUCE UI's live test, `desktop_lifecycle.py`, is deleted, #285); it does not establish physical input or four-output operation.

## Diagnosing a listener failure

`bind Unix socket PATH: Operation not permitted` means the OS refused the bind syscall.
Sandbox policies can deny local Unix sockets even in a writable, user-owned 0700
directory; a Unix socket needs no internet connection. Changing directory permissions
does not grant a process permission to bind. The current development execution sandbox
exhibits this restriction. This requires a permitted runtime or a runtime policy change,
not a different RPC protocol or weaker endpoint permissions.

Run the automated checks in a runtime that permits local socket listeners:

```sh
OSCAIRN_REQUIRE_SOCKET_BIND=1 ctest --test-dir build -R '^control-local' --output-on-failure
```

This mode fails if binding is denied; it cannot report a skipped listener test as a pass.
Without that variable, only a permission denial from the bind syscall can skip the
named-socket test. Path validation and file preservation run in a separate test even
when listener creation is unavailable. The named-socket test includes a controller
process crash and reconnect, without using an audio device; the live GUI/listening test
is still separate.


The engine's main thread runs `AudioEngine::run` (`ControlLoop.h`), no JUCE loop: on macOS a
console program has no `NSApplication`, which the loop JUCE gave it needed. Screenshots also check that reopened tempo controls display the engine's
current tempo. The smoke test is silent; it does not establish perceptual audio quality
or test physical MIDI inputs.

## Managed desktop lifecycle

Managed sessions use `engine-<hash>.sock` in a private per-user runtime directory:
`$XDG_RUNTIME_DIR/oscairn` on Linux when available, otherwise `/tmp/oscairn-<uid>`.
`OSCAIRN_RUNTIME_DIR` overrides the directory for isolated sessions/tests. Existing
runtime directories must already be private and user-owned; symlinks are refused.
The hash identifies the canonical plugin directory, not an audio engine backend.

The `.launch` file serializes launchers; the `.lock` file is held by the helper for its
whole lifetime. Under that lock, `--managed` removes an abandoned socket only after
connection refusal and an inode recheck. Regular files, symlinks and reachable servers
are preserved. Lock/log files must be private regular files and are not unlinked while
in use. The PID written to `.lock` is diagnostic; locking, not a stored PID, establishes
liveness. Output goes to `.sock.log`. The helper has its own process group and redirected
standard streams, so the UI's exit does not own its lifetime.

Startup waits up to five seconds for a listener. If a helper launched by this UI never
becomes ready, the launcher terminates and reaps that specific child (force-stopping it
if it does not respond). It never stops an existing helper it merely tried to attach to.
A macOS permission prompt may delay first startup; accept the system prompt and use
Retry if startup timed out. There is no background crash/relaunch loop. Disconnected
controls are disabled. A managed helper's death enables Restart engine; it loads the
fresh demo with transport stopped. Unsaved engine state is not restored. External
`--connect` sessions reconnect but leave lifecycle management to their owner.

The engine is still its own process, so a UI crash leaves the sound playing and a plugin or
engine crash leaves the UI up, but the app is self-contained: quitting it stops its engine
once no other Oscairn window uses it. Each window sends `engine.attach` when it connects and
`engine.release` when it quits normally ([protocol](../docs/control-protocol.md)). A window
that crashes never releases, so its engine keeps playing, with its transport and state, until
a window opens and attaches again, or until the last window still open quits normally (the user
has quit the app). A window whose connection dropped (a timeout) reconnects once to release it. Session save/restore across engine restarts remains
separate work. Checked by `control-local-stream` (two windows and a background job; a crash;
a reopened window quitting) and by hand with the app on macOS (quit, `kill -9`, reopen).

`engine-process-policy` checks ownership locks, refusal to replace unrelated files and
bounded cleanup of an unresponsive child. `engine-process-lifecycle` checks concurrent
launch, UI detachment, reuse, stale-socket recovery and fresh state after an engine crash
using a device-free helper. CI requires socket permission for this test. `desktop-rust-ui` runs
the bundled desktop without `--connect`: its managed helper starts, and stops once the app quits.
Automatic startup, reattachment and the actual recovery button were verified on macOS with the
Multi-Output Device at 48 kHz/512 samples.
Separately, Jacob verified SMK37 notes, pressure response and sequencer PLAY/STOP in the
default managed desktop's KICK layout on October 28, 2026.

## LV2-enabled hosts

Add `-DOSCAIRN_LV2=ON` when configuring either the renderer or the desktop/helper. They
use the same graph adapter. `oscairn-render` accepts `bundle.lv2#plugin-uri` alongside
CLAP paths; `graph.add` accepts a bundle path plus the URI in `pluginId`. See
[LV2 hosting](../core/lv2-host/README.md). The desktop layout and default CLAP demo are
unchanged; the sound picker works with the loaded instrument. LV2-enabled builds
currently link to the installed Lilv libraries; packaging those dependencies for another
computer is separate from the existing helper/plugin copying step.

The DAW plugin built from the Rust layer plays a Performance's LV2 plugins too, in every format
(`plugin-clap-lv2`). It links to the installed Lilv in the same way, so it does not load on a computer without
that. The release builds leave LV2 off.

## Plugin browser and appearance

The JUCE plugin browser, its theme install and the app's splash screen are gone (#285). The Rust Settings has the
theme choice and install, Installed packages and Chain's replace; adding plugin folders to scan
(`plugin-folders.txt` in the Oscairn configuration directory) and the demo graph's slot editor are not in the
Rust UI. Stable identity is `(format, plugin ID)` (CLAP ID or LV2 URI), displayed separately from its
current installation path. Scanning does not promise that a plugin is compatible with the
engine or hardware; the loader checks ports and requirements. Plugin code during loading
and playback still runs in the engine process. See the
[design language, format and install locations](../docs/design-language.md) for themes.

Validation on October 29, 2026: all 54 local LV2-enabled desktop/core tests passed,
including isolated scan failure, repeated atomic replacement, failed-load reference audio,
CLAP/LV2 bus changes, remote replacement errors and theme validation/install/reopen.
The macOS browser scanned 15 installed/bundled descriptors; MDA ePiano and Ambience
loaded through it, and ePiano's Default preset reloaded. Jacob confirmed chords and
sequencer playback sounded normal at 48 kHz/128 frames, with zero reported deadline misses
or dropped MIDI/graph events. Dark, Light and installed Midnight were visually checked.
Element FX advertises 17 stereo input buses and 17 stereo output buses (34 channels in
each direction): Main plus Aux 1–16. This exposed an unnecessary 16-bus restriction,
removed while retaining the 64-total-channel limit per direction. Default graph connections
select the declared main bus; explicit routes can use auxiliary buses without folding
them into the main output. A 17-bus fixture tests both paths and rejects 66 channels.

After the bus-limit fix, the installed Element FX instance loads with all 17 buses.
Its default configuration produced silence in a one-second headless chain, so audible
Element processing is not validated. The MOD ePiano/Ambience listening result above is
separate. One earlier prepared-instance stress run failed; 20 immediate isolated repeats
and subsequent full-suite runs passed without a code change to that subsystem.

### Shared native effect demonstration

On a fresh disposable engine session running its startup Performance, run
`python3 hosts/engine/examples/shared-effects.py /path/to/control.sock --delay build/plugins/oscairn-test-delay.clap`
from the repo root. It needs the Test Delay, which the tests build: the Oscairn Delay released from oscairn/effects
has no native effect contexts (0.5.2).
This configures Saws / short echo and Square / long echo as prepared sounds on buses 1/2,
with two independent Delay contexts sharing an engine. It prints graph routes, actual
parameter values and resource telemetry. Open the KICK UI on that socket and select the
prepared sounds; the existing Main route also keeps default sounds usable.

Add `--play` on initial setup for 26 seconds of notes, overlapping patches and tails;
use `--play-only` to replay a configured session. The script leaves the sounds/chains
available for pads or sequencer testing. It modifies the session, so use a fresh test
engine rather than a working Performance. This is an explicit-routing example; automatic
Sound/chain management and persistence remain planned.

Performance save/reopen uses the [versioned JSON folder format](../docs/performance-format.md), including
prepared sounds, shared effects, routing and plugin state. The desktop Performance menu
exposes Save As and Open; validation precedes replacement of the playing graph.

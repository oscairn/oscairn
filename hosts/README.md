# Hosts

Programs built on the core: a file renderer, a live audio/MIDI engine and a desktop UI.

- `render/`: `oscairn-render`, the headless file renderer used in CI.
- `audio/`: shared JUCE 9 audio/MIDI adapter. It opens the default audio output and all
  MIDI inputs, converts arrival timestamps, and services the JUCE-free core `Session`.
  On Linux without the ALSA sequencer it reads ALSA raw MIDI devices itself (`RawMidi.h`,
  parsed by `MidiStream.h`) into the same path.
  The startup Performance has two parts: Synth (the keys play the Basic Synth into the
  Delay) and Groovebox (the step sequencer, also playing that synth). Its nodes are named
  `sequencer`, `synth` and `delay`, which the panel layouts bind to.
  MIDI notes, polyphonic/channel pressure, sustain (CC64), emergency releases (CC120/123)
  and optional MIDI clock enter here.
- `engine/`: `oscairn-engine`, a console process that owns that audio/MIDI adapter and a
  local JSON-RPC server. No JUCE GUI modules are linked. Closing a connected controller
  does not close the audio engine or reset its transport/held notes.
- `plugin-core/`: the DAW plugin's core ([RFC 0047](../docs/rfcs/0047-daw-plugin.md) step 1),
  a library every plugin format wraps: one Performance per instance, picked from the library and
  loaded on a control thread of its own while the DAW's blocks keep playing, its state the whole
  Performance as the engine saves it. No device layer: the DAW's blocks are the clock.
- `process/`: desktop helper startup and lifetime locks, independent of JUCE. A
  launcher attaches to a running engine or starts the bundled helper. Its destruction
  leaves that helper alive. Concurrent launches share one engine per plugin directory and audio configuration.
- The Rust UI, `oscairn-ui`, is in [`ui/`](../ui) and is not built by default ([Rust UI](../docs/rust-ui.md)).
- `common/`: what the engine and the apps share, apart from any UI: device profiles (`Profile`, `profiles/`),
  session setup (`SessionSetup`), app manifests (`AppManifest`), `Executable.h`, the built-in themes (`themes/`,
  which the Rust UI embeds) and their tests (`common-profile`, `common-executable-file`). These still use `juce_core` (JSON, files, strings), no JUCE UI module; removing that is the non-UI JUCE batch (#281, #283).
- `standalone/`: `Oscairn`, the desktop UI and panel layouts. It starts at Home
  ([launching](#launching)). It starts or reconnects to a helper by default through
  cached `RemoteControl`. `--in-process` runs audio in the UI process; `--connect SOCKET`
  attaches to an externally managed engine. After disconnection the UI retries and refreshes snapshots, without replaying commands.
  If its managed engine stops, a banner offers **Restart engine**, which opens a fresh
  demo session. Startup failures offer Retry/Quit; snapshot commands fail immediately.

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
existing paths. Failed connections do not replay uncertain mutations. The diagnostic
`--in-process` mode can inspect/select/retire existing contexts but disables preparation,
because its plugin main thread is also the UI thread. Use the default separate engine for
the full workflow. A pending preparation has the control API's 30-second timeout; closing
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

Desktop builds request **128 frames** when opening the default device through JUCE.
JUCE selects a supported size if the device cannot provide that request; the startup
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
The Settings app's **Audio** page uses them (below). When the device restarts at another sample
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
A panel profile fills the display with no title or menu bar and shows its screen's layout; its
`apps` decide Home's tiles and the Apps menu; its block is the audio request. `--layout` still overrides the
layout for a run (on the desktop, `--profile kick` shows the KICK's screen, full screen).

**Apps → Settings...** opens the Settings app (below) where it runs (against an engine on a
socket); with `--in-process` it is disabled, there being no app to open. The Settings app's
Signing keys page lists the
signing keys ([RFC 0006](../docs/rfcs/0006-packages-and-portability.md#signatures)) by name and
fingerprint, never a private key, and makes one. **Export Performance...** (and the Library's Export) asks
whether to sign: Not signed unless a key is chosen, or **Make a key...**; the item and the
whole archive are then signed. Installing names the archive's signer, and whether this device
trusts the key.

External MIDI controllers have profiles of their own ([RFC 0024](../docs/rfcs/0024-device-profiles.md#controllers)):
`smk37-elite` (the SMK37 Elite with its stock firmware, read from a unit with the monitor below;
its buttons not described yet) and `modx-m-usb` (estimated) are built in, and `--controller FILE`, given as
often as wanted, adds one or replaces the built-in of its id; the app passes those files to the
engine it starts (`oscairn-engine --controller FILE`), which reads the profiles itself. Where
two profiles match an input, the Settings app's **MIDI controllers** page chooses between them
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
them. Not with `--snapshot`. Plugging or unplugging a controller
opens or closes it. None of this has been tried with a controller connected yet: the SMK37's
numbers were read with the monitor, not played through the app.

To read what a controller sends, build `oscairn-midi-monitor` (with the app or the engine) and
run it from the build folder, for example `build-app/hosts/oscairn_midi_monitor_artefacts/RelWithDebInfo/oscairn-midi-monitor`:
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

The app starts at **Home** ([RFC 0030](../docs/rfcs/0030-system-shell-launcher-and-navigation.md)):
a top bar and the apps as tiles, each with a line of its state: Performance, Library, Setlist
and Settings, those the profile offers (the computer's and the KICK's offer all four;
Settings' tile is there where the app runs as a process). In the desktop layout, Home is the window's content: Performance opens in its place (its
toolbar has a Home button), and the other apps open in their own windows; **Apps → Home** goes
back. In a panel layout, Home covers the screen, and each app opens on the screen in a frame whose top
bar has its name and a Home icon. Back goes Home for now. The Performance app opens in **Play**, for the stage: the scenes, a row of knobs
following the Performance's controls (or the selected part's), and a strip per part and bus;
**Edit** (in the top bar, or the desktop's toolbar) goes to the parts views, and **Play** back.
Selected, a part's knobs follow its banks: its own controls, then its instrument's first
parameters, then each effect's main control, as many at a time as the device has screen knobs or assignable knobs (**Bank** pages them). On a device with
knobs, **Learn** assigns one: move it, then touch a strip, its M, a scene or a knob.
Each MIDI input has an on-screen keyboard (`KeyboardWindow.h`), and so does the built-in input,
the on-screen keyboard proper, where the profile offers it (`onScreenKeyboard`, RFC 0024). Its keys
play as that input (`notes.send`'s `input`): parts whose devices take it hear them, through their
zones, splits and channel, and parts limited to other devices do not; the built-in one plays as
**Built in**, which **Any device** includes. It plays on the selected part's channel when that part
takes one. Click or touch a key (lower on it is louder, or one velocity with **Fixed velocity**), drag
across the keys, or type A W S E D F T G Y H U J K O L P ; with Z and X for an octave down and up,
while its window has focus and no modifier is held. **Sustain** keeps keys let go sounding. Keys
light as the input's own notes arrive (`session.status`'s `heldNotes`), and a thin band over the
keys marks each part the input plays, over that part's keys. On the desktop each is a floating
window over Oscairn's own (not over other apps), its size and place kept per input in
`keyboard.txt` in the configuration; several can be open at once; Esc or the close box closes it.
On a device's screen it is a sheet over the app, one at a time, with Close. The keyboard button
beside a part's devices, and on the keys and MIDI input in Routing, opens one; **View → On-screen
Keyboard** opens the built-in one. Nothing opens by itself: while no MIDI device is connected, Play
shows one quiet line, "No MIDI device. Open the on-screen keyboard", until a device connects or it is
dismissed (kept). Notes are let go on key-up, mouse-up, focus leaving it, its window going behind,
closing it, its input unplugged, and Panic.
`--view Part|Mixer|Routing|Controls|Play` (desktop layout only) opens the Performance app on that
view instead. Before an app opens, the shell asks the engine to admit it
([RFC 0025](../docs/rfcs/0025-resource-budgets.md#memory-reserved-committed-and-opportunistic));
refused, a notice says why and what closing would free, and offers **Let the next song go** when
only the prepared next setlist entry is in the way. The desktop has no memory classes, so every
app opens there.

### Apps as processes

The Setlist is a program of its own, `Oscairn Setlist` ([RFC 0022](../docs/rfcs/0022-apps-and-requests.md)
step 2), in `standalone/apps/setlist/` with its manifest (`app.json`). The build puts each app's
folder (the manifest and its build) in `Apps/` beside the app (inside the macOS bundle; on
Linux installed as `share/oscairn/apps`), and the shell reads the manifests there at start.
`AppProcesses` (`standalone/AppProcesses.h`) supervises them:

- **Started** when opened, or when another app sends it something (the Library's **Add to
  setlist**), with a connection the engine makes for it (`apps.connect`, [control
  protocol](../docs/control-protocol.md#apps)), held to its manifest's `permissions`
  ([permissions](../docs/control-protocol.md#permissions)), as its descriptor 3 (`OSCAIRN_CONTROL_FD`), its
  data folder (`OSCAIRN_APP_DATA`, `AppData/<id>/` in the data folder) and the actions the shell
  answers (`OSCAIRN_ACTIONS`). It never sees the control socket. Its stdout and stderr are
  appended to `Logs/apps/<id>.log` in the data folder, started afresh past 1 MB when it starts.
- **Shown** on the desktop as its own window, brought forward when its tile or Apps menu item is
  chosen (the shell's `oscairn.app.show` request, which every app answers). On macOS the shell
  then makes the app the active app (`AppProcesses_mac.mm`), as macOS brings another process's
  window in front of the active app's only then; when it quits, macOS hands back. On a panel the
  shell keeps a frame under its top bar and the app's window, without a title bar, is put over
  it; nothing from the app is drawn by the shell. A separate window above the shell's is
  step 2's stand-in for the device's display path (RFC 0022 step 6).
- **Crashed** (or over its manifest's `memory.max`, read every 100 ms): a notice across the top
  says so, with **Details** (its log); the app in front is started again at once and comes back
  where it was (the Setlist keeps the entry playing in its data folder). Past 3 restarts a
  minute it stays closed, with **Open again**. An app behind is started when next opened. On
  macOS apps start with `-ApplePersistenceIgnoreState YES`: else AppKit meets an app stopped
  soon after it started with a modal offer to reopen its windows, which holds it, quit included.
- **Hung:** the engine pings each app every second. Silent 5 seconds in front: "not
  responding", with **Wait** and **Close** (which stops it and starts it again); 10 seconds
  behind: stopped.
- **Closed** by the musician (its window's close): it quits, which is not a crash. Quitting the
  shell stops its apps.

The Setlist asks for picks (Add) and Play's Previous and Next through the shell, and takes
Performances sent to it, all through the engine (`oscairn.send.performance`,
`oscairn.step.setlist`, `oscairn.send.setlist.entry`). Apps run as processes only against an
engine on a socket: with `--in-process` the Setlist is not offered. `desktop-apps` checks all of
this offline against a socket session.

Settings is one too, `Oscairn Settings` in `standalone/apps/settings/` (its
[README](standalone/apps/settings/README.md) says how to add a page), granted `system` alone.
The shell hands it the device's profile (`OSCAIRN_PROFILE`, from `--profile`), and it shows the
pages that apply there: each page in `Pages.cpp` says where (the OS, a device or the desktop, the
profile's hardware), and a page a build leaves out is left out of the list. Wide with a mouse,
the list is a column beside the page; narrow or with touch, the list, then the page with Back.
Built so far: **Audio**, the output device, the input device where the engine opens inputs, the
sample rate and the buffer size from `audio.devices`, each applied with `audio.set` off the
message thread; where the device came from and any device passed over are said under it, a
device the profile fixes is shown so and cannot be chosen, a refused change says why under it,
and it is listed again when the status's `audioDevice`, `sampleRate`, `bufferSize` or
`audioDeviceList` change. **MIDI controllers**, everywhere: a row per MIDI input with its
controller profile (Automatic, None, each that fits, or each of them by MIDI channel) and an
Ignore switch, what the port is under it, changed with `controllers.choose` and
`controllers.ignore` and listed again when the status's `midiPortList` changes. **Package
repositories**, everywhere: each repository by name, address and root key fingerprint, with an on/off
switch and Remove for the user's own (the official and the device's can be turned off, never
removed), and **Add a repository...** for an https:// address alone, listed first with
`packages.list`, its root key's fingerprint and the name that key signed asked about before it
is trusted, a non-https address refused before the engine is asked (a file goes through the
Library's Install... > File).
`desktop-settings` checks the pages per profile, the Audio page on an
app connection granted `system` against a socket session whose audio host is a stand-in (no
device opened), the MIDI controllers page against the engine's own controllers on input names,
the Package repositories page against the same session with the web a stand-in transport serving
a signed folder,
the connection allowed `audio.set` and refused `graph.add`, and the app started
as a process. Not yet: permissions per app connection (step 4),
packaging (step 5), sandboxing (step 6), and handing an app a fresh connection after an engine
restart (it quits and the shell starts it again instead).

`-DOSCAIRN_STANDALONE=ON` builds both the desktop and helper. To build only the live
engine, use `-DOSCAIRN_ENGINE=ON`. Both options default to OFF. JUCE is downloaded for
these hosts, while core and renderer builds need no JUCE. Linux and macOS are supported.
On Linux they also need libcurl's development files, for HTTPS to package repositories
(Debian and Ubuntu: `libcurl4-openssl-dev`), besides JUCE's own Linux dependencies; configuring
stops and says so when they are missing.

Opening the built app normally starts the helper automatically. The macOS bundle
contains the helper beside the UI executable and the demo plugins in `plugins/`.
On Linux, installed hosts use the sibling `oscairn-engine` and `../lib/clap` plugins.
`--plugins DIR` selects a separate managed session for that canonical plugin directory.

For explicit, externally managed operation, from the repository root on macOS:

```sh
cmake -S . -B build-app -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo -DOSCAIRN_STANDALONE=ON
cmake --build build-app
mkdir -p "$HOME/.oscairn"
chmod 700 "$HOME/.oscairn"
build-app/hosts/engine/oscairn_engine_host_artefacts/RelWithDebInfo/oscairn-engine --socket "$HOME/.oscairn/control.sock"
```

Keep that process running. In another terminal, start the UI:

```sh
open build-app/hosts/standalone/oscairn_standalone_artefacts/RelWithDebInfo/Oscairn.app --args --connect "$HOME/.oscairn/control.sock" --layout kick-screen
```

Quit any existing Oscairn UI first so `open` starts it with the new arguments. On Linux,
run the corresponding executable in `oscairn_standalone_artefacts/RelWithDebInfo/` directly.
Both hosts accept `--plugins DIR`; connected UI mode uses the helper's plugins.
The normal demo launcher now uses managed-helper mode. `--in-process` selects single-process
operation explicitly and cannot be combined with `--connect`.

The socket parent must be private and owned by the user. Explicit `--socket` servers
never replace existing endpoints. SIGINT/SIGTERM stops the helper and removes its own socket.
After an engine crash, verify it has stopped before removing its stale endpoint and
starting a new helper. Reconnecting a UI preserves a running engine's state; restarting
an engine starts the demo graph afresh; use Performance → Open Performance to restore a
[saved folder](../docs/performance-format.md). An engine not started by the desktop
app (`--managed`) opens the Performance last open as it starts, unless `--startup-performance`. A silent live-device
smoke test on macOS now verifies the actual KICK UI can be killed and reopened while
the same engine keeps processing; an audible listening check remains separate.

See the [wire contract](../docs/control-protocol.md) for framing, bounds, status fields
and timeout semantics. The socket carries JSON-RPC; no WebSocket or gRPC is involved.

## Audio device channels

The desktop and `oscairn-engine` both accept `--input-device`, `--output-device`,
`--audio-inputs` and `--audio-outputs`. Defaults are no capture and stereo playback.
Desktop options reach both its managed helper and `--in-process` mode. Managed helpers
are identified by canonical plugin directory **and** audio configuration, so a different
channel selection cannot silently attach to an engine with the old selection. Audio
options cannot be combined with `--connect`; configure that external engine separately.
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
index, so callback channel indices agree across JUCE backends. Unselected captured
channels are ignored and unselected outputs are cleared. The adapter passes selected
capture pointers into the graph, which copies capture once before processing. Playback
is staged until rendering completes, preserving aliased duplex buffers. Renderers must
write every logical output, including silence on failure; mapped physical outputs are
then overwritten without a redundant clear. Blocks larger than the core's
maximum are split with the same mapping, using preallocated storage. On macOS, enabling
inputs may require system microphone/audio-input permission; usage descriptions are
included in both the helper and desktop app. Default launches do not request capture.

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
engine opens the device JUCE lists by that name hint's description. ALSA lists `hw` devices only
with `defaults.namehint.extended on`, which the OS image sets in `/etc/asound.conf`; elsewhere,
put that line in `~/.asoundrc` to name a `hw:` address. On macOS they take a Core Audio device's name, as before.
For example, the FANTOM-07's profile gives
`--output-device hw:1,0 --audio-outputs 0,1 --device-channels 6 --sample-rate 48000`.

`--audio null`, on the desktop or `oscairn-engine`, opens the null device instead of any real one
(`NullDevice.h`): a thread of its own plays the engine's callback at the pace of its rate and
buffer (48 kHz unless `--sample-rate` says; the buffer as `--buffer-frames` or the profile asks),
and the sound goes nowhere, so meters, the transport, workers and deadlines run as on a device. It
opens no MIDI input or output either, nor does the desktop app's own process (its controllers'
Mackie Control and feedback ports; its log says `0 MIDI ports open in the app`): a test sends its
notes with `notes.send`. A profile's panel and keyboard (`--panel-device`, `--keyboard-device`)
are still read: they are devices named on purpose, not found by listing. A
profile's device becomes the null device with that device's channels. The user's saved choice
(`audio.json`) is neither read nor written, `audio.devices` says `null` (its `source` and the
device's name) with the device `fixed`, and `audio.set` refuses another device. It is only ever
chosen by the option: a missing device still stops the engine with "no audio output". It reaches
a managed helper as its own `--audio null`, and the helper is identified by it, so a test never
attaches to an engine playing a real device. The `desktop-launch` test and scripted release
checks use it.

The headless `audio-routing`/`audio-routing-lv2` tests check independent master/cue/record
buses, sidechains, explicit averaging, range/cycle rejection, live edits and mixed CLAP/LV2
ports under the allocation guard. `audio-device-channel-map` tests reordered/sparse
physical maps, callback splitting, aliased buffers and missing outputs. JSON and actual
socket tests verify route and device-status round trips. A muted macOS desktop test with
`--audio-outputs 1,0` passed on the Multi-Output Device at 48 kHz/128 frames, including
KICK UI crash/reconnect; it does not establish physical input or four-output operation.
Pass `--managed --audio-outputs 1,0` to `desktop_lifecycle.py` to repeat the desktop
flag-forwarding and device-mapping check, including crashing the UI that launched the helper.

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


## Live desktop regression test (opt-in)

With a desktop session and audio output available, this test starts its own helper and
KICK UI, mutes the synth, kills its UI process, and verifies that the same helper keeps
advancing before reopening the UI at 143 BPM. It saves before/after PNGs and logs, then
stops only the processes it started and checks orderly socket cleanup. It is not part
of default CTest because it needs live devices and a desktop.

```sh
python3 hosts/engine/tests/desktop_lifecycle.py \
  build-app/hosts/engine/oscairn_engine_host_artefacts/RelWithDebInfo/oscairn-engine \
  build-app/hosts/standalone/oscairn_standalone_artefacts/RelWithDebInfo/Oscairn.app/Contents/MacOS/Oscairn
```

The first live run exposed a macOS console-loop issue: `runDispatchLoop()` returned
immediately without an `NSApplication`. The helper now pumps `runDispatchLoopUntil()`
in bounded intervals, keeping JUCE timers and native device events active without a
GUI application. Screenshots also check that reopened tempo controls display the engine's
current tempo. The smoke test is silent; it does not establish perceptual audio quality
or test physical MIDI inputs.

## Window order test (opt-in, macOS)

`desktop-window-order` starts the real app with `--audio null --app settings` in fresh folders
and reads the window server: Settings, its own process, must be the active app with its window
over the shell's (the shell hands activation over when an app it shows answers). It puts the
app's windows on screen and takes the active app and keyboard focus for a few seconds, so a
plain `ctest` skips it; set `OSCAIRN_WINDOW_TESTS=1` to run it, when nobody is using the Mac:

```sh
OSCAIRN_WINDOW_TESTS=1 ctest --test-dir build -R '^desktop-window-order$' --output-on-failure
```

It is skipped too when the shell never became the active app (another app was in use as it
started), since then it had nothing to hand over.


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
using a device-free helper. CI requires socket permission for this test. `desktop-launch` runs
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
unchanged; the sound picker works with the loaded instrument. The plugin browser below
can replace the instrument/effect. LV2-enabled macOS builds
currently link to the installed Lilv libraries; packaging those dependencies for another
Mac is separate from the existing helper/plugin copying step.

## Plugin browser and appearance

Open **Plugins…** on any panel screen, the **Plugins** menu, or KICK **BROWSE**.
Scan the bundled and standard CLAP/LV2 locations, or **Add folder…**. Folder choices persist
in `plugin-folders.txt` in the Oscairn configuration directory. Scans run off the UI thread
in a fresh helper per binary/bundle, with timeout/cancellation and visible failure reports.
The browser searches by name, maker or format, separating instrument and effect candidates.

Select **Instrument** or **Effect** and explicitly **Replace instrument/effect**. These are
the demo graph's `synth` and `delay` slots; this is not yet a general rack/graph editor.
The current plugin keeps playing until the candidate is ready and routing is validated.
Failed loads keep it intact. Successful replacement stops that slot's notes/tails and removes
its prepared sounds. Finish staged routing and remove its parameter-lock mappings first.
Fixed Basic Synth knob bindings disable for other instruments; use the searchable generic
parameter editor, with host formatting, gestures, stepped and read-only controls.
The existing sound picker exposes instrument presets as prepared sounds. **Reload with
preset** in the browser also supports effect presets by preparing a replacement instance.

Stable identity is `(format, plugin ID)` (CLAP ID or LV2 URI), displayed separately from its
current installation path. Scanning does not promise that a plugin is compatible with the
engine or hardware; the loader checks ports and requirements. Plugin code during loading
and playback still runs in the engine process. `--in-process` remains diagnostic: browsing
and parameter inspection work, while replacement/preparation requires the separate engine.

**System theme** applies appearance across layouts, panels, browser and generated editors.
Install a data-only theme with **Install theme…**; built-in Dark and Light remain available.
See the [design language, format and install locations](../docs/design-language.md).
While the app starts its engine (or connects to one) a splash screen shows the mark, the name
and a line of status, or the error if the engine cannot start; the theme may change its image
and colors. The engine starts off the message thread, so the splash stays drawn; with
`--in-process` it starts on the message thread, where its audio devices open.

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

On a fresh disposable engine session running Basic Synth and native Delay, run
`python3 hosts/engine/examples/shared-effects.py /path/to/control.sock` from the repo root.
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

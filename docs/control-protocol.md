# Control protocol: implemented subset

`JsonRpc` (`core/control/rust/src/rpc.rs`, in the `oscairn-control` crate) adapts a `Session` to
[JSON-RPC 2.0](https://www.jsonrpc.org/specification). Call
`dispatch(session, message)` on the control thread with a complete UTF-8 JSON document.
The return value is one compact JSON document, or `None` when no response is due.
The adapter performs no I/O, creates no threads and never runs on the audio thread.
`LocalServer` serves this adapter over a Unix-domain socket, and `LocalClient` is its client
(`core/control/rust/src/local_socket.rs`). The Rust UI has a client of its own (`ui/src/client.rs`).
`RemoteControl`, the C++ client the JUCE app used, is deleted with the C++ control layer
([RFC 0049](rfcs/0049-control-layer-in-rust.md) step 5).

The [JSON Schema](control-protocol.schema.json) describes the implemented request and
response shapes. [RFC 0003](rfcs/0003-control-api.md) describes the larger planned API.
This subset is protocol version 1. Clients must check `session.hello` capabilities before
using optional methods. Graph editing, parameter coalescing, gestures and subscriptions are
implemented, as are host/device status and helper connections. The desktop now manages
helper startup, reattachment and explicit crash recovery by default.

## Audio routing

Capability `graph.audio-routing` adds explicit channel routes to protocol 1. A connection
uses node IDs/names plus **port IDs** from `graph.get`, not port-array positions. External
capture/playback endpoints are the numeric `input` and `output` IDs in that result
(`4294967294` and `4294967295`). The top-level `audioInputs` and `audioOutputs` describe
the external ports; plugin ports remain inside each node. Audio arrays are flattened in
port-list order internally, while the control API preserves each port's ID and channels.

For example, route a plugin's stereo output port 30 to channels 2/3 of external port 0:

```json
{"jsonrpc":"2.0","id":1,"method":"graph.connect","params":{"kind":"audio","from":"deckB","fromPort":30,"fromChannel":0,"to":4294967295,"toPort":0,"toChannel":2,"channels":2,"gain":1}}
```

Use actual advertised IDs; the numbers above are illustrative. Explicit routes require
all four fields `fromPort`, `fromChannel`, `toPort`, `toChannel`; `channels` defaults to 1
and `gain` to 1. Each range must fit wholly within its selected port. Gain must be finite
and within -16..16. Multiple connections sum, with no hidden normalization or limiting.
For a stereo-to-mono average, connect each source channel separately to the same target
channel with gain 0.5. For mono-to-stereo, explicitly connect the source to both destination
channels. Unconnected channels are silent. Extra plugin outputs remain independent;
there is no automatic fold into master. Missing ports and invalid ranges reject the edit.

Audio routes have one identity per source/destination channel pair. Ranges expand into
these pairs, so overlapping range and single-channel connections cannot duplicate a
signal. Repeating a connection updates its gain; connections from different source
channels still sum. The parts' own routes are the one exception: a pair carries one route per set of live gains
(a part's fader wire and its send to a bus that plays where it does, each scaled by its own faders, send and the
master), so `graph.get` may list a pair more than once, each with its gain, which sum.
`graph.get` always returns explicit single-channel routes (`channels: 1`).
`graph.disconnect` removes the selected pairs regardless of gain; omit `gain` when
disconnecting. Gain changes are staged until `graph.commit` and do not yet ramp.

Node-only `graph.connect` is a main-bus convenience operation using the same route
collection. CLAP uses its declared main port (or its only port). LV2 mono/stereo plugins
use their one/two separate audio ports; larger ambiguous LV2 layouts require explicit
port/channel routes. External endpoints use their first configured port. Matching channels
connect in order, a mono source is duplicated into a stereo destination, and otherwise
only the shared channel count connects. Additional buses never fold into the main bus.
Node-only `graph.disconnect` removes **all** audio routes between the two nodes.

All routing edits take effect at commit, which validates dependency cycles and builds
buffers/routes outside the audio callback. A failed commit preserves the live plan.
External audio layouts are supplied when constructing Graph/Session and remain fixed for
that session. Limits are 256 input and 256 output channels per node or external endpoint
set, and 4096 source/destination channel pairs per graph. Format-adapter limits also apply: CLAP currently
allows 16 ports and 64 channels per direction. Existing 64-KiB wire-message limits still apply
(no pagination yet); large topologies may not fit until paged snapshots exist.
Shared-host CLAP instances lock their loaded audio port IDs, order and channel counts.
A later structural rescan fails that instance under its render gate and preserves the
original port metadata; reload/reconnect the node to adopt a new layout. Names and flags
may still refresh. This prevents old cue routes from following a changed port index.
The stereo `process` overload remains a convenience for stereo layouts; other layouts
use the overload taking input/output arrays and channel counts. Missing capture channels
are silent; missing required output buffers fail and silence supplied outputs.

`session.status.audioInputs` and `.audioOutputs` list logical channels in order, each as
`{"deviceChannel":4,"name":"Output 5","available":true}`. `audioReady` reports whether
the current device/rate/channel layout can run. The audio adapter reports unavailable
selected channels and does not redirect them. A computer's USB audio (`--usb-audio`), where the engine takes it, is the
last two of `audioInputs`, unavailable while no computer is there. Layout/device changes require restarting
the helper; UI configuration and runtime device switching remain future work. Older
servers lack these fields/capability; a client should keep their stereo
snapshot defaults but not silently downgrade explicit routing requests.

## Requests and responses

Requests use named `params` objects. Unknown method-parameter fields are
rejected. `params` can be omitted for `session.hello`, `session.status`, `audio.devices`, `controllers.inputs`, `transport.get`, `graph.get` and `graph.commit`; `{}` also works.
Positional arrays receive invalid-params errors. Extra envelope fields are ignored. A key
that appears twice in any object of a request, at any depth and `params` included, makes
the request invalid (`-32600`, null ID); in a batch, that element's answer is the error.
Neither the first nor the last of the two is taken.

An ID is a string or an integer that fits in signed 64 bits (`-9223372036854775808` to
`9223372036854775807`). A fraction, an exponent, a value out of that range, `-0`, `null` or any
other type makes the request invalid (`-32600`, null ID). The ID is echoed exactly as
written, never converted or rewritten. Omit `id` for a notification: valid notification envelopes receive no
response, including when their method or parameters fail. Invalid envelopes receive an
error with a null ID. Notifications therefore cannot confirm queue acceptance; use
requests for commands whose outcome matters.

A nonempty JSON-RPC batch executes in input order and returns responses in that order,
omitting notifications. An all-notification batch returns no document. A batch is not a
transaction: a failing member does not undo preceding members. Nested batches are invalid
request members.

| Method | `params` | `result` |
| --- | --- | --- |
| `session.hello` | omitted or `{}` | `protocolVersion`, `server`, supported methods and optional features in `capabilities`, `limits` |
| `engine.attach`, `engine.release` | `{}` | `{"accepted":true}`. A UI attaches when it connects to a managed engine and releases it when it quits normally; the managed engine stops once every attached client has released it. A client that disconnects while attached (a crash) keeps the engine running until a client attaches again, or the last attached client still connected releases it; clients that never attach (background jobs) do not count. Engines started without `--managed` ignore both |
| `session.status` | omitted or `{}` | `audioDevice`, `outputMode` (`"stereo"`, `"mono-sum"`, or `"left-only"`, see `audio.outputMode`), `midiInputs` (each `{"source","name","kind","port"}`, below), `midiOutputs` (the same shape; `source` is the output's own number, from 1), `sampleRate`, `bufferSize`, `cpuLoad`, `deadlineMisses`, `lateBlocks`, `silentBlocks`, `badOutputBlocks` (the plugins' blocks the engine did not let through, a sample not finite or past +120 dBFS, each faded out over 1 ms; a plugin doing so for a quarter second is also among `failures`), `audioUnderruns`, `audioDeviceList` (changes when audio devices come or go: `audio.devices` lists them again), `midiPortList` (changes when MIDI inputs come or go, or a port's controller profiles or ignoring change: `controllers.inputs` lists them again), `refusedLoads` (the Performance loads that failed since the engine started, whichever client or the engine itself asked, a reopen at the start too) and `refusal` (why the last did; an app shows it for a load it did not ask for), `mixedVersions` (each plugin the open Performance plays at two or more versions at once, `{format,id,versions}`, versions in order, stand-ins left out; [RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md#mixed-versions-and-memory): offered to align with `parts.useVersion`, never aligned on its own), `graphEventDrops`, `midiEventDrops`, `audioReady`, mapped `audioInputs`/`audioOutputs`, `failures`: each plugin that has failed and is silent (`node`, `name`, `reason`), `notices`: what the last Performance load, Sound or import passed over without failing (an optional asset missing; a plugin that refused its saved state, which the Performance opened with as a failed, silent stand-in, its state kept as saved, the plugin named here and in `failures`: a Performance is refused only for what no part can do without), as text; at a Performance change also when the last Performance's notes could not ring out whole: "the last Performance's notes could not ring out: ... so they faded out in 150 ms" (the two together past the CPU budget, the tail faded), "... would not fit this device's memory, so they faded out in 150 ms and this one opened" (a cut, faded), "some of the last Performance's notes could not ring out: NAMES faded out in 150 ms, so that this one fits ... beside the rest, which rings on" (plugins of the last let go for it while they sounded, issue 330), each only when a note was held, pedaled or heard in the last tenth of a second, "the last Performance's notes ring out without part of their chain: ..." (a way out of the outgoing chain into a plugin the new one took over is left out), "the notes still ringing from two Performances ago faded out at this change: ..." (an instrument rings out one change's notes at a time: those an earlier change left ringing in it fade out in the plugin's choke time), and "a sound from before the last change still going at ring-out's limit was let go: ..." (30 seconds after the change with no note held, 2 minutes with one); a change never ends sounding notes without one of these (the ring-out rule is under `budget.estimate`), `ringOut`: since the engine started, how many times the last Performances' sound ended other than by ringing out, by way, so a run on a device names it: `cut` (opened at once for memory, a tail heard, faded out in 150 ms), `faded` (faded in 150 ms for CPU), `chokedOlder`, `partial`, `panicEnded` (a node still sounding ended by a panic, `notes.panic` or a panic button; no notice, the player asked), `limitEnded` (ring-out's limits), `fadeEnded` (nodes still sounding taken at a fade's end, the fade's notice given as it began), and by plugin, issue 330's steps: `kept` (sounding instances the next Performance kept as they were, their notes going on), `releasedSilent` (silent ones let go so that it fits) and `releasedFaded` (sounding ones faded out and let go for it, the rest ringing on), and `workers`: each plugin in its own worker process with the CPU time it has used in seconds, restarts included, its memory in bytes (its share of the worker's own memory: on Linux resident memory less the file pages the worker held at its start, its binary and libraries, which every worker shares and the budget counts once; on macOS the physical footprint), and the microseconds its last block took inside the worker and the most any block has since the worker last started, which nothing resets, its allowance per block in microseconds, and its blocks past the allowance since it was loaded, played late and silenced, as `lateBlocks` and `silentBlocks` below (`node`, `name`, `cpu`, `memory`, `block`, `blockMax`, `allowance`, `late`, `silent`; `engine.timing` has the distribution), and `heldNotes`: the keys held now on each source that has any (`source`, as in `midiInputs`, or 0 for the built-in keys, pads and `notes.send` without an input; `keys`, ascending), from the last rendered block, which an input's on-screen keyboard lights; `uiChannels`: each `oscairn.ui-channel` channel of a plugin playing now, as `ui.channels` lists it with its `node` and its node's name as `plugin` first, `dropped` counting the messages lost to its limits (a full queue, a message too long or not finite, one to the plugin over its rate); and, only while a Performance is being opened, `loading` (`{name, step, loaded, total}`, as `performance.loading` [below](#long-requests) says it). The `status` topic pushes it at most four times a second, like the rest |
| `engine.timing` | `{}` or `{"reset":true}` | The audio path's timing since the last reset, for finding where glitches come from. `warmupBlocks` (512), `bucketBounds` (the buckets' upper bounds in microseconds, 16 to 65536; one more bucket holds everything at or above the last), and three measurements, each `{seconds, steady, startup}`: `callback`, how long each audio device callback took, start to end (empty in a host without an audio device); `lateness`, how much later each callback started than the one before it plus one period (an early one counts as 0; the first after the device starts has none); and `workers`, each plugin in its own worker, once however many nodes render through it (`node`, `name`, `parts`, `roundTrip`, `allowance`, `late`, `silent`, `collect`, `wake`, `run`, `busy`, `missPanics`, `minorFaults`, `majorFaults`, `cpu`, `involuntarySwitches`, `guard`, `called`, `rested`, `events`, `mostEvents`, `asleep`, `controlSilences`): an instrument several parts share (sound contexts, RFC 0021) under the first of its nodes, and each of a node's prepared instances apart; `parts`, the names of the parts whose nodes it renders for; each block's round trip as the engine sees it, from handing the block to the worker until it found it done or gave up waiting; the worker's allowance per block in microseconds; and its blocks past the allowance since the last reset (counted from the reset call, not the next block), played late and silenced, as `session.status` defines them. The round trip taken apart (RFC 0045), each a measurement like it: `collect`, from the hand-over until the engine's thread came for the result (the rest of the round trip is its wait); `wake`, from the hand-over until the worker's audio thread ran; `run`, from then until the worker was done with the block (these two as the worker stamped them, recorded once the engine sees the block done, one it gave up on as the next block is handed over); `cpu`, the CPU time the worker's audio thread used in that run (`CLOCK_THREAD_CPUTIME_ID`, read where `run` starts and ends), which a run far above it was not computing for, the thread not scheduled or asleep. A block's run and its cpu go together as the pair that tells the two apart: a histogram's `maxCpu`, in microseconds like `max`, is the cpu of the block that took `max` (0 in every measurement but `run`). And counted since the last reset like `late` and `silent`: `busy`, the silent blocks never handed over because the worker was still busy with the last; `missPanics`, the panics sent to the plugin right after a block it did not render, each ending its notes (since RFC 0045's miss policy, none after a block late or not handed while the worker was busy, which loses no events; only after one whose events were lost, as a control silence in the worker or a carry that dropped a release); `minorFaults` and `majorFaults`, the page faults of the worker's audio thread, and `involuntarySwitches`, the times it was taken off a core (involuntary context switches) (Linux; 0 elsewhere); `called`, the blocks handed to the worker, and `rested`, those its plugin slept through without being called (asleep after its last block, nothing for it: [plugin porting](plugin-porting.md)); `events`, the input events (notes, parameters, beat and harmony changes, whatever the engine sent) handed to the worker in those blocks, replayed after a restart or carried from a block not handed included, and `mostEvents`, the most in one block (counted from the `reset` call like `called`); `asleep`, whether its plugin said in its last block that it is asleep (`CLAP_PROCESS_SLEEP`; also true for a worker down), not part of the window: a worker `asleep` yet called on most blocks is kept awake by the host, not by its plugin; `controlSilences`, counted since the last reset like `called`: the blocks the worker did not render because a control operation held its plugin (a whole-state save or load excludes rendering), each silent and followed by a reset of the plugin, which ends every note it holds (an instrument several parts share: all of theirs, a ringing Performance's included; the recovery record of sounds prepared beside a playing instance is therefore saved only once it sleeps). `guard`, the load guard on the worker's lane ([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md)), not part of the window: `limit` and `took`, the lane's limit and what its plugins took in the last block, in microseconds (0 with no budget), and the notes the nodes it serves gave up since they loaded, by reason: `faded` for the lane's own limit, `fadedForTotal` for the lanes' total on the audio cores, or for a lane held off its core (the least important voices on any lane, [RFC 0046](rfcs/0046-voice-importance-across-parts.md)), `choked` without a fade because the lane's block was about to be missed, `fadedForLoss` because blocks on the lane or after it (an insert, a bus it sends to) were lost, `fadedForDeadline` because the audio callback reached its deadline, or came within the profile's `compute.deadlineSlack` of it (from any lane, quietest released first); and `lost`, the nodes' own blocks played late or silenced since they loaded, as the guard counted them; `importanceMismatch`, the times a plugin reporting its least important voices (`oscairn.voice-budget` draft 2) was found sounding more voices than the cap the guard gave its context, two reports on (it did not give up what it listed; expected 0); `heldOff`, the blocks the lane was over its time or lost a block only by waiting for a core (its thread's CPU time within the limit, or woken a quarter of its time late), which the guard answers from any lane rather than the lane's own voices. `seconds` is the time from the window's first block to its last. `startup` holds a measurement's first `warmupBlocks` blocks after the engine or its audio device starts, a Performance loads, or the worker starts or restarts, and `steady` the rest, so one-offs at a start stay out of the steady figures. Each histogram is `{count, max, maxAt, buckets}`: `max` in microseconds, `maxAt` in seconds from the window's first block, `buckets` the counts. `reset: true` returns the window and starts a new one with the next block, for every measurement; a read before that block is empty. Not part of the window, so `reset` leaves them: `instances`, each plugin instance loaded, once however many nodes play it ([RFC 0045's resident instances](rfcs/0045-audio-scheduling-on-small-devices.md#resident-instances-the-agreed-resident-engines)): `plugin` (its ID), `memory` (bytes, as `session.status`'s `workers` count it; 0 for a plugin in the engine's process), `inUse` (a Performance plays it, or it rings out), `idle` (seconds since it was kept warm, unused; 0 in use), and the layout ([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#what-the-timing-tools-must-report)): `nodes` and `parts` (the names of the open Performance's nodes it plays and of their parts, in their order; empty for one ringing out or kept warm) and `worker` (`engine` for a plugin in the engine's process, else `w1`, `w2` and so on, numbered in the order they first appear here, the instances in one worker process alike); those in use come first, in the order of their first node, which a Performance keeps from one load to the next, so two reads can be compared; `cores`, the cores every audio thread keeps to (`OSCAIRN_AUDIO_THREAD_CORES`; empty: any, no worker having a core of its own); and `open`, the last Performance opened: `name`, `reused` (nodes opened in an instance already loaded: taken over, an effect context or a sound in a loaded instance), `loaded` (instances loaded, a process each for a plugin in its own worker), `kept` (of those reused, the ones holding the node's state already: reset, not given it), and milliseconds: `total` (from the call until it plays), `read` (reading it and loading every plugin and its state; done ahead for one prepared ahead), within the read `load` (each instance loaded: its process started, the plugin loaded and activated, which the engine cannot tell apart), `restore` (state loads into fresh and reused instances, as long as each call took: samples a plugin loads after it returns are not in it), `reset` and `save` (a reused instance cleared, and its own state saved first), `beside` (sounds prepared beside those of a playing instance, which the node then plays on), and `publish` (the change at the cue); and `callbackMax` (issue 340), the audio callback's longest block in microseconds in each phase of that load, as `callback` measures it: `read` (from the call to the cue, a fade before the read included), `publish` (the change at the cue) and `after` (the 512 blocks after it; still growing while those last), 0 for a phase in which no callback ran (and in a host without an audio device); and `lost` (issue 865), the blocks its plugins in workers have lost since the change was published, as `incoming` (this Performance's) and `outgoing` (the last one's, ringing out), each `{"late","silent","busy","controlSilences"}` as the `workers` entries count them. Unlike `session.status`'s sums these start at 0 with each open, count an instance taken over only from then, keep what a worker lost after it ends, and leave out plugins added later. Needs the `system` permission |
| `audio.devices` | omitted or `{}` | The audio device, for Settings ([RFC 0024](rfcs/0024-device-profiles.md#audio-device-status)): `outputs`, each output device (`name`, the `sampleRates` and `bufferSizes` it offers), and `inputs`, each OS input device the same way on non-fixed hosts (unless started with `--audio-inputs none`) or when a fixed host opens inputs (else empty); the device open (`output`, `input`: empty when input is Off or unavailable), its `sampleRate` and `bufferSize`; `source`, where the device came from: `user` (a choice saved by `audio.set`), `profile` (the device profile's, or the engine's `--output-device`), `default`, or `null` (the engine's `--audio null`: the device, named `null`, writes nowhere at real-time pace; then `fixed`, and `audio.set` refuses another device and saves nothing); `fixed`: the profile's device with its channel map (or the null device), then the only device listed, and the profile's `rate` its only rate; `notice`: a device passed over and why (the device chosen missing at start, so the profile's or the default opened; the device open went away), or empty. A device not open is asked for its rates and sizes without being opened. `-32005` from an engine without an audio device |
| `audio.set` | any of `output`, `input`, `sampleRate`, `bufferSize` | As `audio.devices`, after applying it. Each must be one `audio.devices` offers for the output device chosen (or open), else `-32602` saying what is offered, for example `12345 Hz is not a sample rate Studio offers (44100, 48000, 96000)`; so is another device when `fixed`, or `input` when inputs are disabled (`--audio-inputs none` or a fixed host without inputs). On non-fixed hosts (unless `--audio-inputs none`), a non-empty `input` enables capture on that device dynamically (exposing hardware port `0` in `graph.get` and `ports.list` and emitting `graph.changed`), and `input: ""` turns capture Off (closing the capture stream, clearing saved `input` in `audio.json`, removing hardware port `0`, and emitting `graph.changed`). The device restarts with it, silent for the moment between; a new rate activates every plugin again at it, in the engine and in workers, keeping its state, as when the device changes rate by itself. Notes held go on through a switch at the same rate (a plugin activated again at a new rate may end the notes it held); notes and releases that arrive during the switch are kept and play when the device starts again. A device that fails to open: the one before opens again as it was and `-32005` says why (`Broken did not open: ...; Headphones plays again, as it was`). Saved in the data folder (`audio.json`), over what was chosen before, and opened at the next start ahead of the profile's device; missing then, the profile's and then the default open, as `notice` says. A change reaches `status` subscribers as `audioDevice`, `sampleRate` and `bufferSize` |
| `audio.outputMode` | `{}` answers `{"mode":"stereo"}` (the default), `"mono-sum"`, or `"left-only"`; with `mode` (`"stereo"`, `"mono-sum"`, or `"left-only"`) it saves the choice and applies it atomically to Main Out | `{"mode":"stereo"}` or `{"accepted":true,"mode":"mono-sum"}`. `stereo` passes L and R unchanged; `mono-sum` writes `0.5 * (L + R)` to both L and R; `left-only` writes L to both L and R (avoiding stereo phase cancellation). Single-channel hardware output devices automatically fold `stereo` to `mono-sum` (or keep `left-only`) so channel 0 receives the full mix. Persisted in the data folder (`output-mode.json`); changes reach `status` subscribers as `outputMode` |
| `audio.outputMirrors` | `{}` answers `{"mirrors":[...],"ports":[{"id":0,"name":"Main","channels":2,"mode":"main"},...]}`; with `{"port":1,"mode":"mirrorMain"}` or `"independent"` it updates mirroring atomically on extra output ports (`port >= 1`), persists `output-mirrors.json`, and publishes a `graph` notification | `{"mirrors":[1],"ports":[...]}` or `{"accepted":true,"mirrors":[1],"ports":[...]}`. Mirrored ports receive Main Out post-master / post-`audio.outputMode` |
| `panel.lamps` | `set`: 1 to 1024 `{control, on}`, `{lamp, on}`, `{control, level}`, `{lamp, level}` or `{control, color}` | The device panel's button lamps: `control` names a switch by the device's [panel map](panel-map.schema.json), through its entry's `lamp`; `lamp` is the lamp's own number (0..1023, the device's; on the FANTOM-0 as [its panel map](../devices/roland-fantom0/panels/fantom-07.json) lists them). One of three forms, exactly: `on` (a boolean) lights the lamp or turns it off (level 150 and 0, the app's); `level` (an integer 0..255) sets that lamp to a brightness instead; `color` (three integers 0..255, for a control with colored lamps — a pad's red, green and blue, its entry's `lamps`) sets each to its component, by `control` name only. Only a lamp whose state changes is sent, one message each, from the control thread; the engine remembers what it sent, so asking again for the same sends nothing; a lamp the device could not be sent, and every one after its link was opened again, is sent again by the engine itself, not counted in `sent`. `{"supported":true,"sent":N,"unknown":[...]}`: `sent` lamps changed, `unknown` the names the map gives no lamp, left alone (a quiet answer: a screen may name a lamp the map does not know yet). `{"supported":false,"sent":0,"unknown":[]}` from an engine with no panel lamps (a desktop, a device without them): nothing done, no error. At most 200 changes a second, a burst as large: a request that would pass that is refused whole with `-32005` and nothing changes |
| `system.rolandNextBoot` | `set` (optional): `true` or `false` | Roland's own system at the device's next power-on, once, instead of Oscairn (docs/fantom-0.md, "Starting at power-on"): `set` true writes the file the device's boot script honors and removes, false removes it, absent only reads. The file is the one `OSCAIRN_ROLAND_NEXT_BOOT` names in the engine's environment (the FANTOM's start gives `/var/oscairn/stock-next-boot`, the bundle's `var/oscairn` as its chroot sees it). `{"supported":true,"set":B}`, `set` whether the file is there now; `{"supported":false,"set":false}` from an engine with none named (a desktop): nothing done, no error. A file that cannot be written or removed is `-32005` |
| `system.reset` | `set` (optional): `"none"`, `"settings"` or `"everything"` | Factory reset ([RFC 0038](rfcs/0038-diagnostics-backup-and-reset.md#factory-reset)), which the engine does at its next start, before it opens anything: `settings` puts the settings back and keeps what the user made and installed, `everything` empties Oscairn's data and configuration folders, `none` takes back one asked for, absent only reads. Kept on the disk when it answers, so the power may go off next. `{"pending":P}`, `P` the one waiting now, in the same words. Any other word is `-32602`; a data folder that cannot be written is `-32005`. The caller asks the person first. Not open to apps |
| `system.update` | `do` (optional): `"status"`, `"check"`, `"look"`, `"download"`, `"usb"` or `"previous"` | System updates ([RFC 0028](rfcs/0028-system-image-updates-boot-and-power.md#installing-one-on-the-fantom)), done by a program outside the engine whose pipe `OSCAIRN_UPDATE_PIPE` names in the engine's environment (the FANTOM's start gives it). `do` starts one: read how things stand; look for a newer release online; look for a newer update on the USB drives; download and install the newest release; install the newest update on the drives; make the version before the last update the next to start. Nothing running changes: what is installed is tried at the next power-on. `{"supported":true,"busy":true}` while it goes on, which any call but a second `do` answers (that one is `-32007` with `{"reason":"busy"}`; `status` is not refused): ask again without `do`. Then `{"supported":true,"busy":false,"state":S}`, `S` the last one's answer: `did` (the word), `error` (why it was not done; empty: it was), `available` (the newer release a `check` or `look` found, or empty), `skipped` (why each other update file on the drives was not taken), and how things stand after it, each empty when there is none: `running`, `next` (what the next power-on starts), `previous` (what can be gone back to), `failed` (the last update and why it was not kept) and `blocked` (why nothing can be installed here yet). `{"supported":false}` from an engine with no pipe named (a desktop); `-32005` when that program does not run or gave no answer. The caller asks the person before installing. Not open to apps, and not in `hello`'s capabilities |
| `system.backup` | `folder`, `profile`, `passphrase`, `encrypt` (optional) | Backs up the user's own data ([Backups](library-archive.md#backups)) to `folder`, an absolute path: an earlier backup's is brought up to date, in any other a new `Oscairn Backup` is made. `profile`: the device profile's ID, whose model's settings are restored only onto the same. With a `passphrase` (at least 8 characters) the signing keys go in, sealed with it; with `encrypt` `true` too, which needs one, the whole backup is encrypted. An encrypted backup is brought up to date only with `encrypt` and its own passphrase; one that is not becomes encrypted when asked. `{"job":N}`: the work goes on beside the engine's, asked about with `system.backupJob`. `-32005` with `{"reason":"playing"}` while the transport plays; `-32007` with `{"reason":"busy"}` while another backup, read or restore runs. Closed to apps, as the five below |
| `system.restoreRead` | `folder`, `profile`, `passphrase` (optional) | Reads the backup in `folder`, for a review before it is restored; also while the transport plays. An encrypted one opens only with its `passphrase`. `{"job":N}`, whose `result` has how many `performances`, `sounds`, `setlists`, `items` (of other types), `takes`, `samples` (files), `apps` (with data) and `settings` (files) it holds, its `bytes`, `profile` and `platform`; `packages` (the first 300 installed where it was made: `id`, `name`, `version`, `repository`, and `here`, whether one of that ID is installed here); `secrets`, whether it has signing keys; `trusted` and `repositories`, every key it would trust (`name (key ID: scopes)`) and every address it would add (`address (root key ID)`), a backup that would add more than 100 of either refused; `otherModel`, the settings not restored onto this profile; and `leftOut`. The files' own hashes are checked by the restore |
| `system.restore` | `folder`, `profile`, `settings`, `passphrase`, `keys` (optional) | Checks the whole backup and makes it ready; nothing here changes until the engine's next start puts it in place. `settings`: whether the settings, themes and app data here are replaced by the backup's, or only missing ones added. Without a `passphrase` the signing keys are left out, and with `keys` `false` too, as an encrypted backup needs its passphrase either way. `{"job":N}`, whose `result` is `{files,keys,restart:true}`; refused as `system.backup` is. A second restore before that start takes the first one's place |
| `system.backupJob` | `job` | How a job is: `{job,state,error,reason,done,total,result}`: `state` `running`, `done`, `failed` (with `error`; `reason` is `passphrase` when it does not open the backup or its keys, and `encrypted` when the backup needs one and none was given; nothing was written then) or `canceled`; `done` and `total` in bytes, 0 until known; `result` once done, a backup's `{folder,files,bytes,written,keys,leftOut}`. The last 16 are kept. `-32602` for no such job |
| `system.backupCancel` | `job` | Asks a job to end; `system.backupJob` says when it has. A new backup is removed, one being brought up to date stays as it was, and a restore changed nothing |
| `system.restorePackages` | `forget` (optional) | The packages the last restored backup names that are not installed here, from the start that put it in place: `{"packages":[{id,name,version,repository}]}`, at most 300, `repository` the address each was installed from, empty when not known. One is no longer listed once it is installed. `forget` `true` empties the list. It installs nothing: `packages.install` does, with its checks. The names are the backup's, so untrusted |
| `state.info` | `{"node":"synth"}` | `{"supported":true}` when opaque state export is available |
| `state.save` | `{"node":"synth","directory":"/path/to/new-state"}` | `{"saved":true}` after publishing a new state directory |
| `window.info` | `{"node":"synth"}` | `{"available":true,"ui":null,"uiModule":false}`: `available` when the plugin has a window of its own (CLAP's GUI extension) that this engine can show; `ui`, the UI of its own its package declares ([RFC 0048](rfcs/0048-plugin-sdk.md#screen-sizes-and-fallback)), as the manifest's `ui` block (`modules`, `modes`, `prefer`, and `elements` and `inputs` when given), kept at install and checked again on reading, or null for a plugin with none or not installed from a package; `uiModule`, whether one of its modules is built for the engine's platform. The shell picks between it and the generated editor for its screen |
| `window.show` | `node`, `show`, optional `title`: opens the plugin's own window titled `title`, or titles and raises it if open; `show` false closes it. The process hosting the plugin shows it (its worker, or the engine for a plugin placed there, as a window of its own); it closes when the node goes away ([RFC 0019](rfcs/0019-adaptive-ui.md#plugin-windows)). `-32005` when the plugin cannot open it | `{"shown":true}` or `{"shown":false}` |
| `presets.list` | `{"node":"synth"}` | `{"presets":[{"uri":"urn:example:preset","name":"Warm"}]}` |
| `properties.list` | `{"node":"sampler"}` | `properties` entries: `uri`, `name`, `type`, `readable`, `writable` |
| `properties.get` | `{"node":"sampler","uri":"…"}` | `{"value":null}` or a typed plugin-confirmed value |
| `properties.request` | `{"node":"sampler","uri":"…"}` | `{"accepted":true}` when a readable property's refresh is queued |
| `properties.set` | `{"node":"sampler","uri":"…","value":{"type":"path","value":"/samples/piano.wav"}}` | `{"accepted":true}` when a writable property's change is queued |
| `params.list` | `{"node":"synth"}` | numeric `node`, array `parameters` of `id`, `name`, `minimum`, `maximum`, `defaultValue`, `stepped`, CLAP `flags` and `module`, its CLAP module path (`"Oscillator 1/Pitch"`, or empty), by which editors group it; `widget` (`auto`, `slider`, `knob`, `buttons`, `switch`, `list` or `range`) `priority` (1 first, 0 none) and `group` (parameters of one module sharing a nonzero group are drawn joined) from the plugin's `oscairn.ui` hints, kept only where they fit the parameter, and for a range `rangeHigh`, its high parameter; `role` (`cutoff`, `attack`, `mix`... as the role banks name them, and `outputBus`, the parameter choosing a sound's output port) when the plugin declares one; and when it is part of a rich view (`oscairn.ui` draft 4), `view` (its number), `field` (its place: `attack`, `level0`, `rate1`, `keyLow`, `breakpoint`, `algorithm`, `operatorLevel`...) and `index` (the operator, from 1 to 8, or the element or zone, from 1 to 32; 0 the view's own; a field with an index past its limit is left out of the view, as if it had no view), with a time or rate field's `seconds`, its stage's length at evenly spaced values from its minimum to its maximum (each value of a stepped parameter of at most 128, else 33) when the plugin gives them (draft 5's `seconds`, or value texts with units), and an algorithm's `algorithms`, its routing at each value from its minimum (`inputs`, eight operator masks, `carriers`, `feedbackFrom` and `feedbackTo`); and what a plugin declares of its editor (`oscairn.ui` draft 6), each missing when it declares none: beside `parameters`, `uiTabs`, its pages and tabs in its order (`id`, `parent`, 0 for a page, else a page's `id`, and `name`), as the plugin gives them (an editor leaves out the bad ones), and on a parameter `uiTab`, the `id` of the page or tab it is on, and `valueIcons`, the icon of each value of a stepped parameter from its minimum (`enum oscairn_icon` in `ui.h`; 0 none). The list changes when the node's `parameterRevision` (`graph.get`) does, as after a model load: names, `defaultValue`, `flags`, hints and these |
| `params.get` | `{"values":[{"node":"synth","param":3}]}` | `{"values":[{"node":1,"param":3,"value":0.5}]}` |
| `params.set` | `{"values":[{"node":"synth","param":3,"value":0.7}]}` | same shape as `params.get`, with accepted plain values |
| `params.text` | `{"node":"synth","param":3,"value":0.5}` | `{"text":"50%"}` |
| `widgets.data` | `node`, `feeds` (1 to 16 of `{"name":"curve"}`, each once, with the `revision` last received if any): numbers the plugin computes for its layout's widgets with `oscairn.widget-data` ([RFC 0051](rfcs/0051-layout-widgets-and-tabs.md#data-from-the-plugin)) | `{"feeds":[{"name":"curve","revision":1831919978,"values":[0,0.5,1]}]}`, at most 4096 numbers a feed. `values` is left out when `revision` is the one sent; a feed the plugin does not have, or that did not answer within 50 ms, is left out: keep its last numbers. The plugin is read at most 30 times a second, however often this is asked |
| `ui.channels` | `node` | `{"channels":[{"name":"level","direction":"toUi","kind":"latest","type":"floats","maxSize":8,"maxRate":30,"written":40,"dropped":0,"delivered":1}]}`: the plugin's `oscairn.ui-channel` channels ([RFC 0048](rfcs/0048-plugin-sdk.md#2-the-ui-to-dsp-channel)): `direction` `toUi` or `toPlugin`, `kind` `latest` (one message, a newer one replacing it unread) or `queue` (16 in order, the newest dropped when full), `type` `floats` or `bytes`, `maxSize` in bytes, `maxRate` messages a second (at most 60), and since the plugin loaded the messages `written` (taken), `dropped` and `delivered`. Empty for a plugin without the extension, or a worker that did not answer within 50 ms |
| `ui.read` | `node`, `channels` (1 to 16 channel names, each once) | `{"channels":[{"name":"level","messages":[[41,0.25]]}]}`: what each channel to the UI gives now, oldest first, a message as its floats or as its bytes (0 to 255); a channel the plugin does not have, or that did not answer within 50 ms, is left out. A read opens the channel for a second: until a client reads it, the plugin's writes are not taken and cost nothing. A `latest` channel gives a message only when there is a newer one, a queue what waits, at most `maxRate` a second however often this is asked |
| `ui.send` | `node`, `channel` (a channel to the plugin), and `floats` (numbers) or `bytes` (0 to 255) | `{"accepted":true}`: the message reaches the plugin on its main thread. Refused with `-32005` when it is longer than the channel's `maxSize`, a float is not finite as a 32-bit float (`1e39` is not), it is no channel to the plugin, or it is over the channel's rate (a burst of up to 16, then `maxRate` a second), each counted in `dropped` |
| `ui.performance` | `node`, `inputs` (1 to 5 of `notes`, `pedals`, `wheels`, `controls`, `transport`, each once: the package manifest's `ui.inputs`, which the UI's host passes), optional `since` (the `cursor` of the last reply) | Read-only `oscairn.performance` ([RFC 0048](rfcs/0048-plugin-sdk.md#performance-input-for-the-ui)): what the node's part is played, only the kinds asked. `notes`: `cursor`, `notes` (since `since`, oldest first, each `{"key","on","velocity","channel","source"}`: velocity 0 to 127, `channel` 0 to 15 or null for a note on every channel, `source` as in `midiInputs`), `dropped` (notes lost since `since`: the engine keeps the last 256 for readers, a reader further behind loses the oldest), and `held` (the keys held now in the part's range on the inputs it hears, whatever their channel). Without `since`, or one past the engine's (another run), from now. `wheels` (`pitchBend` 0 to 16383, `modWheel`) and `pedals` (`sustain`, `sostenuto`, `soft`, `expression`, `foot`, 0 to 127): each one's latest value on the channels the part hears, left out until it is moved. `controls`: the part's controls and those with a target on the node, each `{control, value}`. `transport`: the `transport.get` shape. The part's zones filter by key, velocity, channel and device, not transposed; a part taking its notes from another part's plugins is given none, and a node in no part everything. The audio thread writes it with no allocation, lock or wait: a UI that reads slowly loses old notes, never delays the sound. It changes nothing: a UI changes a plugin only through parameters |
| `transport.get` | omitted or `{}` | `playing`, `tempo`, `beat`, `clockSource`, `clockOutputs` |
| `hardware.capabilities` | omitted or `{}` | Read-only: the accelerators and device clocks this engine offers plugins through `oscairn.hardware`, as the device profile's `hardware` records them ([RFC 0004](rfcs/0004-hardware-services.md#step-1-status)). `accelerators`: each record (`id`, `kind`, `abi`, `device`, `firmware`, `operations`, `banks`, `regions`, `voices`, `parts`, `memory` in bytes, `clock`, `pipelineFrames`, `offline`, `evidence`; a capacity the record leaves out is null, unknown), `available` and the `reason` when not (no service for it in this build, its firmware missing, `failed`), and what is `reserved` (`voices`, `parts`, `memory`, `regions`); `clocks` (`id`, `rate`, `driftPpm`, `leadMicros`, `queue`, `cancel`, `evidence`); `cpuFallback`: the CPU time per block leases may reserve for their CPU fallbacks (`micros`) and what is (`reserved`); `failures`: each accelerator failure (`accelerator`, `time` on the plugin's timeline, `cpuFallback`: whether the plugin had a prepared CPU fallback, or was interrupted). An engine without accelerators, every one so far, answers `{"accelerators":[],"clocks":[],"cpuFallback":{"micros":0,"reserved":0},"failures":[]}` |
| `transport.set` | one or more of `playing` (boolean; `false`, whether or not it was playing, also sends every note effect of the Performance, a plugin whose notes feed another such as an arpeggiator, MIDI CC 123 on each channel: it stops and lets its notes ring out, its settings kept; [plugin porting](plugin-porting.md)), `tempo` (1..1000), `clockSource` (`"internal"` or `"midi"`), `clockOutputs` (up to 16 device rules choosing MIDI outputs, as for a part's `devices`, replacing the last; empty, the default, sends no clock), `ramp` (a gradual tempo change, with `tempo`: `seconds` or `beats` (one of them, not both) and optional `curve` (`"linear"`, `"exponential"` or `"s-curve"`; default `"linear"`); the tempo glides sample by sample and plugins see it through the CLAP transport's `tempo_inc`, and it is off with `"midi"` as the clock source) | `{"accepted":true}` |
| `link.get` | omitted or `{}` | Ableton Link ([RFC 0012](rfcs/0012-sync-external-midi-and-multi-device.md#step-3-status)): `available` (false on a host whose blocks have no known time, such as the DAW plugin), `interfaces` (each network interface with an IPv4 address, and each one chosen that is not there now, its `address` then empty: `{name,address,thisComputer,chosen}`; `thisComputer` is the loopback, for other apps on the same computer), `startStopSync`, and `peers`, how many others are in the session. Closed to apps, as `link.set` |
| `link.set` | one or both of `interfaces` (up to 16 names from `link.get`, replacing the last; empty, the default, turns Link off and closes its ports) and `startStopSync` (Play and Stop shared too; default off) | As `link.get`, after it. Kept in the data folder (`link.json`), not in a Performance and not in a backup; a factory reset turns it off. Anyone on a chosen network can change the tempo (RFC 0039). While others are in the session, `transport.set`'s `tempo` changes it for all, a `ramp` arrives at once, Play waits for the bar (`transport.get` says `playing` when it starts), and a Performance opened plays at the session's tempo. Link is followed with `clockSource` `internal` only. `-32005` for a name that cannot be one, or a host without Link |
| `params.gesture` | `node`, `param`, `begin` (boolean) | `{"accepted":true}`. A client whose connection ends ends the gestures it began |
| `subscribe`, `unsubscribe` | `topics` (1..7 of `params.changed`, `transport`, `graph.changed`, `status`, `record`, `controllers`, `controls.changed`), optional `allChanges` boolean | `{"accepted":true}` |
| `graph.get` | optional `saved` | with `"saved":true`, only `{"parts","wires","disabled"}` as the open Performance was last saved or opened (`disabled`: the IDs of the plugins that were off), what an edited mark differs from; else staged topology, names/plugin metadata/ports (the plugin's `version`, its CLAP descriptor's, which widget verdicts are keyed by; its `lanes`: its param-target lanes, each `{lane, name}`, [RFC 0002](rfcs/0002-param-target.md)), each node's `enabled`, `offMode` (what it does when off: `bypassTrails`, `bypassNoTrails` or `silent`; `graph.offMode`), `ringing` (switched off and still sounding out), `shared` (a node playing one sound of an instance other nodes share: `{engine, channel, bus}`, [below](#parts-sharing-one-instance); `null` otherwise) and `parameterRevision` (another whenever its plugin or that plugin's `params.list` info changes; counted on past the last an earlier engine reserved in the data folder, or from the clock if that is later, so never one an earlier engine gave, even after the clock goes back), connections, mappings, parts, wires (each with `enabled`), `revision`, `staged`, numeric `input`/`output` endpoints |
| `graph.role` | `node`, `role`: one of `insertion-a`, `insertion-b`, `part-eq`, `reverb`, `variation`, `master-effect`, `master-eq`, `arpeggiator` ([RFC 0016's node roles](rfcs/0016-effects-suite.md#where-the-effects-go)), or `null` for none; `graph.get` gives each node's `role` (or `null`). An edit, saved with the node | `{"accepted":true}`; an unknown role or node is refused |
| `graph.enable` | `node`, `enabled`: switches a plugin off or on, as scenes do. Off, it takes no new notes and no sound: notes it holds play on until released, its sound rings out and then stops (`ringing` until then). What it does with what reached it is its `offMode` (`graph.offMode`): by default what reached it passes around it in a series chain, so an effect off is bypassed, and nothing passes in a split lane, on a bus or send, or on a user wire branch. An edit, staged until commit | `{"accepted":true}` |
| `graph.offMode` | `node`, `mode`: what the plugin does when off (issue 477), one of `bypassTrails` (what reached it passes around it, it gets silence as its input, and its tail rings out on top), `bypassNoTrails` (what reached it passes around and its output is cut at once, over a 5 ms fade) or `silent` (nothing passes and its tail rings out); `graph.get` gives each node's effective `offMode`, its own or the default where it is placed (`bypassTrails` in a series chain, `silent` in a split lane, on a bus or send, and on a user wire branch). Scenes switch a plugin off and on and leave the mode alone. An edit, staged until commit | `{"accepted":true}`; an unknown mode or node is refused |
| `graph.add` | `path`, optional `name` and `pluginId` | numeric `node`; `init`, the library ID of the init Sound it started from, where its package has one; `notice`, why that Sound did not load, when it did not |
| `graph.remove` | `node`, optional `userWires` (`remove`, the default, or `reconnect`) | `{"accepted":true}` |
| `graph.connect`, `graph.disconnect` | `kind` (`audio` or `notes`), `from`, `to`; optional explicit audio route fields below | `{"accepted":true}` |
| `graph.map` | `from`, `lane`, `to`, `param` | `{"accepted":true}` |
| `graph.unmap` | `from`, `lane` | `{"accepted":true}` |
| `graph.commit` | omitted or `{}` | new `revision` |
| `parts.add` | optional `name`, `input` (`{"kind":"notes"\|"audio"\|"none","port":N}`, default notes) and `output` port; a name is at most 256 bytes and a Performance has at most 256 parts | numeric `part` |
| `parts.remove` | `part` | `{"accepted":true}` |
| `parts.insert` | `part`, `index`, `node`; optional `split` and `lane` for a lane's chain | `{"accepted":true}` |
| `parts.removeNode` | `part`, `node`, wherever it is in the part | `{"accepted":true}` |
| `parts.move` | `part`, `from`, `to` (chain positions); optional `count` (that many entries from `from` on move together and begin at `to`: a whole [group](#groups-and-boxes-between-parts)), `split` and `lane` | `{"accepted":true}` |
| `parts.group` | `part`, `from`, `to` (the first and last chain position); optional `name`, `split` and `lane`: those neighbors as a [group](#groups-and-boxes-between-parts), none of them in one already | numeric `group` |
| `parts.ungroup` | `part`, `group`: its boxes stay in the chain, and its knobs stay the part's controls | `{"accepted":true}` |
| `parts.groupName` | `part`, `group`, `name` | `{"accepted":true}` |
| `parts.groupKnob` | `part`, `group`, `node` (a plugin in the group), `param`; optional `name` (the parameter's without one): a knob on the group, one of the part's controls with that parameter as its target, at the value the parameter has | numeric `control` |
| `parts.moveTo` | `part`, `node` or `group`, `to`: that plugin or group [to another part](#groups-and-boxes-between-parts), committed | `{"accepted":true}` |
| `parts.copyTo` | `part`, `node` or `group`, `to` (parts): copies with settings of their own, committed | `nodes`: the new ones, part by part |
| `parts.share` | `part`, `node` or `group` (effects), `from`: the parts that feed it, each `{part, level}` (a send at that level) or `{part}` (it plays through the bus); optional `bus` (without one, a new bus, with an optional `name`): the effect moved onto the bus as one instance, committed | numeric `bus` |
| `parts.addSplit` | `part`, `index`; optional `split` and `lane` to split inside a lane; optional `kind` (`copy`, `leftRight`, `midSide`, `bands`, `ports`) with its `splitter` and `joiner` nodes | numeric `split` |
| `parts.removeSplit` | `part`, `split`: its first lane's chain takes its place (after a `ports` split's plugin); other lanes' nodes leave the part | `{"accepted":true}` |
| `parts.addLane` | `part`, `split`; a `ports` split's new lane takes the first output port without one | numeric `lane` |
| `parts.removeLane` | `part`, `split`, `lane`: its nodes leave the part; the last lane removes the split | `{"accepted":true}` |
| `parts.lane` | `part`, `split`, `lane`; any of `zones`, `level`, `pan`, `mute`, `solo` (others keep their values) | `{"accepted":true}` |
| `parts.input` | `part`, `input` (as for `parts.add`, with optional `zones`, `devices`, `maxNotes`, notes at once from 0 (no limit) to 128, `reserve`, the notes the shared budget leaves the part (0 to 128, within `maxNotes`), and `priority`, 0 to 10, lower giving way first, and `receive`, whose pedals the part takes: an object naming `sustain`, `sostenuto` or `soft` with `"all"` (every device's, the default and a class left out), `"none"` or `"own"` (the devices it takes notes from), as in the [Performance](performance-format.md); `part`, for kind `notes`, the part whose plugins send it its notes, an arranger's or a sequencer's, instead of the keyboard (0 or left out; a circle of parts is refused; `graph.get` gives it when it is not 0): [arrangers](developing/arrangers.md); `receive` also names `pitchBend`, `modulation`, `breath`, `foot`, `expression`, `portamento` and `aftertouch`, so a part can ignore the mod wheel or pitch bend whichever device sends it; `graph.get` gives it always, with the classes not at `"all"`. The engine core's note router delivers a part's pedals by it, before the part's first plugin: `NoteZones::takesPedal`, tested by `control-parts-pedals-*`) | `{"accepted":true}` |
| `parts.midiOut` | `part`, `midiOut`: `devices` (rules choosing MIDI outputs, as for inputs; none, the default, sends nothing) and `channel` (1–16; 0, the default, keeps each message's own) | `{"accepted":true}`: the part's MIDI goes to those outputs as well ([RFC 0012](rfcs/0012-sync-external-midi-and-multi-device.md#step-1-status)) |
| `harmony.get` | omitted or `{}` | the Performance's `key`, each part's own (`parts`: `{"part","key"}`, `key` null when it follows the Performance's), and the named `scales`. A key is `root` (0 = C .. 11 = B), `scale` (its pitch classes in semitones above the root, from 0) and `name` (the scale's, when it is one of the pad editor's; else null) ([RFC 0033](rfcs/0033-script-block.md#the-parts-scale-and-chord)) |
| `harmony.set` | `key`: `root` and `scale`, a name from `scales` or pitch classes including 0; with `part`, that part's own key, or null to follow the Performance's again | `{"accepted":true}`; an edit, staged until commit and undone with `edit.undo` (the part's own key and the Performance's). Plugins in a part read its key and the chord held on it through `oscairn.harmony` |
| `parts.output` | `part`, and `bus` (play through that bus) or optional `port` (a graph output) | `{"accepted":true}` |
| `parts.send` | `part`, `bus`, optional `level` (without one, the send is removed) | `{"accepted":true}`: a new level for an existing send is a live gain like `parts.level`'s (followed by `graph.changed`, for the views' wires), unless its routes share another wire's into a bus with no box, or come from an empty bus's send; adding or removing a send is an edit to commit |
| `parts.level` | `part`, `level`, `mute`: its fader; sends are post-fader | `{"accepted":true}`: a live gain ([RFC 0011](rfcs/0011-performance-ui-and-editors.md#instant-controls)): heard from the next block, ramped across it, with no plan compiled (`graph.commit` after it compiles none unless other edits are staged), whatever the wiring: ways to one place through different live gains (the part's fader wire and its send to an empty bus that plays where it does, as the converter writes buses it did not build) are routes of their own, each live. Only a fader on a way with more than three faders on it (buses within buses), or on two ways an empty bus merges into one wire, stages an edit |
| `parts.name` | `part`, `name` (at most 256 bytes) | `{"accepted":true}` |
| `parts.pan` | `part`, `pan` (-1 left .. 1 right): where it plays; its sends keep their own | `{"accepted":true}`: a live gain like `parts.level`'s (each of the part's fader wires into a stereo input scaled by the part's left or right slot), unless a wire's pan also has a lane's or an empty bus's in it, or its wires cannot be live; then an edit to commit |
| `master.set` | `level` (0..2, a gain) and `pan` (-1 left .. 1 right): the Performance's level and pan on its main output, after every part, bus and user wire playing there; `graph.get` gives them as `master`, and each scene its own | `{"accepted":true}`; a live gain like `parts.level`'s, always: every route into the main output carries the master's slot, whatever the wiring, so `graph.get`'s `staged` stays false (an engine before 2026-11-21 staged it where a part's send and fader shared a route, and an app committing after each move heard it only then); an edit, undone with `edit.undo`, stored by scenes with the mix |
| `parts.solo` | `part`, `solo`: while any part is soloed, only soloed parts, the parts feeding them and the buses they feed are heard | `{"accepted":true}` |
| `edit.undo`, `edit.redo` | omitted or `{}`: undoes the last edit, or redoes the last undone | `undo`, `redo`: what each would now do (empty: nothing) |
| `edit.history` | omitted or `{}` | `undo`, `redo` labels, as above |
| `parts.meters` | omitted or `{}` | `meters`: each part's and bus's recent peak after its fader and pan (linear), held and falling: `peak`, and `channels` with one value per channel of its sound (its last plugin's main audio output as wired to where it plays: one for mono, two for stereo, more for surround); and `stolen` and `hardChokes`, the notes its plugins gave up to the shared budget since they loaded, faded out and choked at once because a block was about to be missed ([RFC 0018](rfcs/0018-voice-budget-and-stealing.md#step-3-status)). Optional `master`: the post-master output peak, with `peak` and `channels` (one value per output channel, after master level and pan) |
| `wires.meters` | omitted or `{}` | `meters`: each audio wire's recent peak after its level and pan (linear), held and falling: `wire`, `peak`, and `channels` with one value per channel its source's port sends. A muted wire shows 0 |
| `wires.connect` | `kind`, `from`, `to`; for audio `fromPort`, `toPort`, optional `channels` pairs; optional `level`, `pan` | numeric `wire` |
| `wires.disconnect` | `wire` | `{"accepted":true}` |
| `wires.splice` | `wire`, `node`: atomically replaces a user wire with `from -> node` (using `node`'s main input port) and `node -> to` (using `node`'s main output port), preserving mix, enable, mute, solo, zones and channels; rolls back completely on error | `wires`: `[into, out]` numeric IDs of the two new wires |
| `wires.channels` | `wire` (an audio user wire), `channels` (array of `[from, to]` pairs, or `[]` for auto-matching): updates the wire's channel mapping in place, keeping its ID, mix, pan, mute, solo and enabled intact; rejects invalid mappings without deleting the wire | `{"accepted":true}` |
| `wires.enable` | `wire`, `enabled`: switches a wire off or on. Off, a note wire takes no new notes (held ones are still released); an audio wire is silent. An edit, staged until commit | `{"accepted":true}` |
| `wires.mix` | `wire`, `level`, `pan`, `mute`, `solo` | `{"accepted":true}` |
| `wires.zones` | `wire` (a note wire), `zones` | `{"accepted":true}` |
| `scenes.add` | optional `name`: captures all of it as it is now (below) | numeric `scene` |
| `scenes.store` | `scene`: captures it into that scene again | `{"accepted":true}` |
| `scenes.select` | `scene`: applies the kinds in its scope at once and commits staged graph edits; plugins switched off ring out | `{"accepted":true}` |
| `scenes.remove`, `scenes.name` | `scene` (and `name`); removing one takes it from every mapping's `offIn` | `{"accepted":true}` |
| `scenes.scope` | `scene`, `scope`: the kinds selecting it applies, of `enabled`, `mutes`, `mix`, `parameters`, `mappings`, `zones`; the rest stay as they are | `{"accepted":true}` |
| `scenes.transition` | `scene`, optional `glide` (milliseconds, at most 60000; 0 or absent: at once), `curve` (`linear`, `ease` or `equal-power`) and `launch` (`now`, `beat` or `bar`): how selecting it moves there (below) | `{"accepted":true}` |
| `scenes.tempo` | `scene`, optional `tempo` (1..1000), `seconds` or `beats` (one of them) and optional `curve` (`linear`, `exponential` or `s-curve`): the tempo the scene sets when recalled, instant with neither `seconds` nor `beats`, else a ramp over that time or that many beats; without `tempo`, clears the scene's tempo (it leaves the tempo alone) | `{"accepted":true}` |
| `scenes.untouched` | `parameters` (optional): the `{node, param}` scenes never touch (they touch every other automatable, writable parameter); `parts` (optional): the `{part, kind}` (`level` for level/pan, `sends` for sends) per-part mix controls scenes never touch; at least one of `parameters` or `parts` is required; one taken back gets its current value in every scene | `{"accepted":true}` |
| `controls.add` | optional `name` and `part`, the part that owns it (RFC 0021; 0 or absent: the Performance). A part's control targets only its part's plugins and its other controls, and goes with it into a Sound and when it is removed. A name is at most 256 bytes and a Performance has at most 4096 controls; `controls.add`, `controls.name` and `controls.targets` with targets are also refused (`-32003`) once the controls in `graph.get`'s reply take more than 512 KiB, so that the reply never ends a client's connection by its length | numeric `control` |
| `controls.remove`, `controls.name` | `control` (and `name`) | `{"accepted":true}` |
| `controls.targets` | `control`, `targets`: each `kind` (`parameter` with `node`, `param`; `partLevel` or `partMute` with `part`; `sendLevel` with `part` and `bus`, one of the part's sends, a gain as a part level is (a part's own control may target only its own part's sends); `control` with `control`; `morph` with `from` and `to`, two scenes: the control moves between them, as below; `tempo` with none of these: the transport's tempo, its range 1 to 1000 BPM (0.119119 is 120), set at once as the control moves, only by a control of the Performance's own and never `relative`), optional `start`, `end` (fractions of the destination's range, each within −2..3 (a controller box's swing past its base); end below start reverses), `curve` (`linear`, `exponential`, `logarithmic`, `s-curve`, `{"kind":"db","min":M,"max":X}` with −144 ≤ M < X ≤ 0, `{"kind":"power","exponent":E}` with 0.1 ≤ E ≤ 10, or a measured `{"kind":"table","points":[...]}` with 2 to 128 points within −1..1, as [RFC 0011](rfcs/0011-performance-ui-and-editors.md#the-control-tree) defines them; `graph.get` gives them the same way), `relative`, and `offIn` (the scenes it is off in) | `{"accepted":true}` |
| `controls.source` | `control`, optional `node` and `lane`: the plugin's param-target lane that drives the control (below); without `node`, nothing does. Refused for a node outside the control's part, or a lane that would reach its own plugin through the controls and the graph (one on a plugin whose sound its own hears, as an envelope follower's on its part's synth, is taken, and arrives 512 samples late: [RFC 0002](rfcs/0002-param-target.md#a-lane-on-the-plugin-it-follows)). Takes effect at `graph.commit`, saved and undone as any edit | `{"accepted":true}` |
| `controls.set` | `control`, `value` (0..1): sets its targets, and theirs | `{"accepted":true}` |
| `controls.addMorph` | `part`: a second version of the part's sound, B beside A (below), and the control that moves between them, at A; one per part. It and `controls.copyMorph` are not in `session.hello`'s list | numeric `control` |
| `controls.copyMorph` | `control`, `to` (`a` or `b`): that version made the same as the other. An edit, undone with `edit.undo` | `{"accepted":true}` |
| `pads.get` | omitted or `{}` | the pad map: `bank` and eight `banks` of 16 pads, each `note`, `channel` (-1 follows the player), `velocity` (0 as played), `pressure` (`none`, `poly`, `channel`) |
| `pads.set` | `map` (as `pads.get` returns it) | `{"accepted":true}` |
| `pads.play` | `pad` (0..15, from the bottom-left), `on`, optional `velocity` and `channel` (the player's) | `{"accepted":true}` |
| `pads.pressure` | `pad`, `pressure` (0..1) | `{"accepted":true}` |
| `assignments.get` | omitted or `{}` | `{"assignments":[...],"unlinked":[...],"physicalControls":{...}}` (the extra inputs the Performance has unlinked, see `assignments.link`; the switches set not to latch, `{"button:1":{"latch":false}}`, see `assignments.latch`): the Performance's physical-control overrides ([RFC 0011](rfcs/0011-performance-ui-and-editors.md#physical-controls)), each `control` (its logical identity: `knob:N`, `fader:N`, `button:N` (assignable switches `button:1` up, scene and mute buttons from `button:101`), `wheel:N`, `strip:N`, `jog:N`, `pedal:N`, `footswitch:N`, `aftertouch:N`, `breath:N`, or `cc:CHANNEL:NUMBER`, a control change of a [controller no profile describes](rfcs/0011-performance-ui-and-editors.md#a-controller-no-profile-describes)), `kind` (`parameter`, `control`, `partLevel`, `partMute`, `partPan`, `sendLevel`, `bypass`, `roleOffset`, `scene`, `transport`, `panic`), `node` and `param` for a parameter, `node` for `bypass`, `id` (the control, part or scene; the sending part for `sendLevel`, with its `bus`; the part for `partPan`; 0 for `transport` and `panic`) otherwise, and `part` (0, or the part whose Sound's own assignment it is) |
| `assignments.set` | `control`, `kind` (as above, or `none` to remove its override), `node` and `param`, or `id` (none for `panic` and `transport`, which only a `button:N`, `footswitch:N` or `cc:CHANNEL:NUMBER` takes: all notes off, as `notes.panic`, and play or stop, on every press); `partPan` takes `id`, the part (the pan, −1 to 1 as a 0-to-1 control, 0.5 center); `sendLevel` takes `id`, the part, and `bus`, one of its sends (a gain, heard at the next block); `bypass` takes `node`, off at half the control's travel or more, as a mute; optional `part`: that part's Sound's own assignment, to one of its plugins' parameters or its controls (the mod wheel's target); optional `passes`: the control's function (CC 1, pitch bend...) also reaches that part, or with `part` 0 every part, else the assignment replaces it for the part, or for every part (`assignments.get` reports it when true); optional `stack` (true, `part` 0 only): add to the control's Performance assignments instead of replacing them, so one control plays every target (a slider on the same drawbar of two organ instances), a target already there kept once; `kind` `scene` with `id` 0 is scene select by value: an absolute control (a fader, knob or strip) selects the scene at its position in the list of scenes, on each change of scene, and a switch or relative encoder plays nothing for it | `{"accepted":true}`; an unknown control or target, or a part's assignment to anything not its own, is refused (-32003). An edit: undone with `edit.undo`, saved with the Performance |
| `assignments.link` | `control` (an extra input such as `lever:1`, `joystick:1`, `ribbon:1`, or any control), `linked` (false: it stops driving the logical control its device's profile links it to (`wheel:1`, `wheel:2`) and is a control of its own; true: linked again) | `{"accepted":true}`. An edit, undone with `edit.undo`, saved with the Performance (`unlinked`); a control the device does not have is kept and does nothing |
| `assignments.latch` | `control` (`button:N`, `footswitch:N` or `cc:CHANNEL:NUMBER`), `latch` (true, the default: each press toggles what the switch plays; false: momentary, on only while held, whatever it is assigned to) | `{"accepted":true}`; another control is refused (`-32003`). An edit, undone with `edit.undo`, saved with the Performance (`physicalControls`) |
| `assignments.reset` | `control` | `{"accepted":true}`: the control back to its defaults in one step: its Performance assignments (all stacked ones) and every Sound's own removed, an assignable switch latching again, an extra input linked again; another control is refused (`-32003`). An edit, undone with `edit.undo` |
| `assignments.controls` | optional `part` (the part the knobs follow; 0, the default, the Performance's controls) | `{"controls":[...]}`, every control of the device in the profile's order (groups at the page, row or mode `controllers.view` set), then the assigned ones no profile describes (`cc:CHANNEL:NUMBER`), for a Controls screen: `control`, `function` (the standard controller it passes to every part, `modulation`...; empty: none), `follows`, `default` (`target` as for `assignments.get`, `label` and `layer` of what it plays with no Performance assignment: the built-in defaults and the Sounds' own mappings), `target`, `label`, `layer` (what it plays now), `status` (`default`: no Performance assignment; `custom`: one where the default plays nothing; `replaced`: one over what the default plays), `also` (stacked targets), `parts` (`{part, target}`: for a control with a function, each part's Sound's own assignment, the plugin's own panel mapping that applies in that part), `passes`, `unlinked` (an extra input the Performance unlinked), `momentary`. Layers: `override` (the Performance's), `system` (the system-wide scene select, `controllers.sceneSelect`: part of the `default`), `sound`, `role` (a plugin's declared roles), `convention`, `effects`, `editor`; empty: nothing |
| `assignments.takeUp` | `part`, optional `node` | `{"added":N}`: the panel mapping the controls have by default for that part's plugins' parameters, or with `node` for that one plugin's, which must be in the part (the plugin's roles and the Sound's own mapping, as `assignments.controls`' `default` shows for the part: from the groups' current pages, rows and modes) added as the Performance's assignments, stacked on what the controls already play, so they keep working with the editor closed and drive the matching parameters of several instances; screen knobs (never assigned) and controls with a function are left, and an assignment already there is not added again. An edit, undone with `edit.undo` |
| `settings.keepTempo` | `{}` answers `{"keep":false}` (the default) or `{"keep":true}`; with `keep` (boolean) it saves the choice, and the answer repeats it | `{"keep":true}` or `{"accepted":true,"keep":true}` |
| `settings.usbLevel` | `{}` answers the level of a computer's USB audio on its direct path, `{"level":1}` (the default); with `level` (0 to 1) it saves it, and the answer repeats it | `{"level":1}` or `{"accepted":true,"level":0.5}` |
| `settings.usbOutput` | `{}` answers what goes to a computer over USB: `channel`, the first of the two graph output channels sent (0, the main pair, by default), `channels`, the graph's output channels, and `available`, whether this device sends any; with `channel` (an integer below `channels`) it saves it, and the answer repeats it | `{"channel":0,"channels":2,"available":true}` or `{"accepted":true,"channel":2}` |
| `input.get` | omitted or `{}` | `{"aftertouch":"poly"}` (the default) or `"channel"`, and `"controls"`: the Performance's `input` ([format](performance-format.md)); `controls` is `true` (the default) while assignable controls reach the parts, `false` when they are switched off |
| `input.set` | optional `aftertouch`: `"poly"` (the default: key pressure passed on per note) or `"channel"` (folded into channel pressure, the highest of the channel's keys'); optional `controls`: `true` (the default) or `false` | `{"accepted":true}`. An edit, undone with `edit.undo`, saved with the Performance. `controls` `false` switches every assignable control's input (the panel's knobs, faders, strips and buttons, and the external controllers mapped to them) off at once — an assigned knob or fader plays nothing — while notes, pedals and wheels still play |
| `play.get` | omitted or `{}` | `{"view":null,"labels":{},"pages":[]}`: what the Play screen shows for the Performance (its `play`, [format](performance-format.md)): `view` is `"mixer"`, `"controls"`, `"both"` or `null`, the default (both when the Performance assigns a fader, else the mixer); `labels`, by control (`{"fader:1":"16'"}`), are shown in place of what the control plays; `pages`, in order, are its plugins' pages Play offers too (`{"node":3,"page":"Drawbars"}`, the node by ID) |
| `play.set` | optional `view` (`"mixer"`, `"controls"`, `"both"`, or `null` for the default); optional `control` and `label` together: that control's label, up to 64 bytes with no control characters, empty for the control's own again; at most 256 labels; optional `pages`: the whole list in its order, at most 16, each `{"node","page"}` once, the node by ID or name and of this Performance, the page's name 1 to 64 bytes with no control characters | `{"accepted":true}`; anything else is `-32602`. An edit, undone with `edit.undo`, saved with the Performance; nothing in it changes a sound |
| `notes.send` | `on` (boolean), `key` (0..127), optional `velocity` (0..1), optional `channel` (0..15), optional `input` (a MIDI input's name in `session.status`'s `midiInputs`), optional `part` (a part's ID) | `{"accepted":true}`. With `input` the note enters as that input's, as if it sent it: parts' device selectors and zones apply as for its own notes (an on-screen keyboard playing as a device); without it, the built-in source's (`builtIn` in a part's devices). A note on naming an input not there is `-32602`; a note off for one, an input unplugged while the note was held, reaches every zone, so it is never lost. With `part` the note plays that part only, through its own wires from the Performance's input (its zones and device selectors still apply), and no other part or user wire, harmony or `parts.midiOut` hears it: a groovebox or sequencer app plays a part with no wire edited; a part not in the Performance, or one taking no notes from the input, is `-32602`. Its note off is best sent with the same `part`; one without reaches every part that hears the input. A client whose connection ends lets go of the notes it holds, each in the part it was sent to, and a MIDI input that goes away of the keys and pedals (controllers 64, 66 and 67) it held |
| `notes.controller` | `controller` (0..119), `value` (0..127), optional `channel` (0..15), optional `input` (as for `notes.send`) | `{"accepted":true}`: a MIDI control change into the playing Performance through `notes.send`'s queue and source, as the keys' or that input's own: a sustain pedal (64; 66 sostenuto, 67 soft, 1 modulation, 11 expression and so on), for tests and remote clients. Parts' zones, device selectors and ignored controllers apply as for a device's. Channel mode messages (120 to 127) are refused: `notes.panic` ends notes. A full queue answers `-32005`, as `notes.send` |
| `notes.panic` | `{}` | `{"accepted":true}`: all notes off. Every note played from the keys, MIDI inputs and `notes.send` is released at the next block, every plugin that takes notes is reset (behind a note effect too, so a voice a plugin kept past its release ends), and a Performance still ringing out after a change ends at once ([RFC 0021](rfcs/0021-sounds-performances-and-library.md)) |
| `midi.ignore` | `inputs`: up to 64 MIDI input names, as `session.status` lists them (may be empty) | `{"accepted":true}`: the engine leaves out every message from those inputs, replacing the last list, until it exits; a name not connected now applies when it appears. Beside these, the engine leaves out the ports its controllers say to (`controllers.ignore`, a duplicate port, a Mackie Control port) |
| `controllers.inputs` | omitted or `{}` | `inputs`: each MIDI input the engine has, for Settings ([RFC 0024](rfcs/0024-device-profiles.md#controllers)), by `name` as `session.status` lists it, with `profiles` (the controller profiles that fit it by name, each `{id, name}`, then any chosen for it that do not, as for a renamed port), `automatic` (no choice made: the first that fits plays it), `chosen` (the profiles' ids chosen; empty with `automatic`, or for none), `playing` (the profiles playing it now), `use` (what it is to them: `controls`, played by the engine; `mackie`, Mackie Control, read by the app; `duplicate`, a copy of another port, left out; or empty: none plays it) and `ignored` (`controllers.ignore`). The engine's controller profiles are the built-in ones and those given to it with `--controller FILE`. `-32005` from an engine without them |
| `controllers.choose` | `input` (a MIDI input's name, connected or not), and `profiles` (up to 16 ids; empty for none; several for identical controllers told apart by MIDI channel) or `automatic: true` | As `controllers.inputs`, after it. Each id must be one of the engine's profiles, else `-32602`. Kept per port name in the data folder (`controllers.json`) and played at once: which input is which profile's port, and the joined profiles' groups after those `controllers.set` gives. A change reaches `status` subscribers as `midiPortList` |
| `controllers.ignore` | `input` (a MIDI input's name, connected or not), `ignored` | As `controllers.inputs`, after it: every message from the input is left out, or no longer. Kept as `controllers.choose` is |
| `controllers.sceneSelect` | `{}` answers the choice; with `control` (a physical control's identity as `assignments.get` writes it, such as `fader:8`, or empty for none, the default) it saves it | `{"control":"fader:8"}`, or `{"accepted":true,"control":"fader:8"}`: the control that selects scenes by value, as a `scene` assignment with `id` 0 does, in every Performance that has scenes. System-wide, saved in the engine's config: no edit, and nothing in the Performance. A Performance's own assignment of the control plays instead; it plays instead of a Sound's own and of the defaults (`assignments.controls` gives it the layer `system`). In a Performance with no scenes the control keeps its default. A `button:N` or `footswitch:N`, which has no position, or anything that is no physical control is refused (`-32003`); a relative encoder is accepted and plays nothing |
| `controllers.resetShift` | `{}` | `{"accepted":true}`: resets `octaveShift` to 0 and `transposeShift` to 0, clears the LED lamps and pushes a `controllers` notification. Loading a Performance resets both automatically |
| `controllers.set` | `groups`: up to 64 control groups (below), the device's; `ports`: up to 64 `{input, device, port}`, each MIDI input (by name, as `session.status` lists it) that is bound to a group of them (`device` its profile's id, `port` from 1) | `{"accepted":true}`: replaces the last set. The engine joins the connected controllers' groups after these itself (`controllers.choose`) and binds their ports beside these. It maps every message from a bound input through RFC 0011's [controller-mapping service](rfcs/0011-performance-ui-and-editors.md#instant-controls) on its MIDI input thread; a name not connected now applies when it appears. Not saved: the app sends it again when the engine restarts |
| `controllers.view` | optional `part` (the part the knobs follow; 0 the Performance's controls), `lists` (true: the screen shows lists, so a control the device's [panel map](panel-map.schema.json) makes a list's navigation (`navigate`) navigates and plays nothing; false: it plays what it is assigned, and navigates only if that is nothing), `screen` (the editor page shown: `name` and `params`, assignment targets as `assignments.get` writes them, a range's low end carrying its high end's parameter id as `high`, so a screen knob on either end stops at the other (an id that is no parameter of the node, or the low end's own, makes no range); empty `params`: Play's knob row) and `positions` (up to 64 `{group, position}`: a group's page, row or mode, by its place in `groups`) | `{"accepted":true}`: what the screen shows, which the controls follow; groups not listed keep their positions |
| `controllers.get` | omitted or `{}` | `part` and `lists` (as `controllers.view` last set them, for a client that connects to an engine already playing to show rather than overwrite), `positions` (each group's page, row or mode, in `groups` order), `touched` (the control moved last, `knob:3`, or `cc:1:74` for one no profile describes, whether or not it plays anything; empty: none yet) `touches` (how many moves so far, so each shows, for learn; both count a move of a control that has not picked its target up yet, #897) and `navigation`: what the panel did to lists, whatever the device, as totals since the engine started by key (`move` and `move:N`: the steps summed, negative toward the start; `step` and `step:N` the same for a screen's own previous and next, the FANTOM's DEC and INC (the Setlist's banks; a client without its own takes them as `move`); `confirm`, `confirm:N`, `cancel` and `cancel:N`: presses; `release`: a control whose press was a `confirm` let go, so a client can tell a hold from a press; `apps`: presses of a button that opens the app switcher (the FANTOM's MENU); `library`: presses of a button that goes to the Library, or from it back to the Performance (#275); `tempo`: presses of the panel's TEMPO button, with `tempoAt`, no total but when the last press was in milliseconds since the engine started, so a client times taps by the panel and not by when it heard of them; `reload`: presses of WRITE while SHIFT is held, for a client to reload the Performance (`performance.reload`), asking first when it has unsaved edits; `number:N` and `bank`: presses of the numbered button `N`, from 1, and of the one that makes the next number a bank's, with which the UI calls up a Performance of the open setlist (#21); otherwise `N` is a list pane counted from the left, none: the pane last touched), so a client takes the difference from the last it read and misses nothing between reads; and `waiting` (#545): each target an absolute control (a slider, knob or wheel) plays now that the control has not picked up, `{control, kind, node, param, id, position}` (`kind`, `node`, `param`, `id` and a send's `bus` as `assignments.get` writes a target; `position` where the control was last put, 0 to 1 across the target's range), for a screen to show a hollow handle there beside the value until they meet. A control never moved since the engine started, one in a group that jumps, one that would catch at its next move (within 1/127 of the value) and one that caught the value nothing else has moved since are not listed; with `input.controls` off, nothing is; and `octaveShift` (the keyboard's octave shift in semitones, multiples of 12, clamped to ±36) and `transposeShift` (the fine transpose shift in semitones, clamped to ±12) |

A control group in `controllers.set` (RFC 0024's [control groups](rfcs/0024-device-profiles.md#control-groups), as
the app resolves them from profiles): `role` (`notes`, `screen`, `assign`, `fixed`), `kind`, `count`,
optional `rows` (`{name, bank}`, bank one of `assign`, `filter`, `ampEG`, `eq`, `levels`, `effects`),
`modes`, `functions`, `scenes`, `paged`, `switches`, `panic` (buttons playing Panic until something is assigned; a profile's `target: panic`), and `midi` for a controller's: `device` (its
profile's id), `port`, `channel`, `channels` (one per control), `message` (`cc`, `note`,
`pitchBend`, `pressure`), `numbers` (a CC or note per control, or per control per row),
`encodings` (one per control: `absolute`, `twosComplement`, `binaryOffset`, `signMagnitude` or
`steps`), `steps` (one `[increment, decrement]` per control), `latch` and `feedback`.

`graph.add` accepts a CLAP module or, in an LV2-enabled engine, a `.lv2` bundle directory.
For LV2, `pluginId` is the plugin URI and is required when the bundle has multiple plugins.
Numeric LV2 parameter IDs are control-port indices.
Unsupported required features/ports fail loading with a descriptive error. See
[LV2 hosting](../core/lv2-host/README.md) for limits.

Node addresses accept a name or an unsigned 32-bit numeric ID. Parameter IDs are unsigned
32-bit numbers. All controls use finite double values. Note channel defaults to 0;
velocity defaults to 1 for note-on and 0 for note-off. A note-on with zero velocity becomes
a note-off. UI notes enter at the next block boundary. Physical
MIDI, including pressure, keeps its separate sample-timed route.

Parameter lists contain 1..128 distinct addresses. All addresses, writable flags and values
are validated before any change is submitted. Plugin ranges clamp values and stepped
parameters truncate fractional values, matching the host. Acceptance means retained by the
session, not yet rendered. `params.get` reports the latest retained value when one is
pending, otherwise the host's cached value.

The session coalesces consecutive values for each parameter until `Session::service()`.
The host calls this on the control thread, about every 5 ms in the desktop app, independently
of UI repainting. Each tick submits at most one value per parameter. Accepted values and
gesture boundaries that a plugin queue refuses remain pending for later ticks. A failed
parameter enqueue does not trigger the host's emergency note reset.

`params.gesture` appends begin/end commands. Values never coalesce across a gesture boundary;
the final value precedes its end. Clients are responsible for pairing gestures; they are
not yet associated with per-client ownership or undo transactions. The desktop's parameter
sliders send these boundaries. Screen edits and single parameter writes do not require a
gesture. Delivery assumes the host keeps servicing/rendering a functioning plugin. Removing
a node cancels its pending commands; a parameter removed or made read-only by a plugin
rescan cancels its pending commands and requests client resynchronization.

The session retains at most 4,096 commands (values and gesture boundaries), shared across
parameters. Replacing an already pending tail value consumes no additional slot. If the
store fills partway through `params.set`, error `-32005` includes
`data: {"accepted":N,"index":N}`. The first N entries were accepted; the entry at zero-based
index N and all subsequent entries were not submitted. Accepted entries are not rolled
back. Retry unaccepted entries after control ticks drain the store. `params.gesture` also
returns `-32005` if its boundary cannot be retained. Use requests to detect refusal.
`notes.send` retains its separate bounded queue and emergency release policy.

## Graph edits

Graph operations stage changes on the single control thread; they share one staging area
across clients. `graph.get` describes that staging area, not the currently rendered plan.
`revision` counts successful commits, and `staged` indicates edits since the last commit.
Even an unchanged commit produces a new revision, except one that only commits a live
level, pan or master move (`parts.level`, `parts.pan`, `master.set`): it compiles no plan and
keeps the revision, the move having reached clients as `controls.changed` (a live mute is a new
revision). A successful commit publishes a complete
plan for the audio thread to adopt at a block boundary; it does not wait for adoption.

`graph.add` loads a native CLAP plugin in the engine process. Its optional name must be unique
when nonempty; unnamed nodes use their numeric IDs. With sharing asked for (`OSCAIRN_SHARING=memory`;
by default not, [below](#parts-sharing-one-instance)), a plugin that can share its instance between
parts (the Basic Synth), where this Performance plays one with room, is not loaded again: the new
node plays a new sound of that instance, as `instruments.share` makes one
([below](#parts-sharing-one-instance)); `graph.get` lists it `shared`. The node starts from its
engine's init Sound: state, parameters, sound and samples ([which Sound that is](plugin-porting.md#the-init-sound)).
Where that Sound does not load, the plugin starts as it does by itself and `notice` says why; one
the device has no memory for refuses the request, as any load does. IDs are not reused. Audio ports include
IDs, names, channel counts and flags; note ports are currently represented by counts, matching
the graph's whole-node routing. The `input` endpoint accepts external notes and `output`
collects audio. Connections use node names or numeric IDs; the endpoints use the numeric
IDs returned by `graph.get`.

A cycle fails with `-32003`, leaves the live plan/revision unchanged and retains the staged
edits for correction. Disconnect the offending edge and commit again. There is no rollback
method or per-client edit isolation yet. Removing a node prunes its wires and mappings (with
`userWires: "reconnect"`, its user sources are first wired to its user destinations), takes it
out of any part's chain, forgets its name and cancels pending controls. The active plan keeps its plugin alive until
a later successful commit takes effect; its main-thread callbacks continue to be serviced
until the last audio plan using it retires. Parameter changes are independent of graph staging.

## Parts and wires

The graph's audio routes and note connections are compiled from wires
([RFC 0011](rfcs/0011-performance-ui-and-editors.md#step-1-status)). `graph.get` lists them
under `wires`: each has an `id`, `kind`, `owner` (`part` with its `part` ID, or `user`), `from`
and `to` node IDs, audio `fromPort`/`toPort`, explicit `channels` pairs or none, the source's
Mix `level`, `pan`, `mute` and `solo`, and whether it is `connected`. A part's wire its
faders move live lists those parts in `faders` (its own, then the empty buses it passes; none
otherwise): its `level` is then `fixed` times their levels, its `mute` `fixedMute` or any of them muted, and a fader wire's `pan` its part's
plus `share`, clamped, so a client given their levels and pans by `controls.changed` keeps the
wires' up to date without reading the graph. `connections` still
report the compiled per-channel routes.

- `graph.connect` and `graph.disconnect` make and remove user wires; `wires.connect` makes
  one between two ports with the channel rules (equal counts one to one, mono to stereo
  copied with pan, stereo to mono summed at −3 dB) or explicit `[from, to]` channel pairs,
  refusing other widths without pairs (`-32003`).
- The wires into one input port form its Mix: `wires.mix` sets a source's level, pan (for a
  stereo destination), mute and solo. Solo silences the unsoloed sources; mute silences a
  source even when soloed.
- `parts` lists each part's `id`, `name`, `input`, `chain` of node IDs and `output` port.
  The part methods rebuild only that part's own wires: input into the first node, node to
  node along main ports and notes, last node to the output. User wires are never changed
  by them.
- **Shared buses** are parts with input kind `bus`: fed by other parts, with their own chain
  and output. A part plays through one bus (`bus`, else its `output` port) and sends copies
  to any (`sends`, each with a `level`); its send wires carry `send`, the bus's ID. Setting a
  send wire's Mix level sets the send's. A part's `level` and `mute` are its fader: they set
  its wire to where it plays (`fader: true`) and scale its sends, which are post-fader. A wire
  through a bus with no box also carries that bus's level, pan and mute: `wires.mix` on it moves
  the part's level and pan by what was asked of the wire, and its mute only when the wire's own
  changes, so the bus keeps its share. Two ways from a part to one place (an empty bus's output,
  and its send to another empty bus that plays there too) are one wire at their summed level. Edits that would loop a bus into itself are refused;
  removing a bus returns its parts to the main output and ends their sends to it.
- **Zones** decide which notes a note wire passes and how they change: each is
  `{"keys":[low,high],"velocities":[low,high],"channels":mask,"transpose":n,"curve":x,"fixedVelocity":v}`
  (velocities 0..1; the channel mask has a bit per MIDI channel; velocity out = in^curve,
  or `fixedVelocity` above 0). Every field is optional in requests, defaulting to all keys,
  velocities and channels, no transpose, curve 1 and no fixed velocity. A note passes if any
  zone accepts it, and each accepting zone plays its own copy, so two zones layer. Up to
  eight per wire; a part's input `zones` apply to its wire into the first node. Held notes
  keep their releases when zones change. `ports`, a mask of the note ports of the plugin the notes come from, picks among
  them (0 or left out, as `graph.get` leaves it: every port); once a zone of a wire names ports, what the wire passes plays on the
  first note port of the plugin it goes to.
- <a id="groups-and-boxes-between-parts"></a>**Groups, and boxes between parts** ([RFC 0011 step 7](rfcs/0011-performance-ui-and-editors.md#step-7-status)).
  A part's `groups` (absent when it has none) are neighboring entries of one of its chains that a view
  shows as one box: `id`, `name`, `entries` (as in `chain`) and `knobs`, the IDs of the part's controls the
  group shows as its own. A group is layout: every plugin in it plays, is wired and is addressed as without it.
  It follows its chain: a box put between two of its boxes joins it, one moved past its ends or out of the
  part leaves it, and it ends with its last box or by `parts.ungroup`. Groups do not overlap or nest, except
  through a split: a lane's boxes may be a group while the split is in another. `controls.remove` takes a knob off.
  `parts.moveTo`, `parts.copyTo` and `parts.share` are each one edit, committed with what else is
  staged, undone with one `edit.undo`, and refused whole. In the part they arrive in, effects go to the end
  of its own chain, an instrument before the first box that takes sound, and MIDI effects to the
  start. Moved, a box keeps its settings, its user wires and what scenes hold of it; the part's controls
  whose every target is on what moves go with it (with the part's own physical-control assignments to them),
  and its others let go of it. Copied, each copy is a plugin instance of its own with the settings, user wires
  and scene values, and a group's knobs are copied too; a plugin sharing an engine
  ([below](#parts-sharing-one-instance)) is refused, as the part's Sound is how to copy it. A group with a
  split in it stays in its part.
- **Splits** ([RFC 0011 step 3](rfcs/0011-performance-ui-and-editors.md#step-3-status))
  divide a part's notes and sound into lanes that join again. A part's `chain` lists node
  IDs and `{"split":id}` entries; its `splits` give each split's `id`, `kind`, `splitter`
  and `joiner` nodes (0 for none) and `lanes`, each with its own `chain`, `zones`, `level`,
  `pan`, `mute` and `solo`, and `port` (0 but for a `ports` split's lanes). Every lane gets the notes, through its zones (after the part's
  own). A `ports` split ([RFC 0011](rfcs/0011-performance-ui-and-editors.md#split-and-join)'s
  lane per output port) has as its `splitter` a plugin with several audio outputs, given in no
  part (an instrument whose elements go to insertion A, insertion B or past both): it takes the
  part's notes and sound as a box in the chain would, `parts.addSplit` gives it a lane for each
  output port, each lane starting at the port its `port` names (a port's stable ID), and the
  lanes sum into what follows; removing a lane leaves its port untaken (the plugin is told:
  [plugin porting](plugin-porting.md#several-output-ports)), it keeps at least one lane, and
  `parts.removeSplit` puts the plugin back in the chain. With `copy`, every lane gets a copy of the sound; the others divide it with an
  Oscairn Split node (`org.oscairn.split`, added first and given as `splitter`), lane k
  taking its output k: `leftRight` and `midSide` have two lanes, joined again by an Oscairn
  Join node (`org.oscairn.join`, the `joiner`), and `bands` two to four, the band count
  following `parts.addLane` and `parts.removeLane`, with crossovers as the Split node's
  parameters. The split sets its nodes' modes, keeps them out of chains, refuses to remove
  them alone (`graph.remove`), and removes them with itself. The lanes' ends sum into
  whatever follows the split (or the Join node), or where the part plays, at the lane's
  level and pan. Solo silences the split's other lanes. A lane's chain may hold another
  split. Wires joining from a lane carry its `split` and `lane`, and take their Mix from it:
  `wires.mix` refuses them. A bus may split too: a send or a part playing through it enters
  each lane of a copy split at the lane's Mix, and those wires carry the bus's `split` and
  `lane`; with the other kinds it enters the Split node.
- **Undo** (`edit.*`): edits to parts, wires, splits, Mix settings, scenes, controls and pads,
  nodes added, removed or replaced, parameter mappings, and parameter values set with
  `params.set` can be undone and redone, up to 100 steps. Everything up to a `graph.commit`
  is one step, as is a change that needs no commit (taken as a step when `edit.history`
  or `edit.undo` is asked, or at the next control tick, whichever comes first, so
  `edit.history` always names the latest edit), and so are the values of one `params.set` and a part made by `parts.fromSound`; repeated changes to the same thing within
  1.5 seconds (a fader drag, a knob turn) are one step. Undo changes only what the step
  changed, so a scene switched since keeps its levels. A removed plugin is held by the
  history and comes back with its state and prepared sounds; the history holds at most 8 such
  plugins (each a worker process where plugins run in workers), the oldest steps going first. Playing is not an edit:
  notes, transport, `scenes.select`, `controls.set`, sound selection and preparation.
  Opening a Performance starts a new history.
- **Devices** ([RFC 0012](rfcs/0012-sync-external-midi-and-multi-device.md#choosing-devices-selectors))
  choose which MIDI inputs play a part, whatever channel they send on. A part's input
  `devices` is a list of rules, `{"kind","port","pattern","match"}`; a note or message
  plays the part if any rule matches the input it came from, and an empty list (the
  default) takes every input. Kinds: `builtIn` (the panel, its keys and pads, and notes
  sent over this protocol), `external`, `all`, `port` (DIN or TRS port number `port`),
  `usb`, `usbNamed` (a USB device whose name matches `pattern`), `network` (every
  network session, or those matching `pattern`) and `app` (every app's MIDI source,
  `apps.registerSource`, or those matching `pattern`). `match` is `equals`, `contains` (the
  default) or `regex` (ECMAScript); names match ignoring case. Up to 16 rules; an invalid
  pattern is refused. The server resolves rules against `session.status`'s `midiInputs`
  whenever that list changes, applying the result at once unless edits are staged. A
  part whose rules match no input is silent. Each MIDI input has a `source` number (1–63;
  0 is built in), a `name`, a `kind` (`builtIn`, `port`, `usb`, `network` or `app`) and its
  `port` number. The desktop app reports every input as `usb`; ports and network
  sessions need the device's own input table. On Linux an input's name is its ALSA
  sequencer port's; on a kernel without the sequencer the engine reads ALSA raw MIDI
  devices instead and names each input subdevice as the sequencer would name its port, so
  a name, and every choice kept by name, is the same either way. An input keeps its
  `source` while the engine runs, by the sequencer's `client-port` address or the raw
  device's `hw:CARD,DEVICE,SUBDEVICE`. A device profile's `keyboard` (the FANTOM-0's keys,
  [RFC 0024](rfcs/0024-device-profiles.md#what-a-profile-holds)) adds inputs of its own after
  the devices': `FANTOM keys`, and `FANTOM MIDI 0x81`, `0xA1`, `0xB2`, `0xC8` and `0xD8` for MIDI
  from the instrument's MIDI ports over the same link, listed whether or not anything arrives.
- **MIDI out** ([RFC 0012](rfcs/0012-sync-external-midi-and-multi-device.md#step-1-status)):
  a part's `midiOut` sends its MIDI to hardware outputs as well as to its instruments. Its
  `devices` are rules as above, matched against `session.status`'s `midiOutputs` (numbered
  from 1, apart from the inputs) and resolved again whenever that list changes; an empty
  list, the default, sends nothing. `channel` 1–16 puts every message on that channel; 0
  keeps each one's own. What goes is what the part's instruments are played with: its
  notes through its zones and the controllers that reach them, or a sequencer's or MIDI
  effect's notes when one plays them; a part with no instrument sends what leaves its
  chain (with an empty chain, its own input). Each message leaves at its sample, timed to
  sound with the audio it was rendered beside. Removing the output, or a plugin, sends
  note offs for the notes it held there. `graph.get` shows each part's `midiOut`.
- **Key** ([RFC 0033](rfcs/0033-script-block.md#the-parts-scale-and-chord)): `graph.get`
  shows each part's own `key`, or null where it follows the Performance's (`harmony.get`).
- A wire a plugin replacement could not map stays with `connected: false`; port 4294967294
  is a main port awaiting one, 4294967295 none.

All of these stage edits like the other graph methods; `graph.commit` publishes them.

**Controls** form RFC 0011's control tree: `graph.get` lists them (`controls`, each with
its `value`, `targets` and `source`: `{node, lane}`, or `null`). Several controls on one parameter, part level, mute or send level add up
([RFC 0011's summing rule](rfcs/0011-performance-ui-and-editors.md#the-control-tree)): each
target adds an offset to the destination's `base`, the same on all its targets (a relative
target its point in its range less a half, an absolute one its point less the base), clamped
to the range; `base` is the host's and is ignored in `controls.targets`. An editor sets either
end of a target to its destination's present value with no call of its own: from `graph.get`
and `params.get` it works out the point that gives that value with the other targets where
they are (RFC 0011's "either end to the present value"), and sends it in `controls.targets`, over any control. Setting a control sets its
targets as parameter events, part faders or send levels (a send's live gain, ramped as a fader's, where it has one); a control target is set in turn, the one moved last
setting it. A control with a `source` is also driven by that plugin lane ([RFC 0002](rfcs/0002-param-target.md)),
in the audio thread at the lane's samples: a SET event's value becomes the control's, a
MODULATE event's amount is added to its value. Its absolute parameter targets are set; its
relative ones get CLAP parameter modulation on top of the parameter's value, which stays as it
is. A lane reaches the parameters, part levels, mutes and send levels under the control: a level, mute or send
ramps from the lane's sample over 3 ms, whatever the block. It moves a morph too, at its sample: whatever the two
scenes hold differently, of the kinds the second scene applies and along its curve. Those are the parts' levels, mutes,
pans and sends and the master, by their live gains, the plugins' parameters (a stepped one switches halfway) and the
controls the scenes hold, with what they drive. What both scenes hold alike is left as it is. A morph's plugins and wires on or
off, solos, zones, split lanes' and user wires' levels, tempo and `mappings` follow only the knob, as do a level above 1,
a parameter of a plugin the lane's plugin hears, and what is past 1,024 targets for one lane. A scene stored or edited is what
the lane morphs to from the next block, or from the next commit while edits wait for one. The parts' own
values stay (`graph.get`), the last of the lane and the fader to move is heard, and the part's own level comes back when
the lane stops driving. `parts.meters` shows what a lane lets through, at the empty buses on the way too. A level whose lane comes from a plugin that hears that part, and one that has no live gain
(RFC 0011's instant controls), follow only the knob. Whatever drives a control, a relative target on a parameter that takes modulation
(`CLAP_PARAM_IS_MODULATABLE`) is CLAP parameter modulation, never the parameter's value: left
out of the summing rule's stored value, the value `params.get` reads and the saved Performance.
Several on one parameter add up into one amount. On a parameter that does not take modulation,
and on part levels and mutes, a relative target moves the value by the summing rule. Assignments
that would loop are refused. Scenes store control values (`controls` in each scene).

**Two versions of a sound** (a morph, `controls.addMorph`): the part's control holds every parameter the two versions
differ in with both values, for any plugin, with nothing asked of it. In `graph.get` such a control has `morph`, the number of those parameters, and no
targets; `controls.targets` is refused on it, and everything else that sets, names, drives, stores or removes a control
works. At 0 the sound is A, at 1 B, between them every continuous parameter lies between its two values and a stepped one
switches at half way. A parameter that is not automatable (`CLAP_PARAM_IS_AUTOMATABLE`) or is read-only is shared by both, as is all that is no
parameter (samples, a plugin's own state). An edit goes to the version heard: at 0 to A, at 1 to B, and between them to both,
by the same amount (a stepped parameter's to the side heard). Loading a preset or another plugin makes both versions what was
loaded; the same plugin in another build keeps them. A parameter the morph moves glides there over 10 ms on the audio thread, unless a plugin's lane drives the control, which
moves it at the lane's samples. A scene that holds the control's value sets those parameters through it, not from the values it
stored. Limits: 1024 parameters may differ, and an edit of one more goes to both; of more than 256
parameters gliding at once the rest jump; a preset chosen in a plugin's own window, with no gestures around its changes, moves both versions.

**A part's three states** (RFC 0011): `parts.level`'s `mute` silences where it plays and its sends, and notes still reach its plugins (unmuted mid-note, a held note is heard); `wires.enable` on the part's note input wires (`graph.get` `wires`, `owner` `part`, `kind` `notes`, `from` the graph input, 4294967294) is its input off: no new notes, held ones end normally; `graph.enable` on its plugin is the plugin disabled: held notes play on until released, the tail rings out (`ringing`), then it is not run, and `budget.estimate` (of the open Performance) leaves its CPU out (its memory stays counted: it is still loaded; switching it on again restores its state with no reload). All three are stored by scenes (`mutes`, `enabled`) and `wires.enable` and `graph.enable` are edits, committed as any.

**Scenes** are states of the Performance for sections of a song (RFC 0011's full model).
`graph.get` lists them (`scenes`), `sceneUntouched` (the parameters scenes never touch),
`sceneUntouchedParts` (the per-part mix controls scenes never touch) and
`scene` (the one last selected or stored, or 0). A scene holds its `scope` (the kinds selecting
it applies) and, as stored: `off`, the plugins switched off, and `offWires`, the wires; `parts`,
each part's `level`, `pan`, `mute`, `solo`, `sends` and its splits' `lanes` Mix rows, and `zones` (its input zones, as `parts.input` takes them; present only once the scene has stored them); `wires`,
user wires' Mix rows; `values` for every parameter scenes touch; and `controls`, each control's
value. Wires are named by what they join (`kind`, `part` (0 for a user wire), `from`, `to`,
`fromPort`, `toPort`, `send`, `split`, `lane`, `fader`), as a part's wires are rebuilt under new
IDs. Which control mappings are off in a scene is on each target (`offIn`, scene IDs): the
mappings off in the scene last selected that applies mappings are skipped. Kinds: `enabled`
(plugins and wires on or off), `mutes` (parts' mute and solo), `mix` (the rest of the parts' and
lanes' faders, sends and user wires' Mix rows), `parameters` (plugin parameters and controls'
values), `mappings`, `zones` (the parts' input zones: key and velocity range, channels, transpose; recalling sets them as `parts.input` would, so notes already held go on sounding and release normally, and a part with no `zones` in the scene is left alone). A scene may also carry a `tempo` (with `tempoLength` and `tempoCurve`): recalling it sets the tempo, instant or as a ramp, as `scenes.tempo` says (a morph between two scenes switches it halfway). Selecting a scene switches plugins off seamlessly (held notes and tails
ring out), changes route gains and sends only the parameter values that differ, so held notes
and tails go on.

Each scene also has a transition (`glide`, `curve`, `launch`). With a glide, levels, pans,
sends, Mix rows, control values and smooth parameters move there over that many milliseconds
along the curve (`ease` eases in and out; `equal-power` moves levels by their power, so a fade
does not dip); what cannot glide (plugins and wires on or off, solos, stepped parameters)
changes at the start; a part, lane or user wire muted on one side fades from or to silence.
Moving a part's fader while it glides stops the glide there. With `launch` `beat` or `bar`,
selecting it while the transport plays waits for the next beat or bar (4 beats), checked at the
engine's service tick (about 5 ms). A control target of kind `morph` moves between two scenes by
hand: the state at the control's value, what cannot glide switching at half way.

## Notifications

Create one `JsonRpc` adapter per client, sharing the same `Session`. The host polls each
adapter's `notifications(session, now)` (`now` in nanoseconds) on the control thread with a monotonic timestamp;
the returned strings are complete JSON-RPC notifications. No subscription means no messages.
Subscriptions begin at the current change sequence, without replaying earlier history;
request initial parameter/graph snapshots explicitly. Transport and status send their current state on
the first poll. Re-subscribing does not discard already unread changes.

- `params.changed`: `params.changes` contains `sequence`, `node`, `param`, `kind` (`value`,
  `begin`, `end`), `source` (`control` or `plugin`), and `value` for value changes. Every
  accepted control value is recorded, including a client's own writes. Plugin-emitted
  parameter/gesture events and cached values changed by rescans are also recorded, as the
  plugin's: values read again with no event (a values rescan, a preset, a sound selected on a
  shared instance, a restarted worker's values) and a value the plugin's host stepped or clamped
  from the one set. The engine does not poll every value: it compares a plugin's values when its
  host says they were read again, at the next service tick (a plugin in a worker, with the
  worker's next service: within 20 ms on a device, 100 ms once it had nothing to say for half a
  second), always for a host that cannot say (LV2, a prepared instrument's pool), and after its
  output events were dropped (with `session.resync`).
- Default parameter notifications are sent at most 60 times per second per client. Within
  each interval the latest value per parameter is retained, preserving gesture boundaries.
  Several gestures in one interval can therefore include several final values. `allChanges:
  true` on a parameter subscription returns every retained change without throttling or
  coalescing. This is a control observation stream, not a sample-timestamped automation file.
- `transport` carries the `transport.get` shape when it changes, at most 60 times per second.
- `controllers` carries the `controllers.get` shape when it changes (a control moved, a
  row button, a page), at most 60 times per second.
- `controls.changed` carries the values controls and faders play, only those that changed
  since the last one: `controls` (each `{control, value}`), `parts` (each `{part, level,
  mute, pan}`) and, when it changed, `master` (`{level, pan}`); everything on the first after
  subscribing. At most 60 times per second, the interval counted from the last one sent, so
  a move after a pause goes out at the next poll. A part's level or pan or the master moved
  live ([RFC 0011](rfcs/0011-performance-ui-and-editors.md#instant-controls): `parts.level`,
  `parts.pan`, `master.set`, a control, a controller or a scene's glide) reaches clients only
  this way: it is no
  `graph.changed`, so a client keeping values up to date needs this topic, and reads no graph
  for a move. A mute changed live is a `graph.changed` as well (the views' wires show it).
- `status` carries the `session.status` shape when it changes, at most 4 times per second. Its followers
  also hear `performance.loading` as a Performance opens ([Long requests](#long-requests)).
  `cpuLoad` is the device callback load as a fraction (1 means the entire block budget),
  not whole-machine CPU usage. `deadlineMisses` sums plugin deadline misses for nodes
  currently in the staging graph; it is not an audio-device underrun counter and may
  decrease when nodes are removed. It mixes three things: a plugin's own block taking longer
  than the block's period (measured where it runs), and, for a plugin in a worker, its blocks
  past the worker's allowance, which `lateBlocks` and `silentBlocks` count apart (RFC 0045).
  `silentBlocks` are the blocks the engine silenced because the worker had not finished them
  within its allowance (or was still busy with an earlier one): the dropouts heard.
  `lateBlocks` were found finished only after the allowance and played all the same: the
  engine's own thread woke late, which is heard only if the device underruns too. A block
  can count both as a plugin's own overrun and as silent. `audioUnderruns` is that counter: the audio device's
  underruns and overruns since it last started, as the platform reports them (ALSA's xruns on
  Linux, through cpal's xrun errors; none from Core Audio); where a device reports none, the callbacks that arrived more than one
  buffer late. It is 0 without device I/O. Without device I/O, names are empty and the session
  reports its configured sample rate and maximum block size. `graphEventDrops` counts
  destination events discarded by graph merge or note-ownership overflow. If a destination
  exceeds its 512-note budget (its block's beat and harmony events have their own room), the
  graph discards that destination's entire burst and
  requests format-specific panic/reset, including sustain recovery. This can cut voices
  from other sources on that destination, but prevents a lost note-off leaving stuck notes.
  `midiEventDrops` counts physical MIDI FIFO rejections and note/pressure events discarded
  during recovery from FIFO or 128-event callback-buffer overflow. Recovery discards the
  burst and panics graph-input destinations. The next block accepts new notes normally.
- `graph.changed` carries the latest committed `revision`. Several unseen commits can be
  represented by one notification; fetch `graph.get` to inspect the staging area.
- `session.resync` with `topic: "params.changed"` signals a gap: the bounded 4,096-entry
  history wrapped, plugin control output overflowed, or pending commands were invalidated
  by a rescan. Refresh graph/parameter snapshots. `allChanges` cannot promise lossless
  recording if the client falls behind; gaps are explicit.
- `LocalClient` keeps at most 128 unread notifications. When a busy client fills
  that queue, it discards its queued notifications and inserts a local `session.resync` with
  `topic: "all"` instead of disconnecting; replies are never discarded. A client
  then rereads the graph, parameters, transport and status.
- `LocalClient::send` writes a request without waiting for its reply; `wait` takes that
  reply later, and `call` is the two together. The server answers a client's requests in
  order, so a request sent later is never applied before one sent earlier. A reply nobody
  waits for comes out of `take_notifications` among the notifications, in the order it
  arrived, and counts only against the byte bound.

Each client's cursor is independent; reading one client's notifications never consumes
another's. A stopped/slow client cannot grow the history indefinitely. Subscriptions may
be changed or removed at any time.

`transport.set` validates all fields before storing them. They are independent atomic
controls, not an atomic transaction with the audio thread. `transport.get` returns the
last rendered block's playing/tempo/beat plus the requested clock source. Its fields are
individual telemetry readings, not a coherent snapshot. Commands become visible in
rendered telemetry after processing; internal play/tempo commands are retained while
following MIDI clock and take effect when switching back to internal clock. A `ramp` glides
the tempo from what it is now to `tempo` over `seconds` or `beats` along `curve` (linear in
BPM, exponential in BPM, or an S-curve); the transport moves it sample by sample and a plugin
reads the change per sample in the CLAP transport's `tempo_inc`, so arpeggiators, delays and
sequencers follow the ramp. A ramp only runs on the internal clock; with `"midi"` as the
source the incoming clock wins and a ramp is off: its `tempo` is retained like any and applies at
once when switching back. An instant `tempo` ends any ramp, and one cut short (a Performance
switch, a clock source or sample rate change) lands on its target.

`settings.keepTempo` (`{}`) answers `{"keep":false}` or `{"keep":true}`; with `keep` (boolean)
it saves the choice in the engine's config. With it on, switching Performances keeps the
current tempo instead of taking the incoming Performance's `transport.tempo`; a Performance's
own tempo is the default when it is off.

`settings.usbLevel` (`{}`) answers `{"level":1}`; with `level` (a number from 0 to 1, a gain,
else -32602) it saves it in the engine's config. It is the level of a computer's USB audio
(`--usb-audio`) on its direct path to the main outputs, which no Performance switch, scene or
mixer change touches; a Performance that routes the USB input takes its own level from its
routing. A change takes 5 ms from silence to whole, less for less. A device that takes no USB
audio keeps the level and plays nothing.

`settings.usbOutput` (`{}`) answers `{"channel":0,"channels":2,"available":false}`; with
`channel` (an integer below `channels`, else -32602) it saves it in the engine's config. On a
product that is a USB audio device to a computer (`--usb-audio-out`, a profile's
`audio.usbOutput`), the graph's output channels `channel` and the one after it go to the computer
as a stereo input: what the Performance plays, without the computer's own sound on its direct
path (which would echo). 0 is the main pair, another channel another pair of the outputs, as
the recorder's output tap takes them; a last channel by itself goes to both sides. A channel the graph lacks
(another device's saved choice) sends the main pair. `available` is false where the engine sends
nothing over USB; the choice is kept there all the same.

**Clock in**: with `clockSource` `"midi"` the transport follows the MIDI clock, Start, Stop,
Continue and Song Position of the MIDI inputs, but for those ignored (`midi.ignore`, and a
controller's other port that sends the same). Start and Continue play from the next clock, so
`playing` is false until it comes, and `beat` is then where Song Position put it. Stop also ends
what note effects hold, as `playing` `false` does. The tempo is the last beat's, 1 to 1000 BPM.
Every input not ignored is followed: two devices that both send clock are heard as one, too fast.

**Clock out** ([RFC 0012](rfcs/0012-sync-external-midi-and-multi-device.md#step-2-status)):
`clockOutputs` chooses MIDI outputs by device rules, matched against `session.status`'s
`midiOutputs` and resolved again as outputs come and go. While the transport plays, they get
MIDI clock, 24 a beat, each at its sample; Start when it starts from the top, else Song
Position and Continue; Stop when it stops; a jump while playing is Stop, Song Position and
Continue. Song Position counts sixteenths, so between two of them it names the next, and
Continue is sent just before that sixteenth's clock. Nothing is sent while stopped. Clock
follows the transport, internal or external.
The outputs are the device's cabling: not saved with a Performance.

Example:

```json
{"jsonrpc":"2.0","id":7,"method":"params.set","params":{"values":[{"node":"synth","param":3,"value":0.7}]}}
```

```json
{"jsonrpc":"2.0","id":7,"result":{"values":[{"node":1,"param":3,"value":0.7}]}}
```

## Errors and limits

| Code | Meaning |
| --- | --- |
| -32700 | Invalid JSON or UTF-8 |
| -32600 | Invalid request envelope, scalar batch member or empty batch |
| -32601 | Method not implemented |
| -32602 | Invalid method parameters, including read-only values |
| -32603 | Unexpected control/encoding failure |
| -32001 | Unknown node |
| -32002 | Unknown parameter |
| -32003 | Invalid graph change, including a cycle |
| -32004 | Plugin failed to load |
| -32005 | Pending command store or UI note queue refused a command |
| -32006 | Message, nesting or batch limit exceeded |
| -32007 | Recording refused; `data.reason` says why ([Recording](#recording)) |
| -32008 | Not open to this app's connection; `data.permissions` lists what would do ([Permissions](#permissions)) |
| -32009 | The engine is busy with another client's long request; this one did not run. `data.busy` names that request, `data.ms` how long it has run ([Long requests](#long-requests)) |
| -32010 | This app is sending too much; this did not run. `data.retryMs` says when its budget has room ([Permissions](#permissions)) |

Input is limited to 65,536 bytes, 32 nested arrays/objects and 64 requests per batch.
The adapter checks byte/depth limits before parsing and batch size before dispatching any
member. These limit errors have a null ID and no requests are executed. Duplicate JSON
members make the request invalid, at whatever depth. Numeric range, unique
addresses, duplicate members, byte limits and nesting limits require checks beyond JSON
Schema validation. The socket transport enforces the byte limit while receiving, before
accumulating a whole line.

Parsing is the control layer's own (`core/layout/rust/src/json.rs`): it accepts the grammar above and
checks input UTF-8, raw control characters and nesting depth.

## Validation

`control_flow.rs` (`control-rust`) checks retained final
values, ordered gestures, independent subscribers, explicit history gaps and staged graph edits without interrupting held notes, and that controls sent as JSON render the
same audio as the typed calls, sample for sample over uneven blocks, the audio half allocating nothing.
CI's `rust sanitizer` jobs run the Rust tests under ThreadSanitizer and AddressSanitizer.

## Local transport and client

`LocalServer` and `LocalClient` (`core/control/rust/src/local_socket.rs`) use
Unix-domain `SOCK_STREAM`, with one compact JSON document followed by LF. Escaped newlines
inside strings are fine; pretty-printed documents containing literal LF are not frames.
CR before LF is accepted as JSON whitespace. Partial reads/writes and several documents
per read are supported. Each server connection has its own `JsonRpc` subscriptions.
There is no WebSocket, gRPC or TCP listener.

The socket path must be absolute and fit the platform's `sockaddr_un`. Its parent must
be a real directory owned by the current user with no group/other permissions (0700 is
recommended). The endpoint is 0600. The server refuses any existing path, including a
stale socket. Stop the owning process and remove a stale endpoint explicitly before
restarting. Orderly exit unlinks only the socket inode created by this server. This is
a same-user control interface, including native plugin loading; it is not a sandbox for
untrusted clients. `adopt(fd)` takes ownership of an already connected stream, allowing
socket activation and anonymous-stream tests without a pathname listener.

On Windows (RFC 0041) the transport is the same: Winsock's `AF_UNIX` `SOCK_STREAM`
(Windows 10 1803 and later), at an absolute path, with the same framing and limits
(`core/control/rust/src/local_transport.rs`). In place of the modes, the parent directory must be
owned by the current user with a DACL that allows only that user and `SYSTEM`, and the
endpoint gets that DACL of its own, protected from inheritance. The same-user trust boundary
holds. Not yet on Windows: `apps.connect`, which is refused there, since Windows has no
descriptor passing (`SCM_RIGHTS`) for the connection riding on its reply.

The control thread calls `LocalServer::poll(monotonicNanoseconds)` regularly; the method
never waits for socket readiness. There are at most 8 clients (and 16 apps' connections, below), 16 documents dispatched
per client per tick, roughly 64 KiB read/written per client per tick, and 1 MiB queued
output per client. A document may contain up to 64 batch members. Method execution
(including plugin loading and graph commits) remains synchronous on the control thread; while
a request runs long, the server answers the other clients itself ([Long requests](#long-requests)).
Oversized frames, I/O failures and full output queues disconnect that client. Malformed
JSON within a bounded frame receives an RPC error and does not discard later frames.
A write-half-close drains complete requests and responses before closing. Each `poll()`
dispatches every client's requests first, then sends each client its notifications, so what
one client changes reaches the others in the same poll.

`LocalServer::watch(wake)` answers requests as they arrive rather than at the next poll: a
thread of the server's own waits on the listener and the clients (and on room to write a reply
a full socket held back) and calls `wake` when one is ready, once, then waits for the next
`poll()` before it looks again, so nothing spins while the control thread catches up. `wake`
must get the control thread to call `poll()` (it is called on the watcher's thread); requests
left over a poll's share call it again at once. The engine's main thread polls when woken and
after each service tick (about 5 ms), which sends what changed then; it has no socket timer of
its own. `pump.rs` (`engine-shell-rust`) serves a session exactly so, without an audio device: requests are
answered in about 0.03 ms (median; 0.1 ms worst) rather than 3 ms (6 ms worst) on the 5 ms
timer the engine used before, a change another client made is heard in under 0.1 ms, and
the process stays at about 1% CPU idle.

### Long requests

Opening a Performance (`library.load`, `performance.load`, `performance.prepare`,
`performance.reopen`, an audition), adding a plugin, installing a library: a request that loads
plugins or reads samples can take seconds (4 to 20 on a FANTOM), and holds the control thread
while it runs. It never holds the other clients. Once a request has run for 25 ms, a thread
of the local server's own answers everyone else until it is done:

- `session.hello` and `apps.*` (connect, request, answer, pong) run as ever, and the apps'
  pings go out once a second: apps keep their connections, a shell can start an app and hand
  it its connection during a load, and silence while the engine was busy is not held against
  an app (each app's unanswered-ping clock starts again when the request ends).
- A client connecting meanwhile is accepted and answered as any other (its `session.hello`
  runs), and a client that leaves gives up its place at once, so connecting again and again
  during a load never finds the server full of clients already gone.
- `subscribe` and `unsubscribe` run as ever too, as they change only the connection's own state:
  never refused as busy. What the long request changes after them is heard once it ends (a load's
  `graph.changed`, the `status`).
- `session.status`, `parts.meters`, `wires.meters`, `notes.send` and `notes.panic` run while the load is creating a plugin instance of its own or restoring
  that new instance's state (most of a load that opens new instances), and act on the
  Performance playing, never the one being read: a note played during a load plays the open
  Performance until the new one is published. Outside those
  stretches (estimating, preparing sounds beside a playing instance, giving a playing or warm
  instance it takes over its state, publishing) they are refused as below, after a wait of at
  most 2 ms. The meters hold their values from before the load until it ends.
- Any other request with an ID is refused at once, within milliseconds: error `-32009`,
  `data: {busy, ms}`, the method running and for how long so far. **A request refused as busy
  did not run**, so asking again is safe, unlike after a timeout. A batch is refused member by
  member.
- A notification (no ID: no reply to say it did not run), or a batch holding one, waits for the
  control thread with the rest of its connection's requests behind it.
- Each client refused hears `engine.busy {busy: false, method, ms}` when the request ends (no
  subscription needed); that request's own client gets its reply as usual, and what it changed
  goes out as ever (`graph.changed`, `session.resync`).

While a Performance is being opened, every client following `status`, the one that asked for it
included (before its reply), hears how far it is, as it happens:

`performance.loading {name, step, loaded, total}`

`name` is the Performance's, `total` how many plugins it has and `loaded` how many of them are in
with their state (it never goes down). `step` is `preparing` (what fits is worked out and room
made), `plugins`, `opening` (all are in; the change itself), and last `done`, always sent, whether
it opened or was refused: the reply, `refusal` and `notices` say which. A `performance.reopen` is one
load, and an audition of a Performance is told like any. A `performance.prepare` and a Performance whose
document cannot be read send none.
A client shows a wait without a count until it hears one.

So a second long request during one is refused as busy, not queued: it is the client's to ask
again, and for a setlist stepped twice during a load, only the slot chosen last is asked for
(the Setlist app's jobs wait their turn, and the newest replaces one waiting).

What a client should do: treat `-32009` as "not now", never as a lost connection. A job's
connection (off any UI thread) asks again until the request runs. A UI's connection keeps showing
what it last read, says the engine is busy where a user asked for something, and reads again
on `engine.busy`. A timeout is different: the request may have run, so the client reads the
state again rather than repeating it. `LocalClient` keeps its connection through a timeout
(slow is not gone) and drops the late reply when it comes. Since the engine answers
`session.hello` even during a long request, a timeout followed by an unanswered
`session.hello` means it answers nothing at all: only then do the desktop and its apps give
the connection up (the desktop reconnects; an app quits and its shell starts it again).

Edits (`params.set`, `graph.*`, `transport.set`, a save and the like) are refused during a long
request: they would change what the load reads or replaces. So is `controls.set`: a control
moving a parameter of a plugin in a worker waits for that worker, which a load into the same
plugin host can hold for as long as its state takes. Notes may be refused too, outside the
stretches above, and during any long request other than a load. The
keys and panel of a device reach the audio thread without the control thread and play on, as
the open Performance does until the new one is published.

Engine side: the control thread holds a lock (the gate) while it runs a request, and lets it go
only inside a `LoadWindow`, a scope that touches nothing the session knows yet (a new instance,
its state, files). The local server's thread calls into the engine only holding the gate, so the
session is never touched by two threads at once. The plugin work itself stays on the control
thread, the plugins' main thread: an in-process CLAP instance belongs to the thread that first
controls it.

### Apps

Apps that run as processes ([RFC 0022](rfcs/0022-apps-and-requests.md) step 2) reach the
engine on connections the local server makes for them, and ask each other for actions through
it. The server relays; it never interprets an action. These methods exist only on the local
transport (other transports answer "Method not found"), and are not in `session.hello`'s
capabilities. `apps.started` and `apps.failed`, how an updated app's first start went, and `apps.removeData` are on every
transport ([Apps in packages](#libraries), below).

- `apps.connect {app, permissions?, node?, inputs?}` makes a connection for the app named (its ID, by the
  package rule: 1 to 64 letters, digits, `.`, `-` and `_`, beginning with a letter or digit and
  not ending in `.`) and answers `{app, connection}` with the other end of it as a descriptor riding
  on the reply (`SCM_RIGHTS`); `LocalClient::takeDescriptor()` gives it, close-on-exec. The
  caller becomes the app's *host* (the shell), and the connection the app's *main* one, held to
  `permissions` (below; none when left out), which the shell takes from the app's manifest. When
  `node` is given (a plugin's UI, [RFC 0048](rfcs/0048-plugin-sdk.md#how-a-plugins-ui-runs-on-a-device)),
  the connection reaches that node only, and optional `inputs` (a subset of `notes`, `pedals`,
  `wheels`, `controls`, `transport`, from the plugin manifest's `ui.inputs`) restricts
  `ui.performance` to those opt-in kinds (none when left out). On
  an app's own connection, `app` may be left out and may only name itself, and `permissions` is
  refused: the connection made then is the app's too (for its jobs), with its permissions, but
  not its main one. With `node` (a plugin node's number; from the host only) the connection is a plugin UI's
  ([RFC 0048](rfcs/0048-plugin-sdk.md#1-how-a-plugins-ui-runs-on-a-device)): on top of its permissions it may call only
  `params.list`, `params.get`, `params.set`, `params.text`, `params.gesture`, `widgets.data`, `ui.channels`, `ui.read`
  and `ui.send`, each naming that node alone (every value of `params.get` and `params.set` too), and neither
  subscribes nor asks for further connections (refused with -32008, or by the relay). Up to 16 app connections, counted apart from
  the 8 other clients, and 4 of them for any one app. The server holds a copy of the end it hands over until the connection
  sends its first request, or for 5 seconds: one that never speaks is seen closed only then.
- `apps.request {app?, action, argument?}` answers `{request}`. From an app it goes to its host
  (`app` not allowed: the host decides who answers); from a host it names the app, and goes to
  that app's newest main connection ("… is not connected" otherwise). The connection it is for
  gets `apps.requested {request, app, action, argument}`, `app` being the asker (empty for the
  host). What an app asks costs the app, never its host's connection: it has at most 16 requests
  waiting for an answer, and what it relays to its host waits in the host's queue only to its
  share, half the queue split among the host's apps (or one line when it has none waiting), and
  never past three quarters of the queue in all; past that it is refused ("the host is not
  reading") and the request did not go.
- `apps.answer {request, result?}`: only the connection asked may answer, once; the asker gets
  `apps.answered {request, result}`. An empty result is a cancel. A request out to a
  connection that closes is answered with a cancel. An app's answer to its host costs the app
  as its requests do: past its share it is refused and the request stays open to answer again.
- `apps.ping {ping}` goes to each app's main connection once a second; its client library
  answers `apps.pong {ping}` from the app's main thread. Its host gets `apps.status {apps:
  [{app, connection, silent}]}` once a second, `connection` being the number `apps.connect`
  answered for the app's main connection (an app started again has a new one), `silent` the milliseconds since the oldest ping it
  has not answered (0 when none).
- `apps.registerSource {name}` (`play`): a named MIDI source of the connection's own, answered
  `{source}`, its number (counted down from 63, so the host's inputs keep theirs). It is listed in
  `session.status`'s `midiInputs` as kind `app` and enters the Performance's `Keys & MIDI` input:
  `notes.send` and `notes.controller` with it as `input` play the Performance as it is wired, no
  wire edited, and a part's `devices` rule of kind `app` hears only it. A name already among the
  MIDI inputs, an empty one, one past 256 bytes or with a control character is `-32005`, as is a
  ninth source for one connection or a 64th in all. Another connection's source as `input` is
  `-32602`: no app plays as another. Octave and Transpose shift the keyboard's notes, never an app
  source's. When the connection ends, closed or crashed, the keys and pedals held on its sources
  are let go, once each, and the sources are gone from `midiInputs`.

- `apps.registerAudio {name, channels?, capacityFrames?}` (`play`): a named virtual audio input
  port of the connection's own, backed by a lock-free shared-memory ring buffer (`shmPath`,
  `headerBytes` = 192, `channels` 1 or 2 defaulting to 2, `capacityFrames` power of 2 in
  256..=65536 defaulting to 8192). Answered `{port, name, channels, capacityFrames, sampleRate,
  shmPath, headerBytes, level, mute}`. Port IDs start at 100. Listed in `graph.get`'s
  `audioInputs` (visible on the Routing screen) and in `ports.list`. While the Performance does not
  wire the port in the graph, the engine mixes its audio directly to Main Output at its `level`
  (0..=1) and `mute`, fading over 5 ms on routing handoff or level/mute changes. When a Performance
  wires the port (e.g. through Effects or Buses), the engine routes it through the graph instead of
  direct-to-Main. At most 8 ports per connection and 16 in all; non-finite or out-of-range samples
  and corrupted ring indices are sanitized on the audio thread. When the connection ends, closed or
  crashed, its ports and any wires from them are removed and the shared-memory file is unlinked.
- `apps.unregisterAudio {port}` (`play`): unregisters a virtual audio input port owned by this
  connection, answered `{unregistered: true}`.
- `apps.setAudio {port, level?, mute?}` (`play` or `edit`): sets per-app direct-to-Main `level`
  (0..=1) and/or `mute` for a registered App audio port, answered `{port, level, mute}`. Apps
  without `edit` may only change their own ports.
- `ports.list {}` (any app): lists `audioInputs` (each `{id, name, channels, kind}`, with `level`,
  `mute` and `routed` for `kind: "app"`), `audioOutputs`, `midiInputs` and `midiOutputs`.

Arguments and results are strings of at most 16 KiB. Notifications addressed to a connection
(`apps.requested`, `apps.answered`, `apps.ping`, `apps.status`) need no subscription.

#### Permissions

An app's connection may call only what its permissions give
([RFC 0022](rfcs/0022-apps-and-requests.md#permissions), by
[RFC 0026](rfcs/0026-network-control-and-web-ui.md#permissions)'s namespaces); every other
connection, the shell's and the engine's own included, is trusted and unaffected. The table is
`GRANTS` in `core/control/rust/src/rpc.rs`, checked before a method runs; a method not in
it is refused to apps whatever they were granted.

| Permission | Methods and topics |
| --- | --- |
| any app | `session.hello`, `session.status`, `subscribe`, `unsubscribe`, `hardware.capabilities`, `audio.devices`, `ports.list`, `apps.connect`, `apps.request`, `apps.answer`, `apps.pong`, `memory.reserve` and `memory.unreserve` (its own); the `status` topic |
| `play` | `notes.*`, `apps.registerSource`, `apps.registerAudio`, `apps.unregisterAudio`, `apps.setAudio`, `transport.set`, `scenes.select`, `controls.set`, `pads.play`, `pads.pressure` |
| `play` or `edit` | reading what plays: `transport.get`, `graph.get`, `params.list`, `params.get`, `params.text`, `widgets.data`, `ui.channels`, `ui.read`, `ui.send`, `ui.performance`, `pads.get`, `assignments.get`, `harmony.get`, `parts.meters`, `wires.meters`, `sounds.get`, `effects.resources`, `state.info`, `window.info`, `presets.list`, `properties.list`, `properties.get`; the `transport`, `params.changed`, `graph.changed` and `controls.changed` topics |
| `edit` | the rest of `graph`, `parts`, `wires`, `params`, `scenes`, `controls`, `pads`, `edit`, `sounds`, `properties` and `assignments`; `master.set`, `effects.create`, `instruments.share`, `harmony.set`, `state.save`, `window.show` |
| `library` | `library.*`, `performance.*`, `budget.estimate`, `audition.*`, `assets.*`, `record.*`, `versions.*`; the `record` topic |
| `system` | `packages.*`, `trust.*`, `keys.*`, `plugins.*`, `controllers.set`, `controllers.view`, `panel.lamps`, `system.rolandNextBoot`, `controllers.inputs`, `controllers.choose`, `controllers.ignore`, `controllers.sceneSelect`, `midi.ignore`, `engine.attach`, `engine.release`, `budget.set`, `budget.forget`, `performance.reopen`, `memory.*`, `apps.front`, `apps.started`, `apps.failed`, `apps.removeData`, `audio.set`, `engine.timing` |
| `play`, `edit` or `system` | `controllers.get`, `controllers.resetShift` and the `controllers` topic |

`controls`, `midi`, `audio`, `background`, `network` and `files` are accepted in a grant and
give no method yet. A refusal is error `-32008` naming the permission, with `data.permissions`
listing those that would do (empty for a method apps may not call at all):

```json
{"jsonrpc":"2.0","id":4,"error":{"code":-32008,"message":"graph.get needs the play or edit permission","data":{"permissions":["play","edit"]}}}
```

A `subscribe` naming a topic outside the grant is refused whole. **No file paths from apps:** a
method given a path on the engine's filesystem is refused (`-32008`, "takes no file path from an
app"): `performance.save`, `.load`, `.prepare`, `.warmth`, `.contents`, `.import`, `.importBlock` and `.export`,
`budget.estimate`, `library.export`, `.exportLibrary`, `.contents`, `.install`, `.addFolder` and `.removeFolder`, `record.export`,
`packages.list`, `.install` and `.addRepository`, `plugins.addBuild`,
`assets.register` and `.import`, `state.save`, `sounds.prepare`'s `state` and `preset`,
`graph.add`, `graph.replace`, a `path` value in `properties.set` and a folder's path as an
`address` in `packages.setDeviceRepositories`' `repositories`. Nor may an app give
`packages.install` `replace: true`: replacing what is installed is the user's choice. Allowed are a Performance's
or Sound's folder in the library (as `library.query` gives it, links and `..` resolved) to the methods that
read one, and a repository's `https://` or `http://` address. Items are named by their store
identities (`library.load {id}`).

The local socket's path stays open to any process of the user's, which then connects as a trusted
client: grants hold an app to what the shell gave it only once its sandbox keeps it from the
socket (RFC 0022 step 6).

An app's connections share one budget, by app id, on both threads that read requests (the
control thread and the helper that answers during a long request). Trusted clients have none.
A line costs one token per request in it (a batch, one each) from a bucket for every request,
and expensive ones cost one from a second, smaller bucket too. Every method is expensive
(plugin loading, Performances and takes, files read or written, graph commits, snapshots) but
those listed as cheap (`CHEAP_METHODS` in `core/control/rust/src/local_socket.rs`: reading what is in memory, playing,
values, meters and the apps relay), so a method added later is held until it is listed. A request without room is answered at
once with `-32010` ("this did not run") and `data.retryMs` (none for a batch with more expensive requests
than the expensive bucket holds, which can never run), and is not run; a notification
without room is dropped. An app refused continually for 3 seconds has every connection closed,
which its shell treats as a crash. The figures are proposals, to be tuned on a device: 500
requests a second with a burst of 500, and 4 expensive ones a second with a burst of 16
(`APP_RATE`, `APP_BURST`, `COSTLY_RATE`, `COSTLY_BURST`, `APP_FLOOD_NS` in `core/control/rust/src/local_socket.rs`).

In each server poll, trusted clients are read before apps, and an app (all its connections together) runs at most one
expensive request; its others wait for the next poll. After an app's long request made another client wait
(`-32009`), the app's expensive requests wait up to 25 ms, or until a trusted client's request has run, so that
client's retries land first.

`LocalClient::call(method, params, timeout)` waits for its matching response while retaining interleaved
notifications. A timeout keeps the connection: slow is not gone, and the reply, should it come, is dropped.
A malformed response, a mismatched ID, a disconnection or a request not wholly sent closes it.
A mutation may already have applied when
its response is lost: read the state again, never replay it automatically. `send` writes a request without
waiting and `wait` takes its reply. The client keeps at most 128 unread notifications and 1 MiB of messages; a
reader that falls behind gets one `session.resync` in place of the notifications it had queued, and replies
are never dropped.
`poll()` receives without waiting; `take_notifications()` drains retained notifications.
Call these from one UI/control thread, never from audio or MIDI callbacks.

The Rust UI's client (`ui/src/client.rs`) does its waiting on a reader thread and its writing on a writer thread, so
the UI thread only queues requests. A request that takes long stays out and the UI shows the engine busy; only the
socket closing ends a connection, which is then made again each second. The desktop app starts its engine or finds
one running ([host instructions](../hosts/README.md)).

`local_socket.rs`'s own tests and `core/control/rust/tests/local_stream.rs` (run by `control-rust`) cover framing, partial
messages, backpressure, several clients, subscriptions, the path rules, permissions and a live endpoint never being
replaced. They do not replace a live-device listening test.

## Prepared sounds

`sounds.get`, `sounds.prepare`, `sounds.select` and `sounds.discard` operate on the control
thread, independently of staged graph edits. `sounds.get.mode` identifies the mechanism:
`native` for a plugin implementing [RFC 0005](rfcs/0005-sound-contexts.md), `instances` for
an ordinary CLAP/LV2 instrument managed by the graph, or `unsupported` (capacity zero).
These operations never restore state into the outgoing playing instance.

| Method | Parameters | Result |
| --- | --- | --- |
| `sounds.get` | `node` | `mode`, `capacity`, `contexts` |
| `sounds.prepare` | `node`, `name`, optional `parameters: [{id, value}, ...]`, `state`, `preset`, `sfz`, `directory` | `context` ID |
| `sounds.select` | `node`, `context`, optional `channel` (-1 for all, or 0..15) | `accepted: true` |
| `sounds.discard` | `node`, `context`, optional `cutTail` (default false) | `accepted: true` |

Each context reports `id`, `name`, `selectedChannels` (16-bit mask), `activeVoices` and
`idle`. Fields are independent telemetry snapshots. Selection takes effect at a processing
boundary before that block's notes. Held notes and per-note expression retain their owner;
sustain follows the channel across switches. `accepted` means queued, not applied: poll
`sounds.get` for selection masks. There is no context notification topic yet.

`sfz` goes only to native engines that define patch text, together with the asset `library`
holding its files and the patch's `directory` inside that library (empty for the root): the
A sampler takes an SFZ patch whose `sample=` paths are relative to that folder and may
use `../` without leaving the library. The engine resolves and reads those files on its
control thread; a rejected patch returns `-32005` with the plugin's diagnostic, such as
`line 2: unsupported opcode pan`. The whole request must fit the 64 KiB message limit.

### Sound assets

Sound assets are files that sounds use without copying them into a Performance
([RFC 0009](rfcs/0009-sound-assets-and-dependencies.md)). The engine's store lives in
`OSCAIRN_DATA_HOME/assets`, else `~/Library/Application Support/Oscairn/assets` (macOS) or
`$XDG_DATA_HOME/oscairn/assets`/`~/.local/share/oscairn/assets` (Linux).

| Method | Parameters | Result |
| --- | --- | --- |
| `assets.register` | `folder`: absolute path on the engine's filesystem | `library`, `directory`: the library containing the folder (registering the folder as a new library when none does) and the folder's path in it |
| `assets.import` | `file`: absolute path | `library` (`user`), `path`, `sha256`: a copy in the user library |
| `assets.libraries` | none | `libraries: [{id, name, path, files}]` |
| `assets.uninstall` | `library`: an asset library installed from an [asset package](library-archive.md#asset-packages) | `{"accepted":true}`; refused while anything uses it, naming what |
| `assets.collect` | optional `remove` (default `false`: only say) | `libraries` (IDs), `files`, `bytes`: the asset libraries a plugin package brought that nothing uses now, and the stored files no library links, removed when `remove` |
| `assets.items` | `type`: an item type's ID; optional `maxVersion` (`0` or absent: any) | `items: [{type, id, name, sha256, library, path, version}]`, and `truncated`: managed items of that type, ordered by name, id, sha256 and library bytewise, at most 1024; `truncated` says more matched. `path` is the item document's absolute path. An unknown or malformed type is `-32602` |

`assets.items` uses the library index's computed content hash, not the document's claimed `info.hash`, and keeps its document `version`. Items with the same ID remain separate entries. The request needs the `library` permission, like the other `assets.*` requests.

RFC 0052's host-drawn item pickers: a layout's `item-picker` elements ([layout files](layout-file.md#item-pickers)), read
from the node's plugin's layouts, by the picker's `id`.

| Method | Parameters | Result |
| --- | --- | --- |
| `assets.chosen` | `node` | `choices`: each picker of the node's layouts, `{picker, type, id, sha256, name, builtIn, state, filterValue}`: what the plugin plays for it (`get_item`), its name from the library (its ID when the item is not installed); the built-in choice has `id` and `sha256` empty, `builtIn` true and `name` the picker's `none` name (`Oscairn` by default). `state`: `ok`, or `changed` or `missing` as the load rule found it at an undo or a mode change. `filterValue`: the filter parameter's plain value, only for a picker with a filter. Permission `library` |
| `assets.choose` | `node`, `picker`, `id` and `sha256` (both empty: the built-in) | `{"accepted":true}` once the plugin's `set_item` took it. The item is found among the installed items of the picker's type up to its `maxVersion` by the load rule's steps 1 and 2 (same id and hash, else same hash); none is `-32602`, as is a picker the layout lacks or an `id` without a `sha256`. The plugin's refusal is `-32003` with its message, and nothing changes. An edit: one step, `<node>: <picker label> '<item name>'`, undone and redone with `edit.undo` and `edit.redo`. Permission `edit` |

For a picker with a `filter`, a choice is kept for the filter parameter's value then (the node's `itemChoices`, saved
with the Performance or Sound, [format](performance-format.md)). When that parameter moves (by `params.set`, a scene, a
control or the plugin itself) and a block has played the new value, the host hands the plugin the value's kept choice,
found by steps 1 and 2 (none: the built-in, and `state` `missing` with a notice), or, with none kept, the built-in when
the item playing does not fit the new value (its info block's `fits`). An undo hands back the item before by steps 1 to
4: one changed since is `changed`, one removed since plays the built-in, `missing`; each says so in `session.status`'s
`notices` (`<part>: <plugin>'s <type name> '<id>' is not installed; Oscairn plays`). An undo the plugin refuses leaves
the history where it was, with a notice.

What uses an asset library, for `assets.uninstall` and `assets.collect`, is reckoned from
explicit roots ([removal](library-archive.md#asset-packages)): library items, the open
Performance, Performances saved by `performance.save` (each folder recorded as it is saved) and
plugin packages in the store. A library installed by hand is never collected.

Registering hashes every file in the folder once, so it can take seconds for a large library;
a client should wait up to 10 minutes. Later lookups re-hash only files whose size or
modification time changed. A reference with a known hash is also satisfied by identical bytes
in any other library. Failures return `-32005` with the reason.

A parameter patch starts from plugin defaults plus up to 128 numeric parameters. Omitted/empty
parameters select defaults. Names have at most 63 UTF-8 bytes (hosted names must be nonempty).
Unknown, duplicate, nonfinite, out-of-range or read-only parameters reject preparation.
For `instances`, `state` is an existing state-bundle directory on the **engine's** filesystem;
`preset` is a URI from `presets.list` (LV2, or a `clap-preset:` URI loaded with CLAP
`preset-load`). At most one may be nonempty. The host loads it on a fresh
instance and applies numeric overrides afterward. It rejects changes to port layout,
note dialects or parameter metadata. Failed preparation leaves existing sounds unchanged.
Native contexts accept numeric, SFZ or preset patches, never state. A native instrument with
[RFC 0005 draft 5](rfcs/0005-sound-contexts.md#presets)'s `prepare_preset` prepares a
`clap-preset:` URI from `presets.list` as the whole patch: `parameters`, `sfz` or `state` beside
it are invalid (`-32602`), and so is a preset for a native instrument without it. A preset the
plugin refuses returns `-32005` with its diagnostic, such as `Preset not prepared: no such
preset`. `session.hello` lists the `sounds.presets` capability where native instruments take presets. Preparation is synchronous on the control thread and may take time for samples;
it never blocks the audio thread, but other control requests wait for it to finish.

The instance pool supports instruments with 1..16 note input ports, audio output, no audio
input and no note/MIDI output. Effects and event-producing instruments are not pooled.
Eight slots include protected Default ID 0. Multiple channels can select one slot or
select independent slots. A global parameter edit affects unique currently requested
selected instances; an explicit per-note edit follows note ownership. Parameter getters,
text and property methods show the channel-0 selection. Control-thread parameter writes
target the selection requested when they are issued, even if audio has not adopted it yet;
new selection requests can supersede an unapplied request. Direct graph events use the
selection applied at their processing boundary. Keep these distinctions in part editors.

Outgoing instances continue rendering and summing their outputs, including release and
internal effect tails. No silence threshold or timer proves an arbitrary plugin tail ended.
For hosted MIDI instruments, `activeVoices` counts owned held/sustained notes; it cannot
measure private DSP voices. CLAP notes remain owned until `NOTE_END`. Processed hosted
instances stay `idle: false`, even if their current output is silent. `discard` without
`cutTail` only frees never-processed, unselected and unqueued hosted slots. `cutTail: true`
also permits previously processed slots after their note ownership reaches zero; it can cut remaining
audio tails. It cannot override selected, pending or note-owned pins. Native plugins keep
their own stricter idle/tail contract regardless of `cutTail`. ID 0 is protected in both
implementations. Disposal occurs on the control thread after audio releases its old plan.

Budget CPU and memory for retained instances; the pool does not share plugin-private
sample memory or stop outgoing DSP based on quiet output. It sums without limiting or
crossfading. MIDI-only plugins retain MIDI 1.0 limits: a targeted choke can require channel
all-sound-off and end other notes in that same instance/channel.

Preparation returns `-32005` for capacity exhaustion or state/preset failure. Selection or
discard returns `-32005` for unknown/busy contexts or exhausted native selection queues.
Invalid arguments or unsupported contexts return `-32602`. Context IDs are never reused
within a node's lifetime and become invalid when it is unloaded. `sounds.get` is telemetry,
not a reservation: always handle a subsequent refused discard.

```json
{"jsonrpc":"2.0","id":1,"method":"sounds.prepare","params":{"node":"synth","name":"Dark","parameters":[{"id":1,"value":0.1},{"id":2,"value":0.6}]}}
{"jsonrpc":"2.0","id":2,"method":"sounds.select","params":{"node":"synth","context":1}}
```

Use the actual returned ID, rather than assuming 1. For a pooled instrument, preparation
from a saved state is `{"node":"instrument","name":"Saved","state":"/absolute/state-bundle"}`.
The native plugin extension and hosted instance pool are separate mechanisms with the
same control entry points. State export, preset enumeration, complete project/pool
persistence, effect transitions and a desktop sound picker remain follow-up work.

## State export, presets and patch properties

These methods are available through `Session` and JSON-RPC.
Paths refer to the **engine's filesystem**. `state.save` creates a new portable directory;
it refuses an existing destination and includes pending parameter edits, or reports failure
if they cannot be delivered. It exports the channel-0 selected instance for pooled
instruments. This is one plugin snapshot, not project/pool persistence. `state.info` may be
false even when native numeric sound contexts work (currently Basic Synth). Preset enumeration
lists LV2 bundle presets and the presets a CLAP plugin publishes through preset discovery, as
`clap-preset:KIND:LOCATION#LOAD_KEY` URIs (parts percent-encoded), within the limits in
[RFC 0005](rfcs/0005-sound-contexts.md#presets) (at most 4096); each call reads the plugin's
locations again. An empty list does not imply a plugin cannot load state.
Use `sounds.prepare` with `state` or `preset`, then `sounds.select`, for eligible instruments.
State export does not add an in-place restore command for effects.

Property values carry their exact type: `bool`, signed 32-bit `int`, signed 64-bit `long`,
`float`, `double`, `string` or `path`. A `long` uses a decimal **string**, for example
`{"type":"long","value":"9223372036854775807"}`, so JavaScript clients do not round it.
`int` uses an integer JSON token; floating values must be finite and representable. Strings
and paths reject NUL and exceedance of 4096 UTF-8 bytes; the plugin adapter's bounded atom
packet can impose a smaller limit. A path is distinct from a string and must satisfy the
adapter's existing asset checks. `unknown` is metadata only and cannot be sent as a value.

`properties.get` returns only the last plugin-confirmed value, or null before confirmation;
it does not send a request or claim an accepted write succeeded. `properties.request` sends
an asynchronous refresh only for a declared readable property. A plugin may publish a
writable property's value without declaring it readable. Poll `properties.get` after normal
engine service to observe confirmation; no property subscription exists yet. Unknown URIs,
malformed typed values and unsupported access receive `-32602`; a rejected write/refresh
(type mismatch, size, capability, asset or full queue) receives `-32005`.

State export/preparation can perform filesystem I/O and background-work draining on the
control thread. A client should wait up to 30 seconds for `state.save` and `sounds.prepare`. A timeout is an **unknown outcome**, not cancellation:
inspect the destination/context inventory (the connection stays) instead of blindly retrying.
An LV2 state export may briefly silence that instance while taking its snapshot; preparing
a spare sound avoids restoring over a held instance. These operations are for preparation,
not sample-timed performance changes.

### Validated plugin replacement

`graph.replace` takes `{node, path, pluginId, preset?}` and returns `{revision}`.
`pluginId` is required and nonempty (CLAP ID or LV2 URI); `path` is the engine-local
installation location, not portable identity. An optional LV2 preset URI is loaded on
an isolated candidate before adoption. No separate `graph.commit` is required.

Replacement refuses staged graph edits or parameter mappings touching the node. It loads
and activates the candidate, moves the node's wires to its ports in the same role (main to
main, other ports in order) and compiles them with the channel rules into one published
plan. Wires that no longer fit stay, with `connected: false`, instead of the replacement
being refused; a main-port wire reconnects when a later replacement has a main port.
Any preparation failure leaves the playing graph, node identity and revision unchanged.
Success retains the node ID/name and its wires, clears old pending parameter commands, and
publishes `graph.changed` so clients rebuild metadata.

This intentionally stops the replaced node's current voices/tails and discards its prepared
sounds; use `sounds.select` for seamless sound changes within an engine. Native plugin
code still runs in the audio-engine process after loading: scanner isolation protects
scanning, not a plugin that crashes or hangs during instantiation/processing.

## Native effect contexts

`effects.create` accepts `source` (existing node name/ID) and optional unique `name`,
returning a new numeric `node`. It stages a separately addressable logical effect sharing
that native engine. Use `graph.connect` and `graph.commit` normally; parameters, state and
serial/parallel ordering use the ordinary node APIs. New contexts start with defaults,
not a copy of the source patch. Unsupported plugins and exhausted engines return -32004.

`effects.resources` accepts `node` and returns `null` for unsupported plugins, or
`{sharedBytes, contextBytes, capacity, prepared, tailActive}`. Shared bytes count once per
engine; context bytes count per logical effect. These plugin-owned figures exclude host
and allocator overhead. `tailActive` is an independent telemetry snapshot, not permission
to free a context still referenced by a render plan. Delay supports 16 contexts; preparation
failure leaves existing audio intact. Removing the originating node does not remove siblings.

To preserve a Delay tail, keep its output routed, disconnect its input after old notes
finish, and continue rendering until `tailActive` is false. Then remove/commit. Removing
a node intentionally cuts its tail. Graph ownership defers destruction until prior plans
retire. Loading a Sound into a part needs none of this: `parts.loadSound` retires the part's old
chain by itself.

For Basic Synth, prepare patches with parameter 8 = output bus (0 = Main, 1–8 = separate
stereo ports with matching IDs). Voices capture the bus at note-on through sustain/release;
changing sounds or Output bus cannot move held notes. Routed voices are excluded from Main.
Buses are permanent destinations, not sound-context IDs; assigning two sounds to one bus
intentionally combines them before the effects. Allocate different buses for different chains.

## Parts sharing one instance

`instruments.share` accepts `source` (existing node name/ID) and optional unique `name`, and
returns a new numeric `node` ([RFC 0021](rfcs/0021-sounds-performances-and-library.md#parts-sharing-one-engine)):
a part's instrument on the instance `source` plays, with a new sound of its own (the plugin's
defaults) on its own MIDI channel and output bus. The node is staged like `graph.add`; put it in
a part and commit as usual. Its one audio output is its bus, under the instance's main port's ID
whatever the bus, so its wires hold wherever it plays; its parameters are its sound's, shown as
the plugin gives them (edits reach the instance on its channel; its output bus parameter keeps
its bus: a value asked of it is accepted and the node stays where it is, so a scene stored
with another bus recalls without leaving edits pending); `sounds.get` lists its own sounds only, the one its channel selects as selected on
every channel, and `sounds.prepare`, `sounds.select` and `sounds.discard` on it prepare a sound on
its bus, select it on its channel and discard one of its own. A `source` with an instance of its
own (playing one sound on every channel) becomes the engine's first node, on channel 0
(MIDI channel 1) and the main output it plays to already, its sound and wires unchanged. When
that instance has no free sound, channel or bus, the node goes on another instance of the plugin
this Performance shares that has room, else on a new one (the spill), the first node of an engine
of its own. Only a plugin with native sound contexts, their snapshot, oscairn.sound-snapshots'
draft 4 (one sound saved on its own, a sound's values) and a stepped parameter with oscairn.ui's
`outputBus` role (the Basic Synth's Output bus; not a sampler with one output) can share;
others return -32004. `graph.get` lists each such node's `shared`: `engine`, the engine's first
node, and its `channel` and `bus`; a saved Performance keeps them
([format](performance-format.md)). Undo takes a share back like any added node; one that made
`source` the first node puts back `source`'s own instance.

By default ([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#parts-apart-by-default-2026-11-17))
sharing forms only on request: each part's instrument has an instance of its own, parts that sound
together each on their own audio thread, and a Performance saved with parts sharing is split as it
opens (each part an instance holding its own sound, as it played). A Performance that apart would
not fit the memory allowance and shared would opens shared, as below, with a notice in
`session.status`'s `notices`; `budget.estimate` and the library's fit count it in that layout.

With `OSCAIRN_SHARING=memory` (or `balanced`) sharing is also formed on its own, as it was before:
`graph.add` of such a plugin joins an instance with room, as
above; opening, preparing or importing a Performance, or loading a Sound, puts nodes saved with an
instance of their own (and wired from their main output only) into an instance with room, the
Performance's own or, at a Performance change, the playing one's, whose incoming sounds are
prepared beside the playing ones and selected at the cue (no instance loaded); several such nodes
with none to join start an instance the next ones join; one alone keeps its own. There is no way
to give a node an instance of its own while another node of the plugin has room: a part saved as
a Sound saves its sound on its own, and `parts.saveSound` no longer refuses one that shares.

## Performance persistence

`performance.save` and `performance.load` take `{"directory":"/path/to/performance"}`;
returns are `{"saved":true}` and `{"loaded":true}`. Both are advertised by `session.hello`.
`performance.load` (and `library.load`) also take `"fresh":true` (issue 333): nothing is kept or
reused, every node loads anew from the saved files: no instance kept as it is, taken over, given
its sounds beside another's or made a context of a playing engine, none kept warm reused, nothing
prepared ahead published. It rebuilds a sound that went wrong in a way the engine cannot see; what
sounds rings out beside it as at any change, and the memory rules hold as at any change.
Files use the [Performance version 13 format/schema](performance-format.md). Saving refuses
existing directories and staged graph edits. Loading validates a complete replacement;
a load failure leaves the playing graph intact. Successful publication emits a graph resync (a
`graph.changed` to its subscribers, a `session.resync` to the `params.changed` ones),
invalidates old node/context references, and starts stopped at beat zero on adoption. The
change is seamless: the previous Performance's plugins ring out (held notes until released,
tails until idle) and are hidden from `graph.get` meanwhile. A node whose saved state an open
instance holds as it is (the same Performance loaded again, or another with a state of the same
bytes), opened from that state and changed by nothing since (no edit of the Performance, a control
moved included, and no edit in its plugin's own editor, a gesture; values a plugin reports for a sound it now plays, as one claimed beside another's does, are not edits), keeps that instance while it sounds (one whose earlier sounds still ring out of it is not kept; a silent one is taken over as before, its state saved and compared with the file, then reset or given the state again):
nothing is loaded beside it, it is not reset, and the notes it holds go on through the new node
(issue 330; `engine.timing`'s `open` counts it in `kept`). An effect that offers effect contexts is kept so too, sounding or silent (it is never taken over, so a silent one loaded afresh at every reload), its tail going on rather than ringing out beside a new one, when it is alone in its engine (no other node a context of it) and opened from that very file, not a later save of it (issue 340); otherwise it becomes a context of a playing engine or loads, as before.
`performance.reload` takes `{}` and returns `{"reloaded":true}`: the open Performance is rebuilt
from its saved files as a fresh load does (nothing kept, taken over or reused, as `"fresh":true`
above), without the folder named. It is for a sound that went wrong in a way the engine cannot
see, when the open Performance may not be the one the library lists: it reads the folder the open
Performance was opened from or last saved to (`performance.load`, `library.load`, `performance.save`
or `library.save`; a kept audition leaves it), and the saved files are read again, so unsaved edits
are gone. An open Performance with no saved files (Untitled) is refused (-32005); a folder gone or
no longer readable fails as a load does, the playing graph left intact. It holds the control thread
as a load does ([Long requests](#long-requests)).
`performance.new` takes `{}` or `{"sound":id}` and returns `{"loaded":true}` (issue 921): an empty Performance, or one with
one part that plays that Sound and is wired from the input to the outputs, replaces the open one as a load does (what sounds
rings out; one that fails leaves the open one as it was). It has no ID and no folder: `performance.info` gives an empty `id`,
the Sound's name (empty with none) and `unsaved` false until it is edited, `library.save` puts it in a new folder, and
`performance.reload` refuses it. Unsaved edits of the open Performance are lost, so a client asks first. The Sound is marked
recently used. The Rust engine alone has it, and `hello` does not list it.
`performance.prepare` takes the same `{"directory":...}` and returns `{"prepared":true}`: the
Performance is read and its plugins loaded with their state while the open one plays, so the
next `performance.load` (or `library.load`) of that folder only publishes it. It returns
`{"prepared":false}` without loading anything when it would not fit the budget beside what plays
now (budgets below); its load is then a cut. The same when it would take what the system has below
the budget's `available` floor, once instances kept warm are let go (#901). One Performance is prepared at a time: preparing
another, loading a different one, or an empty `directory` lets it go; preparing the one already
prepared, unchanged since, keeps it and returns as it did. A folder saved over
since it was prepared is read again at the load. Preparing takes as long as a load and holds
the control thread meanwhile (other clients are answered, refused as busy: [Long requests](#long-requests)); only the load gets faster.
It also takes a `directories` list (issue 475, 1 to 64 folders), nearest first, and returns
`{"prepared":<first held>,"held":[...]}`: the first is the committed next entry as above, the rest
are held as opportunistic data while the memory budget leaves room beside what is committed and
the entries held so far (with a budget, only with memory classes: `device` set). The list is the
neighbor set: an entry it does not name is no longer a neighbor and is let go, and an open takes the
entry that matches it, so a switch back is no slower than the next slot; every open lets the other
entries go, so the UI sends the new neighbors after each switch. The plugin instances those entries
loaded stay kept warm, the nearest longest, so a neighbor named again is prepared without loading
its plugins again. A folder named twice is held once.
An entry that would not fit is not prepared, nor any after it; a further one that cannot be read is not
prepared and loads (saying why) at the cue. When memory is needed, instances kept warm go first,
then the farthest entry (the last), then the next entry.
An app's list names only folders in the library, as `directory` does. This lets a Setlist prepare
both the next and the previous slot when the UI asks.
`performance.warmth` takes `{"directories":[...]}` and returns `{"warm":[...]}`: for each, whether
the engine holds it prepared (in the committed next entry or the further entries above), or it is
the open Performance, whose instances are resident while it plays. It is read live, so it follows
the engine's prepares and give-ups, and only what an open would really reuse: an entry whose
folder was saved over since it was read is not warm, and an open of it reads it again.
`performance.reopen` takes `{}` and returns `{"notice":""}`: at the app's start, once it has set
the budget, the engine opens the Performance last opened or saved on this device (a library item,
or a folder saved with `performance.save`), as `performance.load` would. The engine remembers it
in the data folder's `library/last.json` (`{"performance":"/path","id":"..."}`: the folder, and the
Performance's ID, by which a library item the library has moved is found again), from this call on,
at each `performance.load`, `performance.save`, `library.load`, `library.save` and kept audition,
written (synced, then renamed into place) only when it changes; an engine never asked remembers
nothing. An engine that has opened, saved or edited anything before it is asked, or was asked
before (one still running when the app comes back), keeps what it has. One that is gone, in a
format this build does not read, over the budget, or needing a plugin that is not installed is
not opened: Untitled stays and `notice` (also in `session.status`'s `notices`) says why.
`oscairn-engine` not started by a desktop app (`--managed`) asks this itself as it starts
listening, as a client of its own would, so the other clients are answered meanwhile as during
any long request (`session.status` too, or refused as busy); its startup Performance plays until
the last one has opened, and stays when that one does not. `--startup-performance` keeps the
startup Performance (measurements, tests) and leaves the engine unasked.
The current note/tail audio is not saved. Resource/state/format failures use `-32005`;
malformed RPC arguments use `-32602`. These control-thread calls can take time; remote
wrappers allow 30 seconds, and callers must reread the graph after a timeout before retrying
because a disconnected request is not cancellation. The app runs them on its control worker.

## Recording

[RFC 0020](rfcs/0020-recording.md) steps 1 to 3 and step 4's control API. The engine records taps into a take: one
file per tap, all starting and ending on the same sample, in a folder of its own under the
data folder's `recordings/` (`OSCAIRN_DATA_HOME/recordings`, beside `assets`), named by its
local start time and the Performance or the given name: `2026-11-01 21-04-17 Open Road/`. When
the time is not known ([RFC 0035](rfcs/0035-system-base.md#time): `OSCAIRN_TIME=unknown`, or a
clock reading before 2026-11-01), by a take number the device never gives twice instead:
`Take 0142 Open Road/`. A rename keeps the time or the number first.

- `record.start` takes optional `taps` and `name`, and returns `{take}`. Each tap is
  `{kind}` with:
  - `output`, `port`: a graph output port, as heard; `input`, `port`: a graph input port;
  - `part`, `part`, optional `fader` (`post`, the default, or `pre`): the part's sound summed
    from the wires to where it plays, after or before its level, pan, mute and solo, in that
    destination's channels;
  - `node`, `node`, optional `port`: one of a plugin's audio output ports (its main one when
    `port` is absent and it has no port 0);
  - `notes`: the events entering the graph; with `part`, those the part's first plugins
    receive; with `node`, those a plugin sends.

  Without `taps`, Main (the first output port) and the notes entering the graph. Audio taps
  are 32-bit float WAV files named after the port, part or plugin (`Main.wav`, `Lead.wav`,
  `Lead pre-fader.wav`); note taps are tracks of one Standard MIDI File, `Notes.mid` (type 1,
  960 ticks per quarter, track 0 the tempo map). Optional `from`: `"now"` (the default: the next
  block), `{"secondsAgo":s}` (0 to 3600) or `{"bar":"next"}` / `{"bar":"last"}` (the transport's
  bar line, exact with the internal clock; with the transport stopped, now); optional `until`:
  `"stop"` (the default), `{"bars":n}` or `{"seconds":s}`; optional `keepGoing`. A start in the
  past reads the retroactive buffer (`record.retro`) and ends now unless `keepGoing`; when the
  buffer holds less, the take starts where it still holds it, less up to 2 seconds. One take
  records until stopped at a time; a take with an end (a capture, a length) records beside it.
  Refusals are `-32007` with `data.reason`: `unknownTap`, `retro` (a start in the past on a tap
  the buffer does not hold), `busy` (a take is recording) or `drive` (the folder could not be
  made).
- `record.retro` takes `seconds` (0 to 3600; 0 turns it off) and optional `taps` (as for
  `record.start`; without them, Main and the notes entering the graph) and returns
  `{"accepted":true}`: those taps kept in memory for the last `seconds`, never written unless a
  take asks. Its memory is committed memory in the budget (RFC 0025); past the budget it is
  `-32007` `memory` and the buffer there is kept; `busy` while a take recording reads it.
- The capture length as a setting (issue #19): `capture.policy` takes `{default,max}` (the
  device's own — the profile's, applied when the engine starts; 30 s and 120 s when it says
  none) and returns `{"accepted":true}`. `capture.buffer` (`{}`) answers
  `{seconds,default,max,choices,memory}`: the saved choice (0: Off), the device's default and
  maximum, each discrete choice with the memory its rings cost at the current sample rate and
  channel count, and `memory` keyed the same way. With `{seconds}` (Off 0, 10, 15, 30, 60 or up
  to `max`) it saves the choice in the engine's config, arms its rings and returns
  `{accepted,memory}`: `-32602` `invalid` for a value that is not a choice or is past `max`,
  `-32007` `memory` when the rings do not fit the budget beside the Performance, `busy` while a
  take recording reads them. A capture (`record.start` from `{"secondsAgo":s}`) with the buffer
  Off is refused `-32007` `off`.
- `record.stop` takes `{take}` and returns `{"accepted":true}`; the take ends at the next block
  and its files close after. `-32602` for a take that is not recording.
  A device's record button (a panel control whose map function is `record`) does the same as the
  apps' button: a press starts a take with `record.start`'s defaults, or ends the one recording.
  The transport's stop never ends a take. `record.get`'s `recording` is the state a UI reads.
- `record.takes` (`{}`) returns `{takes}`, this engine run's takes and the closed ones found in
  `recordings/` (numbered as found), oldest first by folder name, each
  `{take,state,folder,files,start,frames,sampleRate,overruns,droppedNotes,behind,playing,error}`.
  `state` is `waiting` (for its start), `recording`, `finishing`, `done` or `failed` (a found
  take left open is `failed`, `not closed`); `behind` the writer more than half a ring behind;
  `playing` being played back; `start` the first sample on the engine's
  timeline; `frames` those written to each file so far; `overruns` each span the writer fell a
  whole ring behind, `{start,frames}` from the take's start, written as silence so the files
  stay aligned; `droppedNotes` the events lapped in the notes ring or that have no MIDI
  form; `error` why a take failed (`diskFull` when the drive came within 64 MiB of full).
- `record.get` (`{}`) returns `{recording,retro,takes}`: the take recording, 0 for none, the
  retroactive buffer's `{seconds}`, and the same takes.
- `record.delete` (`{take}`), `record.rename` (`{take,name}`: its folder renamed, keeping the time
  it starts with) and `record.play` (`{take}`: its first WAV file played into the outputs once,
  after the taps so no take records it; 0 stops) return `{"accepted":true}` for a closed take.
  `-32602` for no such take or an empty name, `-32007` `busy` while it is written, `memory` when a
  playback does not fit the budget.
- Each take in `record.takes`, `record.get` and the `record` topic also has `bytes`: the size of its
  files on disk (0 for one not written yet).
- `record.storage` (`{}`) returns `{free,capacity}`: the bytes available to the engine and the size of
  the drive the recordings are on. `-32005` when the drive cannot be read.
- `record.export` (`{take,folder}`) starts copying the closed take's folder into `folder` (an absolute path of a folder that
  is there: a USB drive's, say) under the take's own folder name, and returns `{"job":N}` at once. The copy runs in the background,
  off the control thread, so no request waits on it: it goes into a hidden folder beside the target that
  is renamed into place when complete, so nothing is written over, and a failure or cancel leaves nothing on the drive. The
  take stays where it was. `-32602` for no such take or a `folder` that is not one, `-32007` `busy` while the take is
  written or while an export of it runs, `-32005` when a folder of that name is already there.
  `record.exportJob` (`{job}`) returns `{job,state,copied,total,error,folder}`: `state` is `running`, `done` (`folder` is
  the copy), `failed` (`error` says why: the drive full, say) or `canceled`; `copied` and `total` are bytes.
  `record.exportCancel` (`{job}`) returns `{"accepted":true}` and ends a running copy; `-32602` for no such job. The last 16
  jobs are kept.
- The `record` topic sends `record` with `{takes}`, at most 10 times a second: the takes being
  written and each whose state changed since the last, in the `record.takes` shape.

Each take folder also holds `take.json`: its sample rate, start, frames, tempo and beat at the
start, files, overruns, dropped notes and the first note's exact sample. Written when the take
starts, with `state` `recording`, and again when it closes. `Session`'s own methods are
`record_start`, `record_stop`, `record_takes`, `record_retro`, `record_retro_seconds`,
`record_delete`, `record_rename` and `record_play`.

## Library

The library ([RFC 0021](rfcs/0021-sounds-performances-and-library.md)) is the Performances
and Sounds in the data folder's `Performances/` and `Sounds/` (`OSCAIRN_DATA_HOME`, else
Application Support on macOS, else `XDG_DATA_HOME/oscairn` or `~/.local/share/oscairn`). Each
file's `info` block is the truth; `library/index.sqlite` (SQLite) caches what was read, by each file's
modification time, so a rescan reads only changed files and deleting the cache loses nothing.
Favorites and recently used (at most 50) are the user's, in `library/user.json`. Files the
library cannot read, and hidden folders, are skipped; of two files with one ID the first found
is listed.

- `performance.info` (`{}`) returns the open Performance's `{id,name,description,tags,color,unsaved}`
  (`color` is `#rrggbb` or empty); the ID is empty until the first save. `unsaved` is true when it
  has changes since it was last saved or opened that a save would write: an undoable edit (parts,
  wires, plugins, parameters, scenes, controls, pads, assignments; `edit.history`'s), or its name,
  description, tags or color set. Undoing back to where it was saved reads as none; playing, a
  scene switched, the transport, meters and an audition are not changes, and a new Untitled is unsaved
  only once edited. Info set is a change until the next save, whatever undo does.
  `performance.setInfo` takes `{name,description,tags}` and an optional `color` (empty when
  absent; the ID is kept) and returns the same. These are not undoable edits.
- `library.query` takes optional `text` (case-insensitive, over name, description and tags),
  `tags` (all must match), `favorites`, `recent`, `kind` (one item type's kind, such as
  `performance` or `sound`; every type when absent), `type` (item types by ID,
  [RFC 0023](rfcs/0023-item-types.md): one, such as `oscairn.performance`, or a list of up to 32,
  any of them; every type when absent; an ID the device does not know is invalid), `source`
  (`mine` for the user's own items, or an installed library's ID), `id` (that
  item only), `limit` (1–1000, default 200), and RFC 0052's `maxVersion` (items whose document version is above
  it are left out; 0 or absent: any) and `fits` (`{field, value}`, `field` 1 to 32 bytes of lowercase letters, digits
  and `-`, `value` a whole number: items whose info block's `fits.<field>` lacks `value` are left out; an item without
  that field is kept). It returns `{items,tags,total}`: items with `id`,
  `kind`, `type` (its type's ID), `name`, `description`, `path`, `tags`, `favorite`, `recent` (1 is the most recent,
  0 none) and `color`, sorted by name or, with `recent`, most recent first; `tags` counts each
  tag over every match but those the user hid, and `total` counts matches before the limit;
  `tagColors` lists the colors the user gave tags (`{tag,color}`) and `hiddenTags` every hidden one.
  `sources` and `typeTags` say what can narrow the list at all: every `source` value (`mine`, an installed library's
  ID) and every tag, but the hidden ones, that at least one item allowed by `kind`, `type`, `maxVersion` and `fits`
  has, whatever the other parameters leave out.
- `library.tag` takes `{tag}` and optional `hidden` and `color` (`#rrggbb`; absent or empty for
  none) and sets both: a hidden tag leaves the tag list but still matches a search and a chosen
  tag filter. These are the user's, in `library/user.json` beside favorites, never in an item.
- `library.favorite` takes `{id,favorite}`; `library.rescan` (`{}`) returns `{"items":n}`.
- `library.edit` takes `{id,name,description,tags}` and an optional `color`, as
  `performance.setInfo` does, and writes them into the item's file; a locked library's items
  refuse. If the open Performance is that item, its info changes too.
- `library.copy` takes `{id}` and returns `{"id":…}`: a new item of the user's own with the same
  contents under a new ID, named "<name> copy" when copying one of theirs. A locked library's
  item keeps its name, and its copy records where it came from, as installing it would.
- `library.save` takes an optional `name` and `new`, and returns `{"id":…}`. Save (`new`
  false or absent) writes a Performance opened from the library over its folder (saved
  beside it, then swapped), renamed when `name` is given; Save As New (`new: true`) gives it
  a new ID. Either way, one not in the library goes to a new folder named after it.
  `library.load` takes `{id}`, and `"fresh":true` as `performance.load` does. Both mark the item recently used.

### Sounds

A Sound is a part saved without its seat ([RFC 0021](rfcs/0021-sounds-performances-and-library.md)):
its chain, splits and lanes, its plugins with their state, the wires with both ends inside it,
note-to-parameter mappings inside it, and the controls it owns. Not its input, output, sends,
fader or name in the Performance, nor wires to or from the rest of the graph.

- `parts.saveSound` takes `{part}` and optional `name` and `new`, and returns
  `{id,revision,left}`: the Sound's library ID, the revision written, and a description of
  each user wire that crosses the part's edge and was not saved. Save (`new` false or absent)
  writes the next revision of the Sound the part came from, over its folder, renamed when
  `name` is given; Save As New (`new: true`), or a part from no Sound or one no longer in the
  library, makes a new Sound in a new folder, named `name` or after the part. The part then
  comes from what was saved, unedited. Saving is not an edit and is refused while graph edits
  are staged.
- `parts.loadSound` takes `{part,id}`, or `{sounds:[{part,id},…]}`, up to 32 Sounds each for a part of its own, all loaded in
  one commit or none ([arrangers](developing/arrangers.md#new-sounds-for-some-parts-while-the-rest-play)): the part's chain is replaced with the Sound's, and the
  part takes the Sound's name. The part keeps its input, output, sends, fader and solo. Its
  old plugins go, with every wire, mapping and scene entry on them. Its own
  controls are replaced by the Sound's; a Performance control that targeted one of them moves
  to the Sound's control of the same name, else that target is removed. It returns
  `{"accepted":true,"flagged":[…]}`, describing each wire and control target removed. Notes
  held in the part play on through the old chain until released, and its tails ring out, while new
  notes play the Sound; the old chain is not in `graph.get` and goes by itself (the ring-out rule,
  under `budget.estimate`). With a budget that has no room for both, tails still ringing from
  earlier changes fade out in 150 ms, then the old chain, with a notice in `session.status`.
  It is one step to undo, and refused while graph edits are staged. Loading it again when the library has a newer revision is Update from library.
- Each part in `graph.get` has `from`: `{sound,revision,name,modified}` or `null`.
  `modified` turns true when an undoable step changes the part's chain, splits, plugins, the
  wires and mappings inside it or its own controls, or a parameter of one of its plugins (as
  a graph change, so clients refresh); undoing a model step clears it again. Preset and state
  loads, which are not undoable steps yet, do not set it. Its seat (input, output, sends,
  fader) is not the Sound's and does not. `library.query` items carry their `revision` and content `hash` (as recorded at their last save), and `version`, their document's version (RFC 0052).
- `performance.contents` takes `{directory}` and optional `blocks` and returns `{parts,scenes}`: each part of that
  Performance folder with its `id` there, `name` and `bus`, and each scene's `id` and `name`. A Sound's folder is
  taken too: one part, its `id` 0, and no scenes. With `blocks` true each part also has `blocks`, its engine blocks
  in signal order (those in its splits' lanes included), each `{id,name,plugin,version}`, and the answer has `scene`,
  the ID of the scene it was saved in.
  `performance.import` takes `{directory}` and optional `parts` and `scenes` (IDs from
  `performance.contents`; both absent or empty for all of it; otherwise at least one part,
  and one scene when it has any) and returns `{parts,notes,missingItems}`: the new parts' IDs, each rename or remapped port, each control left as it was here,
  and as `library.install`'s, the model items that Performance's `dependencies.items` name that this device lacks. What comes,
  and how scenes and names are handled, is in
  [RFC 0021](rfcs/0021-sounds-performances-and-library.md#importing-a-performance). One step
  to undo; refused while graph edits are staged.
- `performance.importBlock` takes `{directory,block,part}` (a Performance's or a Sound's folder, a block's `id` from
  `performance.contents` with `blocks`, and a part of the open Performance), optional `scene`, and one place in that part:
  `index` (its chain's length appends), with `split` and `lane` for a lane's chain, or `replace`, the node it takes the
  place of. It returns `{node,notes,missingItems}`: the new node, what went with the one replaced (the user's wires on it,
  control targets on its parameters), and `missingItems` as `performance.import`'s. The block is a plain copy with no link back: its plugin at the
  version it was saved with, its state, parameters, sound item and samples, as saved or, with `scene`, with the parameter
  values that scene recalls, the same in every scene here. Its controls, mappings, wires, sends, role and scenes do not come,
  and it is on whether or not it was. A block that played a sound of a shared instance comes alone, with its own sound. One
  step to undo. Refused, with nothing changed, while graph edits are staged and for a block, scene or place that is not there, a
  plugin or version not installed, samples missing, or no memory for it.
- `budget.set` takes `{cpu}` and optional `memory`: the device's budget ([RFC 0025](rfcs/0025-resource-budgets.md)),
  `cpu` the share of the audio thread's time the plugins may take (0 checks nothing), `memory` in
  bytes (0 or absent: not checked). `budget.estimate` takes an optional `{directory}` (absent: the
  open Performance) and returns `{cpu,memory,fits,seamless,fades,budget,plugins,longest,cores,uncertain}`, each plugin with
  `name`, `plugin`, `cpu`, `memory`, `measured` and `earlier`. `earlier`: a plugin version with no record of its own is priced from the newest older version's records of the same plugin (merged as one version's are), its saved sounds' links to that version's figures followed too; such a plugin shows `earlier` true and `measured` false, until the new version plays and its own record replaces them (an older version never borrows from a newer one). CPU is checked per core (RFC 0025's
  [model](rfcs/0025-resource-budgets.md#the-cpu-model-per-core)): `cpu`, the total, must fit the budget's share of each of `cores`
  audio cores, and `longest`, the costliest part's chain (its plugins one after another in a block), the budget's share of one block;
  `uncertain`: it would not fit, but only by figures from too few blocks, by plugins not yet measured, or by more than its plugins cost at rest (RFC 0025: CPU refuses only past the rest), so it counts as fitting and opening it adds a notice. For the open Performance, `fits` counts it
  alone and `seamless` adds the last Performance still ringing out. For another, `seamless`: it and the open one,
  priced by the notes still sounding, fit the same per-core model together; `fades`: they do not in CPU, but the
  memory is there, so the open one's tail fades out in 150 ms (RFC 0021). The ring-out rule: at a change the open Performance's held and pedaled notes ring out through its own chain, taking no new notes, until silent (at most 30 s with no note held, two minutes with one); the open one is priced at its plugins' rest and their cost per voice for the voices still sounding; total within `cpu` on every one of `cores`, each part's chain within `cpu` of one block. Under overload the load guard gives up a ringing-out voice before any live voice of its tier (RFC 0046). With a budget, opening a Performance over it,
  or adding a plugin that would take the open one over it, fails saying what does not fit. One that
  fits alone but not beside the whole of the last (issue 330, the owner's rule: the new Performance
  loads; held notes ring on only as far as that allows) gives the last up in steps until it fits beside
  what is left: the instances it keeps as they are count once; then, short of memory, the plugins the last
  plays nothing through go, the largest first and only as many as it needs (silent three seconds or asleep,
  and nothing sounding feeds them; short of CPU alone they stay, carried over and kept warm as before, since
  they cost only their rest); then those sounding, the
  least missed first (an earlier change's tail, then the fewest notes held or pedaled, the most memory
  among equals) with what they alone keep busy, each faded out in 150 ms before the new one loads (the
  control thread holds the load that long) and said in a notice; only when none fits beside it does the
  whole of the last go, faded out the same way, and the change opens as a cut (or, short only of CPU with
  the memory there, as `fades` above). `budget.estimate` counts every node of the last but those kept as
  they are; the steps are the load's. A plugin whose
  `oscairn.memory` declaration exceeds what the memory budget leaves is refused before it activates.
  `budget.forget` (no parameters; the `system` permission) lets go of every plugin's measured CPU,
  returning `{forgotten:true}`: each counts at its declared or default estimate until it plays
  again (its measured memory stands, so a plugin so counted shows `measured` true when its memory is
  known), and `measurements.json` is rewritten at once. A Performance not open counts each part at its
  own sound's figures where its saved state was measured here, else its plugin's CPU at the median of
  its sounds' figures (not their most), and a busiest figure unused for over a week wears off by half a
  week ([RFC 0025](rfcs/0025-resource-budgets.md#one-sounds-extreme-figure-2026-11-17)), so one
  sound measured stacked no longer prices every part of its plugin. For estimates a stall or a burst spoiled; an
  impossible figure in the file (a share above the audio time, negative) is dropped when it is read
  anyway, and a file written by an older estimator is discarded.
  While playing, `cpu` is also the shared voice budget's hard limit ([RFC 0018](rfcs/0018-voice-budget-and-stealing.md#step-3-status)):
  past 85% of it the least audible notes fade out to make room for new ones, and `parts.meters` counts them.
  `budget.set` also takes optional memory classes in bytes ([RFC 0025](rfcs/0025-resource-budgets.md#memory-reserved-committed-and-opportunistic)):
  `device`, `system` (the OS, the engine's base and the shell), `floor` (the Performances' floor),
  `margin` and `appCap` (the most apps' own reservations may hold in all); with `device` the memory ceiling is the committed share (device less `system`,
  the apps' reservations and the margin), and `budget.estimate`'s `budget.memory` reports it.
  With them, a Performance that cannot be prepared beside the open one is still prepared, as
  opportunistic data, when memory allows (`performance.prepare` still returns `{"prepared":false}`).
- `memory.alwaysAvailable` takes `{apps:[{app,reserve}]}`: the apps reserved whether they run or
  not; refused (-32005) when the apps added do not fit beside the floor. `memory.launch` takes
  `{app,reserve}` and optional `dropNext`, asked before an app starts, and returns
  `{admitted,offerNext,reason}`: refused with what closing would free, never closing a running
  app or letting committed memory go; `offerNext` when only the committed next entry stands in
  the way, and `dropNext` then lets it go and admits. `memory.closed` takes `{app}`; an app whose
  every connection (`apps.connect`'s) has closed, with none back within 3 s, has its reservation let
  go as if it had been sent; so has an app launched by a connection that closed without sending it
  (a shell killed with its Settings open), unless another open connection launched it too or it has
  a connection of its own.
  **Apps kept in memory** ([RFC 0025](rfcs/0025-resource-budgets.md#apps-kept-in-memory-issue-360)):
  `memory.reserve {reason}` (an app's own connection, for itself; a shell names it with `app`; any
  app may call it, and one naming another app is refused, -32008) marks a running app reserved for
  `reason` (1 to 64 characters: `playing`, `recording`); `memory.unreserve {}` ends it, and it ends
  with the app. Refused (-32005) for an app not running, or past `budget.set`'s `appCap` (bytes in
  all for apps' own reservations, 0 none; a device profile's `compute.reservedAppMemory` in MiB),
  saying so. `memory.lock {app}` and `memory.unlock {app}` are the player's (`system`; refused to
  apps) and end with the app too. `memory.state`'s `running` entries carry
  `reason` (empty when not reserved) and `locked`. A reserved or locked app is never let go for a
  Performance switch or launch. At a switch that does not fit, the order is: the outgoing
  Performance's silent plugins (the #330 steps' first stage), then unreserved, unlocked running
  apps, the least recently used first (by when each was last in front, `apps.front`, or started)
  and only as many as needed, then the steps that cut sounding notes. So a switch the silent
  plugins make room for lets no app go. A switch that kept apps leave no room for even with the
  outgoing Performance gone fails (`performance.load`, -32005) with a message naming them, the old
  Performance staying. The whole sequence is planned first, memory and CPU both judged with the
  planned let-gos counted: a switch refused all the same (the CPU) lets no app go. An app let go
  is dealt with in the background; the switch does not wait for it and admits as if it were gone.
  It is asked on `apps.requested {request, app:"", action, argument}`: `app.save` (argument
  `letGo`) on its main connection, 2 seconds to answer with `apps.answer` (any result; silence is
  a timeout, not a wait); then `app.close` to its host (argument the app), which closes the
  process and answers when it has ended, 3 seconds; then, unanswered and the app's connections
  still open, `app.kill`, 2 seconds. Each wait also ends when every connection of the app has
  closed. Only the device's real memory can hold the load: with an app still ending, a budget
  `available` floor and the system's available memory known (`systemAvailable`; 0 on macOS, never
  waited for), a load whose own estimate would take it below that floor waits, up to 7 seconds,
  until the memory is there, and says so in the notices. An app without a connection of its own
  is neither told nor waited for. `memory.letGo {app, force?}` (`system`) answers at once and
  does the same in the background: refused for a reserved or locked app unless `force`, the
  player's override. It also takes the app off `memory.state`'s `recent`, and for an app that is only
  there (one of the shell's own, or let go before) that is all it does.
  `apps.front {app}` (`system`; the shell's, the Rust UI sends it whenever the app shown changes)
  says which app the player has in front: it is the first of the recent apps, and a running app's
  last-used time is now (a running order count; started is its first). Answers `{front:true}`.
  `memory.shell` takes `{bytes}`: the UI's own resident memory, reserved beside `budget.set`'s
  `system` (which then holds the OS and the engine's base); each UI sends its own when it connects,
  replacing the last, and a budget set later keeps it; refused (-32005) when it does not fit beside
  the system's share, the floor and the margin ([rust-ui.md](rust-ui.md#session-setup)).
  `memory.state` (`{}`) returns `{device,reserved,share,floor,margin,committed,opportunistic,
  available,systemAvailable,shell,running,alwaysAvailable,recent,nextPrepared,nextCommitted}` (`recent`:
  the apps last in front or started, `{app,letGo}`, the most recent first and at most 32, for the app switcher; `letGo` is
  one a Performance switch let go from memory, which stays listed, while a closed or ended app does not; `shell`:
  `memory.shell`'s bytes, within `reserved`, as is the code of the worker binary, which all workers share, counted once): `available` the
  budget's floor for the system's available memory (`budget.set`'s optional `available`, in bytes;
  0 not watched) and `systemAvailable` what the system has available now (Linux's MemAvailable less CmaFree, at
  least 1024; 0 where it is not known). Below the floor, plugin instances kept warm for the next change are let go,
  oldest and largest first ([RFC 0045](rfcs/0045-audio-scheduling-on-small-devices.md#resident-instances-the-agreed-resident-engines)).
  `memory.release` (`{}`) lets go of every instance kept warm now and returns `{instances,bytes}`:
  how many and their resident memory as last read. Apps run in the desktop app today, so a
  reservation is counted, not enforced per app.
- `performance.save` and `library.save` both keep each part's `from`.
- `performance.export` takes `{file}` and optional `editedSounds`, `pinPluginVersions` (default false: when true, sets `maxVersion` equal to `version` on exported plugin package dependencies), and returns
  `{"exported":true,"notes":[...]}`: one [archive](library-archive.md) holding the open
  Performance, every sample its plugins use, every build there is of each CLAP plugin they use,
  and the library Sound of each part still that Sound (with `editedSounds`, also each edited
  part's). `notes` says what was left out: an LV2 plugin (installed on each device, never carried), or one not on this device. It refuses
  a file that exists. Each plugin build carries its publishers' signatures, from `<bundle>.sig`
  beside it or in the store (one that is not over that build is left out and noted). Optional
  `sign`, `{key,items,archive}`, signs with the signing key named (`keys.list`): each item
  with `items`, the whole archive with `archive` ([signatures](library-archive.md#signatures)).
  Nothing is signed unless asked.
- `parts.exportSound` takes `{part,file}`, optional `samples` (default true), `pinPluginVersions` (default false) and `sign`, and returns
  `{"exported":true,"notes":[...]}`: the part as it plays now, one Sound in an archive, as
  `performance.export` packs a Performance and without saving it to the library ([RFC 0048](rfcs/0048-plugin-sdk.md#moving-a-plugins-sound-between-a-performance-a-standalone-plugin-and-a-daw)).
  A part from a library Sound keeps that Sound's ID, name and tags, so importing it where it came from replaces that
  Sound rather than adding a copy. With `samples` false, the samples stay out and each installed asset library they come
  from is named in the manifest's `dependencies`, for the import to fetch; a sample in no installed package is said in
  `notes`. It refuses a file that exists.
- `audition.start` takes `{id}` and, for a Sound, the `part` to try it in; `audition.stop` takes
  an optional `keep`; both return `{"accepted":true}`. `audition.get` (`{}`) returns `{id,kind,part}`
  (`id` empty when none). A Sound plays in the part's place, its chain set aside; a Performance
  opens in place of the open one, which stays loaded and silent while its held notes and tails
  ring out. Stopping puts back what was there, the same plugins with their state, and the tried
  plugins ring out; `keep` makes the tried item the change (a Sound's load is then one step to
  undo). Edits made meanwhile go with the tried item, and so does a save: while a Performance is tried,
  `library.save` writes the tried one, and stopping gives the open one back its own files. While a Sound is tried,
  a save writes the open Performance with it, so what stopping puts back is `unsaved`. Starting another stops the one before;
  opening a Performance keeps it. With a budget set, a Performance that would not fit beside the
  open one is refused.
- Comparing versions ([RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md#comparing-old-against-new)):
  `audition.start` takes optional `versions`, each `{format,id,from,to}`. The tried item's nodes
  playing `id` at `from` then move to the installed newer `to` as `parts.useVersion` moves them
  (state, ports and the publisher's claim checked; there is no `withoutClaim` here), so side `b`,
  playing, is the item at the new versions and side `a` is what it set aside. `audition.switch`
  takes `{side}`, `a` or `b`, and returns `{side}`: the other side takes the notes, the same
  instances as before, neither loaded again; the side switched from rings out. `audition.stop`
  with `keep` on side `b` keeps the item at the new versions, one step to undo, as the move would
  leave it; on side `a` it stops. With a budget set, a compare whose two sides would not fit
  together is refused before anything loads, naming both versions and the memory short ("needs
  both loaded at once, 4 MiB more than is free"); nothing is evicted for it. Refused (`-32602`)
  for an item that does not play `id` at `from`, a version not newer or not installed, or without
  the claim; `audition.switch` with no compare running. While side `a` plays, `library.save` and
  `performance.save` are refused (`-32005`): they would write what was set aside as the item compared. A refused compare leaves nothing
  auditioned. A compared Performance's info, tempo and scene are side `b`'s on both sides.
- **Exports are packages with parts** ([RFC 0050](rfcs/0050-packages-with-multiple-part-types.md#exports)):
  `performance.export`, `library.export` and `library.exportLibrary` write format 4. The export's own
  library part holds its items, their types, handler-kept samples and waveforms and the loose asset
  files they use under `Assets/`. Each plugin they use goes as build parts, every platform's the store has
  (a build the same file for file as another platform's goes once, said in the notes). The required
  libraries of the packages those plugins came from (their init libraries) go as published: every file
  their kept listing names, found here by its hash, so a device with the package leaves them as they
  are; one that cannot be made so stays out, said in the notes. A licenses part holds each asset
  library's and plugin's license texts under its ID. Never an optional part, never a whole asset
  library. Its `dependencies.packages` name those packages at the release installed here, with their
  repository when it is `https://`. Its release is its time (`YYYY.MM.DD.HHMMSSmmm`). Its license is
  its plugins' licenses joined with `AND` (`NOASSERTION` for one not known), and its source is theirs
  when they all name one; plugins under the GPL, LGPL or AGPL from different sources cannot be named
  in one manifest, and such an export is refused. Installed, the export's own library part goes where
  `asLibrary` says; a library part it carries from another package goes in locked.
- `library.export` takes `{id,file}` and optional `editedSounds`, `pinPluginVersions` (default false) and `sign`, and returns the same: a
  library item as it is saved, without opening it. A Performance comes with its parts' Sounds
  by the same rule (from what its file records), a Sound alone, a setlist with every Performance
  its slots name and their parts' Sounds (a slot whose Performance is not in the library goes as
  a placeholder, said in `notes`); with every sample and plugin they
use.
- `library.exportLibrary` takes `{file}` and optional `name`, `setlists` (setlist IDs), `pinPluginVersions` (default false) and `sign`,
  and returns the same: the library as one archive of kind `library`, holding every item of the
  user's own but setlists, and the setlists named (the caller's choice) with the Performances
  their slots name, wherever those are; with every Sound, sample and plugin they use, from any
  library, installed ones included, and only those. Its ID is
  `name` made plain (other characters `-`; `library` when nothing is left), so exporting it again
  makes the next version of the same library ([format](library-archive.md#setlists)). An ID in
  `setlists` that is not a setlist's is refused.

### Setlists

A setlist ([format](setlist-format.md)) is a library item of the type `oscairn.setlist`: listed by
`library.query` (`type` `oscairn.setlist`), edited, copied, deleted, exported and installed as any
other item. Its contents go through these methods, each the whole document:

- `setlists.get` takes `{id}` and returns `{setlist}`: the document as the library keeps it.
- `setlists.save` takes `{setlist}`, a version 2 document, and returns `{id}`. Its `info.id` names
  the user's own setlist to save over, as its next revision (`parent` the one before); otherwise
  (no ID, an ID no setlist of the user's has, or a locked library's) it is a new setlist with a new ID. `info`'s `name`, `description`,
  `tags` and `color` are taken; `revision`, `parent`, `hash` and `origin` are the library's. A
  document that breaks a rule of the format is refused (`-32602`). A request is at most 64 KiB.

`Session`'s own methods are `setlist`, `save_setlist` and `export_library`.

### Libraries

Libraries come as [archives](library-archive.md): a library, an exported Performance or Sound,
or a plugin package (`kind` `plugin`: plugin builds and no items).

- `library.contents` takes `{file}` (an archive, or an unpacked package folder) and returns `{id,name,kind,items,code,signer,license,source}`, each item's `kind`,
  `id` and `name`. `code` is each plugin build it would add to the store (not one already
  there), and `signer` the whole archive's, each `{kind,name,version,platform,status,key,keyName,publicKey}`
  ([RFC 0006](rfcs/0006-packages-and-portability.md#signatures)): `kind` `plugin`, `app` (this
  device's build of an app not installed at that version, below) or `archive`; `status` `trusted` (signed by a key the trust store trusts
  for it: `plugins`, `apps`, or `content` for the archive), `unknown` (signed by no such
  key), `unsigned` or `revoked`; `key` the deciding key's ID (empty when unsigned), `keyName`
  its trust store name and `publicKey` the key itself in hex, as `trust.set` takes it. An archive with a signature that does not verify is refused. `license`
  is its SPDX expression (empty when it names none) and `source` `{url,revision}`, where its
  source is and the exact commit or tag, or `null`
  ([license and source](library-archive.md#license-and-source)).
  The Rust control layer adds `programs`, each `{kind,id,version,name}` with `kind` `plugin` or
  `app`: the plugins and apps the archive holds for this device, each ID once, that may be chosen
  beside its items. It is there only when items and programs come to two or more, and its presence
  says that `library.install` takes `programs`. An item in an optional part carries that part's ID
  as `part`.
  `needs` (#990) is each package the archive's manifest names as a
  [dependency](library-archive.md#package-dependencies), `{id,version,state}`: `version` the least it
  works with, `state` `installed` (a package here satisfies it), `download` (not here, and a
  repository is on, so installing the whole archive fetches it) or `missing` (not here and no
  repository on); an empty list when it names none.
  A plugin's `id` or `version` that is empty or holds whitespace or a control character is refused
  ([the index builder's rule](rfcs/0031-package-repository-and-distribution.md), #505).
- `library.install` takes `{file}` and optional `asLibrary`, `items` (IDs; absent or empty
  for all), `acceptUnsignedCode` and `exactVersions` (default false: reuses an already-installed
  newer sound-compatible plugin version instead of installing or downloading an older duplicate;
  when true, installs the archive's exact plugin and dependency versions side-by-side), and returns `{added,skipped,notes,code,missingItems}`.
  `missingItems` ([RFC 0052](rfcs/0052-models-as-library-items.md#exports-and-imports)) is each
  `{type,id,sha256}` the installed Performances' and Sounds' `dependencies.items` name that no item
  here has with that hash once the archive is in, sorted, each once, at most 4096.
  A whole archive (no `items` or `programs`) that needs packages this device lacks, or has older than
  it needs ([package dependencies](library-archive.md#package-dependencies)), returns `{job}` instead
  while a repository is on: the job fetches them, each with what it needs in turn, then installs them
  and the archive. It is followed with `packages.job`, whose `installed` is the answer above, and ended
  with `packages.cancel`. The archive's code is judged before anything goes in; a refusal for it is the
  job's `reason` and `installed.code`. `acceptUnsignedCode` covers the archive's own code alone: a
  needed package with code from an unknown source is left out. What could not be fetched is named in
  `notes` with why, and the archive installs without it, unless it holds files of a type only a missing
  package declares: the job then fails naming them. Another job running refuses it with reason `busy`.
  When a plugin
  build the items use, not already in the store, is unsigned or by an unknown key, the install is
  refused, naming each, unless `acceptUnsignedCode` is true: the user saw `library.contents`'
  `code` and said yes. A refusal for its code carries `reason` `unknown-source` or `permissions` in
  `data` beside `code`.
  In the Rust control layer `items` brings what each item needs
  ([RFC 0006](rfcs/0006-packages-and-portability.md#choosing-what-to-import)): a setlist its
  Performances, a Performance its Sounds, both the model items, plugin builds, asset libraries and
  samples they name, from an optional part too. Nothing only the other items need is judged or
  installed, apps included, and the first note names what came along. Optional `programs` (at most
  4096 plugin and app IDs) chooses those too, with the asset libraries they need; with it given,
  `items` absent or empty means no items, so `items` `[]` and `programs` of one plugin installs that
  plugin alone. Both empty is `-32602`; an ID the archive does not hold is refused before anything is
  installed. A build part comes whole when one of its plugins is chosen. A later import of the same
  package adds to its record, so one uninstall takes everything.
  A build signed by a revoked key is never installed (noted; what uses it
  opens with a stand-in where it is not installed otherwise). Sounds, Performances and samples
  install whether signed or not. The archive is checked against the revocation list last kept
  from each repository that is on, with no network
  ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#the-revocation-list)): a key that
  signed it or a build in it, its ID and version, or one of its builds for this platform listed
  there refuses it ("refused: <id> <version> was withdrawn by <repository>: <reason>"). An archive
  made for one device may leave out other platforms' builds, never this one's
  ([reading one](library-archive.md#reading-one)). `code` is the signer of each build it judged. As a library its items are locked and keep
  their IDs; installing again adds what is missing, replaces an item whose files differ from the
  archive's with the archive's revision (another version of the library,
  [RFC 0031](rfcs/0031-package-repository-and-distribution.md#updates)), each built beside it and
  swapped in whole, and removes the items the library's last install listed that the archive no
  longer has; the same archive again changes nothing. `added` counts the items put in place, new
  or replaced. The open Performance is not touched, and favorites and the user's copies stay; otherwise they are copied into the
  user's own storage under new IDs, and installing again skips copies still as imported; an item
  the device already has with the same content (by its ID or as a copy of it, from any library or
  archive) is skipped too, what refers to it pointing at it. The
  samples they use go into the user's sample library, and the builds of the plugins they use,
  every platform's, into the plugin store; `notes` names any sample that is in neither the
  archive nor the device, a plugin with no build for this device, and a different build of one
  already installed (kept). A plugin version already in the store is its signers': a build of
  it the archive would add, for any platform, signed by another key (or unsigned, where what is
  here is signed) is not installed, and `notes` names the plugin, the platform and both signers
  ("<name> <version> (<platform>) is signed by <key>, not by <key> (<name>), who signed the
  <name> <version> installed here; it was not installed"); the rest of the archive installs,
  nothing in the store is replaced, and such a build is not in `code` nor asked about. A plugin package installs every build of each of its plugins, takes
  no `items` and adds none (`added` is 0), whatever `asLibrary` says.
- `library.libraries` (`{}`) returns `{libraries}`, each `{id,name,items}`.
- `library.types` (`{}`) returns `{types}`, each item type the device knows
  ([RFC 0023](rfcs/0023-item-types.md)): `{id,kind,name,plural,storage,owner,readOnly}`, `owner`
  the package that declared it (empty for Oscairn's own) and `readOnly` true while that package is
  not installed here as a library. A library archive's `Types/` brings its types
  ([format](library-archive.md)); `library.query` items of such a type carry `readOnly: true` then.
- `library.folders` (`{}`) returns `{folders}`: the folders indexed in place, the user's choice.
  `library.addFolder` and `library.removeFolder` take `{folder}` and return `{"accepted":true}`;
  adding one that is not a folder is invalid (`-32602`). Their files of the item types stored in
  place are listed by `library.query` with `inPlace` and `readOnly` true, and are never moved,
  removed or exported; an app may name only a folder inside the library. A file of a type with
  an extractor ([RFC 0023 step 4](rfcs/0023-item-types.md#indexers-and-extractors)) is read out
  of process in the background and listed once its extractor has answered, its item's `fields`
  then an object of the type's fields it read, each a string (`{"artist":"...","bpm":"120"}`;
  absent when none); one whose extractor fails is listed without, by name and path.
- `plugins.list` (`{}`) returns `{plugins}`: the plugin store ([RFC 0006](rfcs/0006-packages-and-portability.md)),
  each `{format,id,version,name,platforms,bytes,usedBy,open,license,opensStateFrom,soundChanges,claimKey,kept,newest,keptBy}`: the platforms it has builds for,
  their size on disk, the names of the library items that use it, whether the open
  Performance plays this device's build from the store, and the SPDX license expression of the
  plugin package it was installed from (empty when unknown, as for a build installed before the
  store recorded it or one from a library archive). `opensStateFrom` and `soundChanges` are the
  publisher's claim kept at install ([RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md#the-publishers-claim):
  the oldest version whose saved state this one opens, and what may sound different) and
  `claimKey` the public key that signed it; each null when none, and when `claimKey` signed none
  of the version's builds in the store. `kept`: marked with `plugins.keep`; `newest`: the newest
  version of that plugin installed, never offered for removal; `keptBy`: what keeps this version
  installed ([RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md#what-keeps-a-version)),
  each `{kind,name}`: `item` (a library item using it, by name), `open` (the open Performance
  plays it), `undo` (a step of the open Performance's undo or redo history holds it, which `edit.undo`
  or `edit.redo` would put back), `audition` (the Performance or part set aside for an audition, or
  its undo history, holds it, which `audition.stop` puts back), `outside` (a Performance saved outside the library uses it, by folder), `move` (a kept
  move left items at it, or names it as it settles, by its date), `kept`, and `unreadable` (a source
  that could not be read: an item document unreadable, over 4 MB or whose nodes cannot be read as
  the format says, a library folder the user added that is away or cannot be listed, a saved
  Performance's folder on a drive that is away, an unreadable kept move; it keeps every version, as
  nothing says which it needs). Only Performances and Sounds pin plugin versions; other item types
  hold none.
- `plugins.keep` takes `{format,id,version,keep}` and returns `{"accepted":true}`: marks the
  version to keep (or not), in the store's `plugin.json`.
- `plugins.removeUnused` (`{}`) returns `{plugins}`: the preview, each version nothing keeps
  (`keptBy` empty and not `newest`) as `{format,id,version,name,bytes}`. Given `remove` (a list of
  `{format,id,version}`, from the preview), what keeps each is read again just before each one goes,
  and each is removed only when nothing does; each is returned with `removed` and `keptBy` (what
  kept it: the kinds above, `newest`, or `refused` with why `plugins.remove` refused it). Refused
  (`-32005`) while a version job runs. Nothing is removed on its own, ever.
- `plugins.compatibilityReport` (`{open?}`) returns `{plugins,unreadable}`: each plugin version
  Performances and Sounds in the library were saved with that is not installed, or that a newer
  installed version opens ([RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md#when-the-version-is-not-here)),
  each `{format,id,version,name,status,to,opensStateFrom,soundChanges,automatic,items,libraries,nodes}`.
  `status`: `upgradeable` (not here, a newer version opens it or plays it, `automatic`), `missing` (not here, none does) or
  `outdated` (here, and a newer one opens it). `to`: the newest installed version whose publisher
  claims it opens this state, with that claim's `opensStateFrom` and `soundChanges` (null: the same
  sound); all null when none. `automatic`: the version that plays these sounds meanwhile on its
  own, as it is claimed to sound the same or is of the same major version and not older (#988), else null. `items`: `{id,name,kind,library,readOnly,open}`,
  `library` null for the user's own. `libraries`: the read-only ones among them, `{id,name,items,using}`,
  `using` the version chosen for it with `plugins.upgradeItems`, else null. `unreadable`: names of
  items whose document could not be read. With `open: true`, only the versions the open Performance
  is silent for want of, with `nodes` (the silent nodes' IDs) and no items.
- `plugins.upgradeItems` takes `{pluginId,fromVersion,toVersion,format?,scope?,items?,libraries?,
  revertLibraries?,dryRun?,prune?}` and returns `{job,items,pruned}`: moves items to an installed
  newer version that claims to open their state. `format` is `clap` when absent. `scope`:
  `all-user` (every item of the user's own at `fromVersion`) or `selected` (the default: the IDs in
  `items`). It is `versions.move`, so followed with `versions.job` (`job`; null when no item
  is to move), kept, and undone with `versions.undo`; `items` is how many it was given. `libraries` (IDs) has those
  installed libraries' sounds play at `toVersion` on this device, their files untouched;
  `revertLibraries` takes that back, also when `toVersion` is gone. `dryRun: true` changes nothing: its
  job is `versions.plan`'s. `prune: true` removes `fromVersion` once the move is done if nothing uses it (a kept
  move does not hold it: undoing it then wants the version installed again); `pruned` is
  `{removed,keptBy}` here when there was no job, else in `versions.job`. Refused (`-32602`)
  whole, nothing changed, for a version not newer, not installed or without the claim, a library not installed, and
  nothing named; (`-32007`) while a version job runs.
- `plugins.remove` takes `{format,id,version}` and optional `platform` (absent or empty: every
  build) and returns `{"accepted":true}`. A `platform` is one of those `plugins.addBuild` takes.
  It is refused while the open Performance plays the build; items that use it open with a stand-in until it is installed again.
- `plugins.addBuild` takes `{format,id,version,platform,path}`: another platform's build (one
  of `linux-arm64`, `linux-x86_64`, `macos-arm64`, `macos-x86_64`, `windows-x86_64`, not this
  device's) from a file or bundle here, into the store so exports carry it, replacing that
  platform's build. CLAP only. It cannot be loaded here; the device it is for checks its ID and
  version when it loads it.
- `versions.plan` takes `{plugin:{format,id,version},to,scope}` and returns `{job}`: what moving
  library items from that plugin version to the installed version `to` would do
  ([RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md)), changing nothing. `scope` is
  one or more of `items` (IDs), `library` (the user's items whose origin is that library, and that
  library's own), `setlist` (the Performances a Setlist names) and `all: true`. Only a version newer
  than `version` (`-32602` otherwise), installed with a build for this device. One version job at
  a time (`-32007`, `data.reason` `busy`), at most 10,000 items. A job, off the control thread,
  opens each node that uses the plugin at `version` with `to`'s build, each in a worker of its
  own (always, whatever the placement policy; with the worker's memory limit and its 30-second
  reply timeout; refused, `-32005`, when no worker program is found), restores the node's saved
  state, compares its audio and note ports with the document's, and reads its parameters,
  compared with what `version`'s build reads from the same state when that build is here. The
  open Performance's own item, and an item whose folder is outside the data folder or on another
  drive (a move keeps the item as it was by a rename into the data folder's `Moves/`), are
  `refused` with that reason. A job ending (the session going) kills the worker an item waits on.
- `versions.move` takes `{plugin,to,items,withoutClaim?}` and returns `{job}`: the same check for
  the items given (the plan's), then each item that passes is rewritten in a copy: its nodes'
  state saved again as `to` writes it, each node's `plugin.version` and `pathHint` (`to`'s build
  here), the `lock` (this plugin's entries for `version` and `to` replaced by `to`'s builds in the
  store, one per platform, by digest), and a new revision with its content hash. When the job
  ends the copy takes the item's place whole, and the item as it was goes under
  `Moves/<move>/<id>/` in the data folder with `Moves/<move>/move.json` (`{plugin,to,date,state,
  items:[{id,kind,revision,path}],undoing}`, the revision the move wrote, `path` relative to the
  data folder). The journal is written durably (file and folder synced) before the first rename
  (`state` `swapping`), and every step is settled from the disk: a failure ends the job `failed`
  with what was swapped recorded and the rest as it was, and an engine start settles a move or an
  undo a crash cut short, finishing or rolling back each item, so the library always holds every
  item, old or new. The journal is written (`state` `preparing`) before the copies go beside it.
  Moves, undos, forgets and settles hold an exclusive lock on the data folder's `.moves.lock`: a
  move or undo that cannot have it is refused (another process is moving items), and a start that
  cannot have it leaves the settling to that process. `versions.forget` refuses a move whose undo
  was cut short until a start settles it. An item saved while the job ran is left (`savedSince`). Without the
  publisher's claim (`plugins.list`'s `opensStateFrom`, honored only when it covers `version`,
  both versions are dotted numbers, and the key that made it is, at the time of the move, trusted
  for plugins and not revoked in the trust store and signed `to`'s build here and, when any build of
  `version` is installed, one of those) only one item moves, and only with
  `withoutClaim: true` (`-32602` otherwise). With `OSCAIRN_RELIABILITY` `instrument` or
  `pass-through`, refused while the transport runs (`-32005`, "Stop the transport to move
  sounds", `data.reason` `playing`). Nothing moves on its own: no install, update or open changes an item
  (one whose version is not here may play at a newer one, `plugins.compatibilityReport`'s `automatic`).
- `versions.job` takes `{job}` and returns `{state,error,checked,total,items,claim,move}`: `state`
  `running`, `done` or `failed`; `checked` of `total` items so far; each item `{id,name,kind,
  status,locked,nodes,changes,reason}`, `status` one of `movable`, `changed` (`changes` lists
  each parameter that reads differently, `{node,param,name,before,after}`, `before` null for a
  parameter new in `to`, `after` null for one gone), `locked` (a locked library's item: its
  publisher moves it with the library's next version), `noClaim` (would move, but `to` does not
  claim it opens this state), `refused` (`reason`: not in the library, its state does not open in
  `to`, its ports are not the same, `to`'s build is not that version, a worker failure or time
  limit), `moved` and `savedSince`; `nodes` the nodes using the plugin. An item that does not
  use the plugin at `version` is not listed. `claim` is `{opensStateFrom,soundChanges,key,checked}`
  or null (`checked` false: the repository's check is not read yet); `move` the kept move's ID once
  a move is done, else null; `pruned` (only when `plugins.upgradeItems` was asked to `prune`)
  `{removed,keptBy}`, what became of the old version. The copies are put in place when `versions.job` first sees the job
  done, on the control thread.
- `versions.moves` (`{}`) returns `{moves}`: the kept moves, newest first, each
  `{move,date,plugin,to,items,undoable}`, `undoable` while some item still holds what the move
  wrote. Kept until forgotten; nothing forgets them on its own.
- `versions.undo` takes `{move}` and returns `{items}`, each `{id,savedSince}`: each item the move
  wrote and nothing saved since is put back exactly as it was (its folder, state included); one
  saved since is left and stays in the move. A move with nothing left goes.
- `versions.forget` takes `{move}` and returns `{"accepted":true}`: the move's kept items go.
- `trust.list` (`{}`) returns `{keys}`: the trust store ([RFC 0006](rfcs/0006-packages-and-portability.md#signatures)),
  `trust.json` in the data folder, each `{id,key,name,scope,revoked}`: the key's ID (the first
  16 hex digits of the SHA-256 of its 32 bytes, its fingerprint), its Ed25519 public key in hex,
  its name, what it is trusted for (any of `plugins`, `apps`, `content` and `repositories`, a
  package repository's root key) and whether it is
  revoked. `trust.set` takes `{key,name,scope}` and optional `revoked`, adding the key or
  replacing its entry; `trust.remove` takes `{id}`. Both return `{"accepted":true}`. Built in
  beside `trust.json`'s, after them: the official publisher's key (`org.oscairn`, ID
  `b284be6bea2fadb1`), trusted for `apps`, `content` and `plugins`, then the shipped
  repositories' root keys (`packages.repositories`). A `trust.json` entry for a built-in key
  takes its place: `trust.set` revoking it, or the one `trust.remove` writes for the official
  publisher's key, trusting it for nothing (`scope` `[]`), so it stays off. A profile hiding the
  official repository (`packages.setDeviceRepositories`' `hideOfficial`) leaves the official
  publisher's key out. A trusted key never skips a signature check.
- `keys.list` (`{}`) returns `{keys}`, the signing keys in the data folder's `Keys/`, each
  `{name,id,key}`: its name, ID and public key; a private key is never sent. `keys.make` takes
  `{name}` (letters, digits, `.`, `-` and `_`, at most 64, not starting with `.`) and
  returns the new key's `{name,id,key}`; its private key is written to `Keys/<name>.key`,
  readable only by the user. A name already used is refused.
- `packages.findItem` takes `{type,sha256}` and optional `id`, with the `system` permission, and
  returns `{matches}`: at most 16 entries from the enabled repositories' signed indexes, each
  `{repository,package,release,part,id,sha256,exact}`. `repository` is the address used by
  `packages.install`. Exact hash matches come first, then, when `id` is given, same-ID entries with
  another hash (`exact: false`); newest stable, non-yanked releases come first in each group. The
  index builder computes each library part's `typed` entries from the item documents and files.
- `packages.lookup` takes optional `plugins` and `refresh`, with the `system` permission, and returns
  `{job}` like `packages.list` ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#finding-missing-plugins)):
  a job that finds which package brings a plugin, and installs nothing. It is not in `hello`'s capabilities. `plugins` holds at most 4096, each
  `{format,id,version}` and optional `sha256`, its build's digest for this platform; without it, the
  open Performance's plugins that are not here, with the digests its lock holds. The enabled repositories
  are looked in as last read, with no network; `refresh` `true` reads each again first (one that fails
  is looked in as it was last read). `packages.job` then has `lookup`, `{plugins,repositories}`. Each of
  `plugins` is `{format,id,version,sha256,status,reason,detail,candidates}`, matched by the exact bytes of
  format, ID and version. `status` is `installed`; `available`, with `candidates`; `newer`, only a newer
  version (`detail`) being published, which is not offered; `unavailable`, its `reason` being `publisher`
  (nothing shows that the one in the repository `detail` names is the same plugin), `withdrawn` (`detail`
  says why), `platform` or `system` (it needs Oscairn `detail`); `notFound`; or `notRead`, when it was not
  found and an enabled repository has not been read here. A candidate, at most 4 and best first, is
  `{repository,repositoryName,package,version,yanked,publisher,publisherKey,size,installed,checked}`, for
  `packages.install`'s `source`, `id` and `version`; a yanked one is offered with its publisher's reason in
  `yanked`. `checked` says why it may be offered: `publisher`, the publisher of a copy of the plugin
  installed here; or `digest`, when only the locked build can show it: install it with `locked`. Each of
  `repositories` is `{address,name,read,serial,error}`: whether there was an index to look in, and why
  reading it failed.
- `packages.list` takes `{source}` and `packages.install` takes `{source,id}` and optional
  `version`, `acceptUnsignedCode` and `replace`; each returns `{job}` at once and goes on in the engine,
  off its control thread ([RFC 0031](rfcs/0031-package-repository-and-distribution.md)).
  A plugin package that needs asset libraries brings, from the same repository, the newest
  stable version of each this device lacks (or has older than it needs), installed first; the
  job fails when the repository has none ([asset packages](library-archive.md#asset-packages)).
  The code of the package and of each it needs is judged before any of them is installed, so a refused
  install adds none; `acceptUnsignedCode` covers only the package asked for, never one it needs.
  `source` is a folder holding a package repository, or its `https://` (or `http://`) address:
  `repository.json`, `repository.sig`, `index/` and the package files (each release's pieces and
  their list, [RFC 0031](rfcs/0031-package-repository-and-distribution.md#pieces-the-format)) under
  `blobs/<first two hex digits>/<sha256>`, as the
  [index builder](../tools/package-repository/template/README.md) and a static host lay them
  out. From the web, the index this device read last from a repository is kept in the data
  folder's `Repositories/`, by the root's key and the repository ID it gives (so a root that
  claims another repository's ID keeps its own), and used again while the root's `serial` is unchanged, or brought up
  to date by the delta the root names from its serial; package files come from the root's
  `mirrors` in turn, then its `blobBase`, then the address itself, each checked by its SHA-256,
  the next tried when one does not verify, and a download cut short is resumed by the next
  install with a range request. A server error (5xx) is asked again once, a second later; when
  every place fails, the error names each one and its reason. When a known repository's own address fails, its root and
  index are read from each mirror its last root named in turn (at most eight), under the same root key
  and serial rules, and the job goes on as if from the address; when all fail, the error is the address's, then
  "; its mirror <address>: <error>" for each. On macOS this is the system's HTTPS, in a session that keeps
  no cache, cookies or HSTS store on disk; on Linux, libcurl, which
  verify certificates against the system's CA bundle (`https://` and `http://`). A `source` that is a known repository's address (`packages.repositories`,
  enabled or not) is read only with the root key recorded for it: a root with any other key, even
  one trusted for another repository, fails naming both keys' IDs ("its root key is …, not the one
  this device has for it (…)"), and nothing of it is listed, installed or kept, its serial
  included. The snapshot that comes with the app (`packages.preinstalled`) is read only with a
  shipped repository's root key. Any other `source` (a folder, an address not added yet) may have
  any key trusted for `repositories`. Its root key must be in the trust store for `repositories`; the root key's signature
  over the index key, the index key's over the root, the index's, the pieces list's and each
  piece's SHA-256 and size, the manifest's signature by the publisher key the index names (before
  anything large is fetched) and every signature in the release are checked, and a root with a lower
  `serial` than one this device has seen from that root key under that repository ID (kept in
  `repositories.json` in the data folder) is refused; another root key claiming the same ID has
  serials of its own and does not touch these. The revocation list the root names
  ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#the-revocation-list)) is checked by
  its SHA-256 and size and read with it; one missing or malformed fails the job for that repository,
  and one revoking the root's own root or index key refuses the root, as does an index key that a list
  kept from the same root key revoked ("its index key <key ID> was revoked by this repository (<reason>)"). It is kept beside the index
  once the serial is taken. An install takes `version`, or the newest `stable` version that is neither yanked nor withdrawn and
  that this device can install; one needing a newer Oscairn than this one (`requires.oscairn`)
  or bringing plugin code with no build for this device is refused, and so is a withdrawn one, even
  when `version` names it: its version withdrawn by this repository's list, or its publisher's key
  or a key that signed a build in it revoked by this repository's list or the official one's, or a
  build in it revoked by either ("refused: <id> <version> was withdrawn by <repository>: <reason>").
  The release must be the
  one the index names (its manifest's SHA-256) and signed by its publisher's key. Only what every
  platform shares and this device's builds are fetched, one piece at a time into a folder in the
  data folder, after a free-space check for what they restore to and the largest piece once more;
  a zip piece is unpacked entry by entry, the restored tree read by the archive's rules in place,
  and anything refused leaves nothing behind but a download cut short, kept to be resumed. It
  installs as `library.install` installs a locked library (a plugin package's builds into
  the store), under the same rules for code. A different
  build of the same plugin version already here (the user's own, or one installed some other way)
  is kept and noted, unless `replace` is true: the user chose to install the repository's build
  over it, which nothing does on its own. That is refused while the open Performance plays the
  build, as `plugins.remove` is. A package whose ID is installed here from a repository under another
  key (`signers`) is refused, by `library.install` too and whatever `replace` says, until the
  installed one is removed
  ([RFC 0050](rfcs/0050-packages-with-multiple-part-types.md#install-rules-per-kind)).
  One job runs at a time; another is refused with reason `busy`.
  `packages.install` also takes `locked` (the Rust engine only), a list of `{format,id,version,sha256}`: a
  package whose build of one of them for this platform is another one, or that brings none, fails the job
  with reason `other-build`, naming each, before any of its parts is fetched.
- `packages.job` takes `{job}` and returns `{job,state,error,reason,repository,name,claimedName,rootKey,serial,
  packages,package,version,installed}`, and `progress` while an install runs. `state` is `running`, `done` or `failed`, `error`
  saying why; `reason` is `unknown-source` or `permissions` when `state` is `failed` for its code, `canceled` when
  `packages.cancel` ended it, `other-build` when it is not the build asked for (`locked`), empty otherwise. `progress` is `{downloaded,total}` in bytes: those of the blobs here so far
  (a resumed blob's earlier bytes counted) and of all to download as far as known yet. `total` is 0 until the first
  listings are read and grows as they, and each package it needs, name more; both stay 0 for a version 3 release.
  An install (`packages.install`, or `library.install` of an archive that fetches what it needs) also has `title`,
  `steps`, `currentStep`, `totalSteps`, `percent` and `audioPaused`, while it runs and once it ends (#986); a listing
  or a lookup has none of them. `title` is the archive's file name or the package's name. `steps` are each
  `{kind,id,label,version,detail,totalBytes,doneBytes,state}`: first `plan` (`label` `Dependency plan`, `detail`
  `N packages`, `1 package` or `No extra packages` once the repositories' indexes are read), then a `package` for each
  package fetched in the order fetched (`id`, `label` its name, `version`, `totalBytes` its download size from the
  index, `doneBytes` those here so far), and last, for an archive, `import` (`label` what it holds, as `264
  Performances & 368 Sounds` or `Library contents`, `totalBytes` the file's size). The plan comes from the indexes:
  a package a fetched manifest names beyond them is added as it is fetched, and one planned but not needed after all
  is dropped when fetching ends. `state` is `pending`, `active`, `done` or `failed`. `currentStep` (from 1) is the
  first step not done, else the last; `percent` (0 to 100) counts each step alike and the active one by its bytes,
  100 only once every step is done. `audioPaused` is true while the install holds the audio paused: from its start
  until it ends, fails or is canceled, every block is silent and held notes are let go. `rootKey` is the repository's root key once read. `name` is this device's name for
  the repository read, as `packages.repositories` gives it: the one at `source`'s address, or for
  a folder the one with the verified root key; empty when the device knows none. Show a
  repository by `name` alone. `claimedName` is the name its root gives itself, once its
  signatures verify (checked before trust): a claim, which a refusal for an untrusted one shows
  only as such ("it calls itself …") beside its key's fingerprint when offering to trust it. A
  job's errors name the repository by `name`, or by `source` when that is empty. A listing's `packages` are each `{id,name,summary,license,
  publisher,publisherKey,tags,versions}`, each version `{version,channel,yanked,incompatible,
  sha256,size,installed,types,dependencies,withdrawn,exports}`: `incompatible` says why this device cannot install it (empty when it can),
  `withdrawn` is `null`, or `{repository,reason,date}` when a revocation list withdraws it (its
  version by this repository's list, or its publisher's key by this repository's or the official
  one's), `repository` being this device's name for the repository whose list it is; a client
  never offers it,
  `sha256` is its manifest's SHA-256 as the index lists it (`manifest.sha256`, the package's identity),
  `size` and `installed` are this platform's download and installed bytes (the index's `common`
  and this platform's `platforms` figures together), `types` how many
  items of each type (`oscairn.performance`, `oscairn.sound`, `oscairn.asset`) and plugins of each
  format (`clap`) it holds, and `dependencies` the packages it needs, each `{id,version}` (the
  least version), as the index's `requires.packages` names them. `exports` lists its
  [ready-made archives](rfcs/0031-package-repository-and-distribution.md#ready-made-archives-per-platform),
  each `{platform,address}`: one per platform with builds that has one (the index's `noExport`
  leaves out the rest), or one with an empty `platform` for a package with no builds, its
  `address` `<repository address>/exports/<id>/<version>/<file name>`, to open in a browser; empty
  when the version has none, or listed from a folder whose web address the device does not know
  (a copy of a known repository uses that repository's address). An install's
  `package` and `version` say what it chose and `installed` is what `library.install`
  returns, for it and the packages it needs together, with `dependencies`: each package it
  installed first because the package needs it, `{id,version}`, in the order installed, and for an archive's
  job (`library.install`) `missingItems` when there are any. An install refused for code from an unknown source has `installed.code` too: each
  build's signer, with the `publicKey` to show the user and trust with `trust.set`. A listing's
  `publisherKey` is the key's ID only, as the index carries no public keys; the public key is
  in the package's signatures, which a listing does not fetch. An install unpacks off the
  control thread; asking about it once it has unpacked moves it into place.
- `packages.cancel` (`{job}`) stops an install (`packages.install`, `packages.addPart`, `library.install`'s job) the user canceled and returns
  `{accepted:true}`: nothing is installed, what it staged and downloaded is removed, and `packages.job` then says `failed`
  with reason `canceled`. A job that ended already is left as it ended, and so is a listing; one the device does not know
  is `-32602`.
- `packages.installed` (`{}`) returns `{packages}`: the packages installed on this device
  ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#several-repositories)), each
  `{id,version,kind,repository,sha256,signers,otherBuild,withdrawn,dependency,name}`: `name` is what to show (a
  library's name, a plugin package's product name; for a plugin package recorded before records carried names, its
  first plugin's), `kind` is `plugin`, `asset` or
  `library` (installed as a locked library), and `repository` the address of the repository it
  came from, empty for one installed from a file. `sha256` is the SHA-256 of the manifest of the
  release it was installed from (its `library.json`, the package's identity), from a repository,
  a file or a package folder alike, so a client can tell the repository's build from another with
  the same ID and version by comparing it with the listing's `sha256`, and a ready-made archive
  installed by hand counts as the repository's release; `signers` the IDs of the keys that signed
  that archive. Both are empty when not known: installed before installs recorded them. `otherBuild`
  is true when the install kept a different build of its plugins already here, so what is
  installed is not that archive's; its `sha256` and `signers` are then empty. `withdrawn` is `null`,
  or `{repository,reason,date}` when the revocation list last read from the repository it came
  from withdraws its version or revokes a key in `signers` or a plugin build of it that is here, or the official
  repository's revokes such a key or build: a client tells the user ("<name> <version> was withdrawn by <repository>: <reason>")
  and offers to remove or replace it. Nothing removes or disables it. `dependency` is true for an
  asset library installed only because a package needed it, not by hand ([RFC
  0009](rfcs/0009-sound-assets-and-dependencies.md)). Each install records its package in `packages.json` in the data folder: from a
  repository, or by `library.install` a plugin or asset package or one installed as a library (a
  copy into the user's own storage installs no package). Removing what it installed
  (`packages.uninstall`, `plugins.remove`, `assets.uninstall`, `assets.collect`, `library.uninstall`) removes the
  record. Plugin packages install side by side, so one is listed once for each version still
  installed. From a file, a library has an empty `version` and a plugin package its first
  plugin's. What was installed before installs were recorded is listed where it can be told: an
  asset library at its version and a locked library with an empty `version`, neither with a
  repository; a plugin package is not, as nothing says which plugins it held.
- **Libraries and packages.** Everything installed is a package: one archive, one ID, one row in
  `packages.installed`. Its `kind` is decided by the archive's manifest and how it was installed, never by
  the file types found in it: `plugin` and `asset` are the manifest's own `kind` (a plugin package holds
  only plugin builds, an asset package only files plugins read), and `library` is any other archive
  installed as a locked library, whatever it holds: Performances, Sounds, samples, waveforms, item types,
  and the plugin builds its items use. Such an archive is one package and one row; its parts are not
  listed apart. Only what is published as a package of its own is a row of its own, as an engine's init
  library is beside the engine's plugin package. (An archive copied into the user's own storage installs
  no package. The plugin builds a library archive carried go into the plugin store and stay there when
  the library is removed: `plugins.list`, `plugins.remove`.)
- **Packages with parts** (package format 4, [RFC 0050](rfcs/0050-packages-with-multiple-part-types.md)).
  `core/package/rust` reads them; a version 3 archive is refused (#541).
  `library.contents` of one returns `kind` `package`, `format` 4, `release` (the package's own version) and `parts`, each `{kind,role,id,version,name,platform,items,size,installed,here}`:
  `kind` `build`, `assets`, `library`, `licenses` or `app`, `role` `required` or `optional` (only a library part
  may be optional: an example library), `items` a library part's item count, `installed` the bytes it
  installs and `here` whether the archive holds it (an archive made for one device leaves out other
  platforms' builds); an app part also carries `status`, how its publisher was judged when installed
  (`trusted`, `unknown` or `unsigned`; empty when not judged, as in an archive's contents). Its `items` and `code` are those of the parts it holds. `library.install` and
  `packages.install` take an optional `optional`, the IDs of the optional parts to install: absent, from a
  file every one the archive holds, from a repository the ones its last install chose (a part new since
  then is left out) or, for a first install, every one. Required parts always install, in order: asset
  libraries, this device's builds (from a file, every platform's build the archive holds), the required
  libraries, then the optional ones chosen. A part already here as it is (the same listing, the same
  build) is left. An install or update is all or nothing: a failure at any step removes what it added
  and puts back every asset library, plugin version, locked library and `packages.json` it changed, so
  the device is on the old version whole. An asset library is shared:
  it is installed only under the key that signed the package that installed it first, so another
  publisher's of the same ID refuses the package, naming both keys; the same ID and version with another
  listing is refused ("one version has one set of files"); one newer here is kept, and said, never
  downgraded. A locked library is owned the same way, its key and version kept in `Libraries/<id>/signer`:
  another key's library of that ID, or an older version unless `replace` (the user chose it), refuses the
  package when the library is the package's own, and is left out with a note when the package only carries
  it (an init library). One installed unsigned, as an export's init library, goes to a signed package of
  its ID only with `replace`. A copy the same as what is here (one version, one listing) is left as it is and
  never changes the owner. A library installed before owners were kept is owned by the signer
  `packages.json` recorded for it. A version 3 archive's asset library is held to the same rules, and so is
  every other version 3 archive installed as a locked library, whatever kind it names. A part
  of a kind this device does not know refuses the whole package ("a system update may
  read it"). A required library holding a Performance that needs an item only an optional part holds is
  refused. From a repository (index version 2) the job fetches the manifest and its signature first, then
  the listings of the parts this device needs, then, once there is room for what is left and what it
  installs, only the blobs it lacks into `.download/` in the data folder, each checked as it arrives and
  resumed by the next attempt; parts this device has are not fetched. The cache holds one package's
  downloads: it is cleared once the install succeeds or is canceled, before another package's install, when the
  reader refuses what is in it (but not for want of room), and when nothing was added to it for 7 days (checked when the library is read and as an install starts). The Rust
  control layer fetches up to 4 blobs at once from the web (one from a folder), and copies a file or a chunk this device
  has, in the asset store or in an installed part by its kept listing, instead of fetching it, checked by its hash. Each part's listing is kept in `Parts/<sha256>.json`. A plugin's asset libraries
  that the package does not carry come from the newest stable release of a package in the same
  repository carrying them. `packages.list`'s versions gain `parts` (the assets and library parts, with
  `size`, without names or platforms; absent for a version 3 release). `packages.installed` lists such a
  package as `kind` `package` at its release, with the `parts` it holds (only such a package has `parts`); its parts are not rows of their own. An app part carries `status` as `library.contents` does: `trusted`, `unknown` or `unsigned` from its installed record (empty for one installed before the judgment was kept). `packages.json` is
  then version 2. `packages.addPart` (`{id,part}` and optional `grant`, from the trusted client only, as for `packages.install`) adds an optional part to an installed package from the
  repository it came from, at its installed release, fetching only that part, and returns `{job}`
  (refused for a package installed from a file: install the file again with the part chosen).
  `packages.removePart` (`{id,part}`) removes an optional part alone: its library goes, the user's copies
  and edits stay, and the choice is remembered for updates. Removing the package (`packages.uninstall`)
  removes its libraries and builds, and each asset library it carries unless another package carries it
  or something uses it.
  Its answer is `{accepted:true,warnings?}`. `warnings` names each saved Performance or Sound whose
  `dependencies.items` is satisfied at load-rule steps 1 or 2 by an item in the removed part, each
  `{kind,id,name}` with `kind` `performance` or `sound`. One removed by the same request is not named.
  Nothing is refused; another remaining copy that is the load-rule pick suppresses the warning.
- **Apps in packages** ([RFC 0022](rfcs/0022-apps-and-requests.md#packaging), #156). An `app` part
  installs this device's build only, after the libraries: into `Apps/<id>@<version>/<platform>/` in the
  data folder, the program its `app.json` names for this platform made runnable and nothing else (a
  package keeps no file modes), with `Apps/<id>@<version>/installed.json` written last (`{listing,name,
  installed,key,status,permissions,confirmed}`: the one key the install was judged by, empty when unsigned,
  how that signer was judged (`trusted`, `unknown` or `unsigned`; absent in records written before it was
  kept), the permissions granted, and when the person confirmed them, in seconds since 1970); the whole version folder is then read-only, and one without `installed.json` is
  an install cut short. The app's data folder `AppData/<id>/` is made and bound to that key
  (`AppOwners/<id in lower case>`). Nothing runs at install. Its build is judged as code against the
  keys trusted for `apps` (a key trusted for plugins only is `unknown` for an app): unsigned or unknown
  refuses the package, naming it with any such build, unless `acceptUnsignedCode`; a revoked key's
  refuses it whatever the answer. The permissions its `app.json` asks for (each one the permissions
  below know, else refused) are recorded with its part in `packages.json` (`permissions`), and the
  apps' host grants those, never what the folder's `app.json` says. Also refused, nothing installed:
  the same version here with another listing ("one version has one set of files"); a version equal in
  value to one here under another name (`2.0` beside `2.0.0`); a version older than the newest here; an
  update not signed by the key that installed the newest version here, or signed by it while that key
  is not trusted for `apps` now (co-signatures count for nothing; a version installed unsigned takes no
  update); an ID that differs from an installed app's, or from kept data's, in case alone; an ID
  that names a Windows device (`nul`, `com1` ... before the first dot); a version whose `installed.json`
  cannot be read; and a first install when `AppData/<id>/` holds data bound to another key, or data no
  install recorded. `apps.removeData {app}` (`system`) removes such kept data and its binding, answering
  `{removed}`, by the exact ID only; refused (`-32005`) while the app is installed (under any case) or runs. The same version as here is left
  as it is. An update goes in beside the versions here, which the running app keeps
  using; the apps' host starts the version the record names at the app's next start, on trial while an
  earlier version is kept, and says how that first start went: `apps.started {app, version}` (`system`;
  it ran 5 s, or ended of itself with exit 0) removes every other version, `apps.failed {app, version}`
  (it ended otherwise first) removes this version and makes the newest left the app again, its
  package's record naming that version and its grants. Each answers `{version}`, the version kept, and
  is refused (`-32005`) unless `version` is the newest here, `apps.failed` also when it is the only one
  or the earlier version's record cannot be read. The data folder is never rolled back. A failure at
  any step of the install (the injected step `apps` included) removes the version it put in. Before
  each install, removal, list of installed packages and trial report, what was cut short is swept:
  folders being removed and versions without `installed.json`; a complete version never, and nothing
  while `packages.json` is missing or cannot be read. Where several packages carry one app, the newest
  version any of them names is the app the host starts, with that record's grants. Removing the package (`packages.uninstall`)
  removes every version of its apps and keeps their data folders, still bound to their publisher's key,
  unless `withData`; a link at `AppData/<id>` is removed, never followed. The host stops an app whose
  version folder is gone while it runs.

  What an app may do is the person's to confirm (#710). A first install of an app, and an update asking
  for a permission the newest version here was not granted, go in only when the install's `grant`
  (`library.install`, `packages.install` and `packages.addPart`: `{<app ID>: {version, key, permissions}}`) holds every
  permission the app asks for, given for that app's version and signing key as the refusal showed them
  (`version`, and `publicKey`, empty when unsigned): a yes for one version or key installs no other;
  otherwise the install is refused, nothing installed: "the app <name> <version> waits for
  you to confirm what it may do; install it from the install prompt" (`-32005` from `library.install`
  with `data` `{reason,code}`; a `packages.job` failed with `reason` and `installed.code`), unless code
  of an unknown source other than the app's waits for its own yes first. `reason` is `permissions` for
  that refusal and `unknown-source` when code from an unknown source (unsigned or by a key not trusted)
  must be accepted first. `code` then lists each app as `kind` `app` with `id`,
  `permissions` (what it asks for) and `granted` (what the newest version here was granted; `null` for a
  first install). Only the trusted client gives a `grant`: from an app's connection it is refused
  (`-32008`), so no app consents for itself or another. The Rust UI asks before such an install with
  the app's name, its publisher and whether its key is trusted (an unknown or unsigned publisher marked),
  and each permission in the words below; `system`, `network` and `background` are then asked one by one,
  and declining any page installs nothing. Names from the package (the app's, its key's) are shown on one
  line, without control characters or characters that reorder or hide text, and cut past 40 characters,
  beside the app's ID. Each try of a package whose dependency carries an app too carries every yes given
  so far. The person's yes to an app of an unknown publisher is also the
  yes to its code (`acceptUnsignedCode`). The words are `PERMISSIONS` in `ui/src/apps/prompt.rs`, which a
  test holds to this table and to the engine's permission lists:

  | Permission | Heading | In the install prompt, it may |
  | --- | --- | --- |
  | `play` | Play | play notes, start and stop the transport, change scenes and move the Performance's controls |
  | `edit` | Edit | change the open Performance: its parts, sounds, routing and parameters |
  | `library` | Library | read and change your library: Sounds, Performances, setlists and samples |
  | `system` | System | change the device itself: install and remove software, trust keys, and set up audio and controllers |
  | `controls` | Controls | use the knobs, buttons and pads while it is in front |
  | `midi` | MIDI | receive MIDI from the device's inputs and send MIDI to its outputs |
  | `audio` | Audio | add its own sound to what you hear |
  | `background` | Background | keep its controls, MIDI and sound while another app is in front |
  | `network` | Network | connect to your network and the internet |
  | `files` | Files | read your library's files, and drives and folders you choose |
- `packages.removal` takes `{id}` and optional `version` (absent: every installed version of the ID, as
  plugin packages install side by side) and says, changing nothing, what removing that package means:
  `{package,dependents,unused,warnings?}`. `package` is `{id,version,kind,name,bytes}` (`version` empty when
  several are meant; `bytes` its size on disk). `warnings` has the same meaning as for `packages.removePart`,
  over the target package's library items; it is omitted when empty. `dependents` is what needs it, each
  `{kind,id,name,version,items}`: `library`, an installed library whose dependencies name it or whose
  items use its plugins or files, with `items` the number that do (0 when only its dependencies name
  it); `plugin` or `asset`, another package that needs it (an asset library's plugin package; `items`
  0); `own`, the user's own Performances and Sounds that use it, counted in `items` with up to five
  names in `examples` (`id`, `name` and `version` empty), a Performance saved outside the library
  counted too, by its folder; `open`, the open Performance, and `warm`, an instance kept warm
  (`memory.release`), each with only a `name`. `unused` is its dependencies, direct and through them,
  that nothing would use once it is gone (no other installed package, no library item of any library
  or the user's own, not the open Performance), each `{id,version,kind,name,bytes}`, in an order that
  removes each after what used it. What uses a package is read from what the device records: each
  package's `dependencies.packages`, a stored plugin's asset libraries, and each library item's
  document (its plugins by format, ID and version; its asset references by library or content). An
  item that cannot be read counts as using it. Not known, so not counted: which items use a library's
  samples and waveforms (they are kept by content in the device's own packs, for every library alike),
  and anything outside the library and the saved Performances the engine has recorded. Unknown ID or
  version: `-32005`.
- `packages.uninstall` takes `{id}` and optional `version`, `withUnused` (`true`, or the IDs to remove
  from `unused`), `evenIfUsed` and `withData` (an app it carries loses its data folder too), and returns `{removed}`, each `{id,version,kind,name}`. It removes the
  package by its kind's removal (`plugins.remove` for every build of each plugin of a plugin package,
  `assets.uninstall`, `library.uninstall`), so files, links and the record go as those make them go, at
  once, on the control thread as they do. It is refused (`-32005`, nothing removed) naming the dependents
  when there are any, unless `evenIfUsed` is true: then items that use a removed plugin open with a
  stand-in until it is installed again, and a library that needed it stays. It is always refused while
  the open Performance uses the package or an instance of its plugin is kept warm (open another
  Performance; `memory.release`), or while an app it carries runs (holds a connection of its own on the
  local transport: "<app> is running; close it before removing <package>"); one of `unused` carrying
  an app that runs is left. `unused` is reckoned again at the removal, and one named in
  `withUnused` that something still uses is left and not in `removed`. A preinstalled package is removed
  like any other and does not come back at the next start or the next release, only after a reset that
  clears the data folder ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#preinstalled-packages)).
- `packages.preinstalled` (`{}`) returns `{state,release,error,job,packages}`: the packages that
  come with this release ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#preinstalled-packages)).
  The app ships a repository snapshot (`Contents/Resources/Preinstalled` in the macOS app,
  `Preinstalled/` beside the programs elsewhere): a repository's signed root and index, as
  published, and the archives of the packages it preinstalls. At the engine's first start with a
  data folder that has not run it for this `release` (the version with its pre-release label),
  each package whose archive the snapshot holds is installed from it, offline, one package job at
  a time, as `packages.install` would from that folder: every signature, hash and the serial are
  checked, and code is judged against the trust store as always. `state` is `none` (nothing to
  do at this start), `running` or `done`; `job` is the package job running (ask `packages.job`
  about it), else 0. Each package is `{id,name,version,state,error}`, `state` one of `waiting`,
  `installing`, `installed`, `kept` (installed already at any version: left as it is, and updated
  the normal way), `removed` (preinstalled by an earlier release and removed since: not installed
  again) or `failed` (`error` says why, as "`<name>` was not set up: ...", and code from a
  publisher this device does not trust as "its signature is not from a publisher this device
  trusts"; tried again by the next release, not at the next start).
  `error` says why the snapshot could not be read at all (an older serial than this device has
  seen, an untrusted root), or which packages failed, ending "The Library's Catalog can install
  it." `preinstalled.json` in the data folder
  records each release that ran it and each package it installed or found installed. Asking moves
  it on, as the engine's service tick does.
- `packages.repositories` (`{}`) returns `{repositories}`: the package repositories this device
  knows ([RFC 0031](rfcs/0031-package-repository-and-distribution.md#several-repositories)), each
  `{address,name,key,id,origin,enabled}`: its address (a folder's full path, or https://, kept
  without a `/` at the end), name, root key (hex) and that key's ID, where it comes from
  (`official`, `device` or `user`) and whether it is on. `name` is this device's name for it, the
  one to show it by: the official one's built in, a device one's from the profile, a user one's as
  `packages.addRepository` was given it (Settings gives the name its root claims). A name that
  reads like one listed before it, letter case and spaces aside, is listed with ` (key <its key's
  ID>)` after it, or ` (<address>)` when the two have the same key, so no two read alike and a
  repository the user added never shows as `Oscairn`. The official repository,
  `https://packages.oscairn.org` (root key `6a7eceba…0841`, ID `6a2dd1acf4d4e23c`), is always
  listed first; `device` ones are those the device's image ships (its profile's `repositories`),
  then the user's. The official and device repositories' root keys are trusted for
  `repositories` only, built in: `trust.list` lists them without their being in `trust.json`, and
  a `trust.set` entry for the same key (one revoking it) takes their place. Neither trusts a
  publisher's key for `plugins`; only the official publisher's key is built in for that
  (`trust.list`), and hiding the official repository leaves it out.
- `packages.addRepository` takes `{address,key}` and optional `name` (default: `Repository` and
  the key's ID): an https:// (or http://) address or a folder's full path, and its root key,
  which the user has been shown by its fingerprint (as `packages.job` gives a refused listing's
  `rootKey`). It trusts the key for `repositories`, beside anything else it is trusted for (a
  revoked key is refused), and lists the repository, on; adding an address again replaces it.
  An address the device ships is refused. Nothing adds a repository but this call.
- `packages.removeRepository` takes `{address}`: only a `user` one. The official and device
  ones are refused (they can be turned off, not removed). Its root key's trust for
  `repositories` goes with it, unless another listed repository has the same key.
- `packages.enableRepository` takes `{address,enabled}`: turns any listed repository on or off.
  What the Library offers to install comes from those on. Kept by address in
  `repositories.json` in the data folder, with the repositories added and the serials seen.
- `packages.setDeviceRepositories` takes `{repositories}` (each `{address,key,name}`) and optional
  `hideOfficial`: the app sets them from its profile at each start; they are not kept. With
  `hideOfficial` (heavily discouraged) the official repository is off until turned on; it is
  never removed; and the official publisher's key is not built in (`trust.list`). Each of these four returns `{"accepted":true}`.
- `library.uninstall` takes `{library}`; `library.delete` takes `{id}`, any item's. Its answer is
  `{accepted:true,warnings?}`, with the same saved-Performance/Sound warnings as `packages.removePart`.
- `library.query` items carry `library`: the installed library holding them, locked, or empty
  for the user's own, and, with a budget set, `unfit` when it does not fit this device: why, from
  its plugins' estimates ([RFC 0025](rfcs/0025-resource-budgets.md#status)); absent when it fits.
  An item also carries `missing: true` when it names a plugin build (an exact version) that is not
  installed, so it would open with a stand-in; absent when every one is here or played by a newer
  version that sounds the same or was chosen for its library.
  An install's `notes` say each item that does not fit. Saving over a locked item, a Performance by `library.save` or a part's
  Sound by `parts.saveSound`, makes a new one.
- `parts.useVersion` takes `{plugin:{format,id,version},to,nodes?,withoutClaim?}` and returns
  `{revision,changes}`: the open Performance's nodes playing that plugin at `version` (all of them,
  or those in `nodes`) move to the installed newer version `to`
  ([RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md)). Each node's state, saved
  now, is first opened by `to`'s build apart from the graph (in a worker of its own, as a library
  move does, and compared with the playing build opened the same way), its audio and note ports compared and
  its parameters read; only when every node passes is each replaced by `to`'s build with that
  state, as one edit, which `edit.undo` takes back with the old instances; all or none: a
  replacement failing puts back every node already replaced, with no step. `changes` lists the
  parameters that read differently, as `versions.job` does. Refused (`-32602`) for a version not
  newer or not installed, a node not playing the plugin at `version` (a stand-in for a version that is
  not here counts as playing it, `changes` then listing nothing for it; one whose state was refused does not), a node
  sharing an instance with other parts, and without the publisher's claim unless `withoutClaim`;
  (`-32005`) when a node's state does not open in `to` or its ports differ, nothing changed. Save
  writes the moved Performance.
- `parts.fromSound` takes `{id}` and returns `{part}`: a new part listening to every key,
  playing to the first output, with the Sound loaded.

`Session` has the same calls as methods (`library.rs`, `performance.rs`, `export.rs`, `packages_install.rs` and
`packages_uninstall.rs` in `core/control/rust/src/session/`). Errors use
`-32005`; malformed arguments `-32602`.

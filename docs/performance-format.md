# Performance format, version 14

A Performance saves the graph, all prepared sounds and their MIDI-channel assignments,
plugin settings/state, its wires and parts ([RFC 0011](rfcs/0011-performance-ui-and-editors.md)),
parameter mappings, sequencer parameters, tempo and clock source. **Save, reopen, import and export use the same data
model.** The machine-readable contract is [performance.schema.json](performance.schema.json),
using JSON Schema draft 2020-12. JSON matches our existing control and theme contracts,
has explicit types and broad tooling, and needs no YAML implicit typing/aliases or XML
object mapping. Plugin-owned state remains opaque; it need not be JSON.

The current implementation saves a folder. Move/copy the entire folder to export/import it;
open it through the desktop **Performance → Open Performance…** menu. **Save Performance As…**
writes a new `.oscairn` folder and refuses to overwrite an existing one. The suffix is
a desktop naming convention; the reader recognizes the manifest, not the folder name. Preparation and file I/O use
the separate engine's control thread, outside the UI and audio threads. These menu actions
require the separate engine.

## Folder and manifest

```text
My Performance/
  performance.json
  nodes/
    node-1/
      snapshot
      state/                 # when the plugin provides complete state
        plugin.id            # CLAP identity
        state.clap           # opaque CLAP/native snapshot
    node-2/
      snapshot               # parameters, or a prepared-instance pool index
      0/state/...            # each prepared hosted instrument has its own snapshot
      1/state/...
    node-3/                  # the first node of an engine parts share (RFC 0021)
      snapshot               # its own values, as parameters
      engine/snapshot        # the shared instance's whole snapshot
      engine/state/...
    node-4/
      snapshot               # another node on node-3's engine: its own values
```

LV2 state directories contain `state.ttl` and the files its state names as `assets.tsv`, asset
references resolved through the store ([RFC 0009](rfcs/0009-sound-assets-and-dependencies.md),
listed in the node's `assets`); a state saved without a store holds materialized copies. CLAP state is preserved
as supplied by the plugin; the host cannot discover external sample paths hidden inside
an arbitrary CLAP state blob. A plugin whose state is not self-contained may still require
its original sample library. Plugins that declare their files through
`oscairn.asset-dependencies`, such as a sampler, store asset references instead
([RFC 0009](rfcs/0009-sound-assets-and-dependencies.md)): the files stay in their libraries.
Package-managed dependency resolution remains planned in [RFC 0006](rfcs/0006-packages-and-portability.md).

Required top-level fields:

| Field | Meaning |
| --- | --- |
| `format`, `version` | Exactly `oscairn.performance` and integer `14` (version 6 added `assignments`; version 7 names controls by their device groups, `fader:N` replacing `slider:N`; version 8 adds each assignment's `part`, for a Sound's own; version 9 adds each part's `midiOut`; version 10 adds the `key` and each part's `key`; version 11 sums controls on one destination around its `base`, adds the `db` and `power` curves, the `aftertouch:N` and `breath:N` controls, the switches' fixed `button:N`, the `master` level and pan, each node's optional `role`, an asset's `optional`, and the `panic` assignment; version 12 adds each node's `sound`; version 13 gives a node sharing an instance its instance's main output port's ID whatever its bus, and lets a node saved with `"sound":null` share an instance as it is read; version 14 adds `dependencies.items`, the nodes' model item references without repeats, sorted by type, id and sha256, at most 4096; earlier versions are refused) |
| `info` | What the library shows ([RFC 0021](rfcs/0021-sounds-performances-and-library.md)): `id` (made at the first save, kept by every later one), `name` (the folder's name when none is set), `description`, up to 32 free `tags`, `color` (`#rrggbb`, or empty for none), and `revision` (made at every save) and `parent` (the revision it was saved over; empty for the first), and `hash`: SHA-256 of the contents, over the document without its info block followed by each file under `nodes/` by path with its own SHA-256, in path order. Names, tags and revisions are not contents. Equal hashes mean equal contents; the ID stays the identifier. `origin`: for an item imported into the user's own storage from a [library archive](library-archive.md), the archive's ID, the item's ID there and this copy's content hash as imported; `null` otherwise |
| `dependencies` | The nodes' item references and their `itemChoices` as `{type, id, sha256}`, without repeats and sorted by type, id and sha256, at most 4096 ([RFC 0052](rfcs/0052-models-as-library-items.md)). A save writes it; a reader refuses a missing list or one that differs from the nodes' item references |
| `transport` | Tempo and `internal` or `midi` clock source |
| `audioInputs`, `audioOutputs` | Required logical graph ports: ID, channels, flags |
| `nodes` | Local key, display name, plugin identity/version, path hint, shared engine key, expected audio/note ports, and `enabled` (false: switched off, as scenes do; it takes no notes and no sound), and optionally its `offMode` (`bypassTrails`, `bypassNoTrails` or `silent`: what it does when off, absent: the default where it is placed, `bypassTrails` in a series chain and `silent` in a split lane, on a bus or send, or on a user wire branch) and its `role` ([RFC 0016's node roles](rfcs/0016-effects-suite.md#where-the-effects-go): `insertion-a`, `insertion-b`, `part-eq`, `reverb`, `variation`, `master-effect`, `master-eq` or `arpeggiator`; absent: none), and its `sound` (below: `null`, or its `channel` and `bus` on a shared instance), and optionally its `itemChoices` ([RFC 0052](rfcs/0052-models-as-library-items.md#models-for-some-modes): for each item picker with a filter, its last choice per value of the filter parameter, `{picker, value, type, id, sha256}`, at most 64, no picker and value twice; absent when none), in a Sound too |
| `wires` | Audio and note wires: owner (`part`, with its part ID, or `user`), source and destination node and audio port, explicit channel pairs or none (the channel rules), the source's level, pan, mute and solo in the destination's Mix, a note wire's zones, and `enabled` (false: switched off; a note wire takes no new notes, an audio wire is silent) |
| `parts` | ID, name, input (`notes` with its zones, device rules (selectors, resolved against the devices of the machine that opens it), `maxNotes`, `reserve` and `priority` ([RFC 0018](rfcs/0018-voice-budget-and-stealing.md#step-2-status)), `receive`: whose pedals the part takes, an object naming a pedal class, `sustain` (CC 64), `sostenuto` (CC 66) or `soft` (CC 67), or another standard controller the same way: `pitchBend`, `modulation` (CC 1), `breath` (CC 2), `foot` (CC 4), `expression` (CC 11), `portamento` (CC 65) or `aftertouch` (channel and key pressure), from any device (the built-in lever included), with `"all"` (every connected device's pedal, whichever device the part's notes come from: the instrument's own pedal holds a part played from a second keyboard; the default, and what a class left out means), `"none"`, or `"own"` (only the pedals of the devices the part takes notes from, as a MODX does); applied at the part's input before its first plugin (a note effect too); with several pedals the part is held while any of those it takes is down. Optional in a file (absent: `{}`); a save writes it always, with only the classes not at `"all"`. A converter writes `{"sustain":"none","sostenuto":"none"}` for a part whose source receives neither. Applied by the engine core's note router (`NoteZones::takesPedal`); and `part`, the ID of the part whose plugins send it its notes ([arrangers](developing/arrangers.md)), its zones' `ports` a mask of those plugins' note ports; both optional, and a save leaves them out at 0; `audio` with a graph input port, `none`, or `bus` for a shared bus), the chain of node keys and `{"split":id}` entries, its `splits` (kind, the keys of its Split and Join nodes or null, and each lane with its chain, zones, level, pan, mute and solo; a `ports` split's `splitter` is its plugin with several audio outputs and each of its lanes has the `port`, a different output port's ID, it starts at), optionally its `groups` (absent: none), each a run of neighboring entries of one of its chains shown as one box: `id`, `name`, `entries` (as in the chain; no entry in two groups) and `knobs`, the IDs of this part's `controls` it shows as its own, the graph output port or the `bus` it plays through, its `sends` to buses with their levels, its `level`, `pan`, `mute` and `solo`, and its `midiOut` ([RFC 0012](rfcs/0012-sync-external-midi-and-multi-device.md#step-1-status)): `devices`, rules choosing the hardware MIDI outputs its MIDI goes to (resolved, like the input's, on the machine that opens it; none: no output), and `channel` (1 to 16, or 0 to keep each message's own). Its `key`: null to follow the Performance's, or its own, as `key` below ([RFC 0033](rfcs/0033-script-block.md#the-parts-scale-and-chord)). Not in a Sound |
| `parts[].from` | Where the part came from (RFC 0021): `{sound, revision, name, modified}`, the library Sound and revision loaded into it, its name then, and whether the part has been edited since; `null` when none. Kept wherever the Performance is saved, to the library or to a folder (an export). The part never needs the Sound: it is a copy. Planned: an export brings every asset and the Sounds of unedited parts, and optionally of edited ones ([RFC 0021](rfcs/0021-sounds-performances-and-library.md#exporting-a-performance)) |
| `mappings` | Source node/lane to destination node/parameter |
| `scenes`, `sceneUntouched`, `sceneUntouchedParts`, `scene` | Each scene (RFC 0011's full model; its three states of a part are `mute` in `parts` (`mutes`), its note input wires in `offWires` and its plugin in `off` (`enabled`)): `id`, `name`, `scope` (the kinds selecting it applies: `enabled`, `mutes`, `mix`, `parameters`, `mappings`, `zones`), its transition (`glide` in milliseconds, `curve`: `linear`, `ease` or `equal-power`, `launch`: `now`, `beat` or `bar`), its optional tempo (`tempo` 1..1000, with `tempoLength` and `tempoCurve`: recalling it sets the tempo, instant with no `tempoLength`, else over that many seconds, or, when negative, over `-tempoLength` beats, along `tempoCurve` (`linear`, `exponential` or `s-curve`); absent, the scene leaves the tempo alone), and as stored: `off` (plugins switched off, by node key) and `offWires` (wires switched off, each by `kind`, `part` (0 for a user wire), `from`, `to`, `fromPort`, `toPort`, `send`, `split`, `lane`, `fader`), `parts` (each part's `level`, `pan`, `mute`, `solo`, `sends` and its splits' `lanes` Mix rows, and, only where the scene memorizes it, `zones`: that part's input zones in the form of a part's `input.zones` (keys, velocities, channels, `transpose`, curve, fixed velocity), which recalling the scene sets on the part; absent, the scene leaves the part's zones alone, and an empty list memorizes "all keys"), `wires` (user wires' Mix rows, named the same way), `values` (every parameter scenes touch), `controls` (each control's value) and `master` (with the mix: the Performance's `level` and `pan`, as below); `sceneUntouched`: the parameters scenes never touch; optional `sceneUntouchedParts` (omitted when empty): per-part mix controls (`{part, kind}`, `kind` of `level` or `sends`) scenes never touch; and `scene`: the scene last selected |
| `controls` | The control tree: each control's `part` (the part that owns it, or 0 for the Performance), name, value and targets (kind, node key and parameter, part, control, for a `sendLevel` the `part` and the `bus` of one of its sends (a part's own control only on its own part's sends; a Sound, having no sends, leaves such targets out), or for a `morph` the `from` and `to` scenes; a `tempo` target, the transport's tempo over 1 to 1000 BPM, has none of these, is only a Performance control's and is never relative; start and end (fractions of the destination's range, each within −2..3: a converted controller box's swing reaches up to two ranges past its base, the destination clamped to its range all the same), `curve` (`linear`, `exponential`, `logarithmic`, `s-curve`, or for levels `{"kind":"db","min":M,"max":X}`, −144 ≤ M < X ≤ 0, or `{"kind":"power","exponent":E}`, 0.1 ≤ E ≤ 10, or a measured curve `{"kind":"table","points":[...]}`, 2 to 128 numbers within −1..1, as [RFC 0011](rfcs/0011-performance-ui-and-editors.md#the-control-tree) defines them; [controller boxes](#controller-boxes) below), relative, `base`: for a parameter, part level, mute or send level, the destination's base, the same on all its targets, which every target offsets and the sum is clamped ([RFC 0011's summing rule](rfcs/0011-performance-ui-and-editors.md#the-control-tree)), and `offIn`: the scenes the mapping is off in, empty in a Sound). A control that moves its part's sound between two versions ([control protocol](control-protocol.md)) has no targets but `morph`: at most 1024 `{node, param, a, b}`, the parameters the versions differ in with both plain values, A at value 0 and B at 1; a part has at most one such control |

| `lock` | The plugin builds it was saved with ([RFC 0006](rfcs/0006-packages-and-portability.md)): `plugins`, each `{format, id, version, platform, sha256}`: per platform (such as `macos-arm64`), the build's digest, a file's SHA-256 or for a bundle the SHA-256 of each file's path and SHA-256 in path order, hidden files left out. Saving writes this platform's digest for each plugin that loaded, and keeps the entries the loaded documents had for other platforms and for stand-ins. An [archive](library-archive.md) bundles a plugin's build from its `pathHint` only while that build still has the locked digest, else from the plugin store |
| `assignments` | Physical controls' overrides ([RFC 0011](rfcs/0011-performance-ui-and-editors.md#physical-controls)), each by the control's logical identity (`control`: `knob:N` for knobs and encoders, `fader:N`, `button:N`, `wheel:N`, `strip:N`, `jog:N`, `pedal:N`, `footswitch:N`, `aftertouch:N` (channel pressure), `breath:N` (CC 2), `lever:N`, `joystick:N` or `ribbon:N`, numbered across the device's assign groups, or `cc:CHANNEL:NUMBER` (1 to 16, 0 to 119) for a control change of a [controller no profile describes](rfcs/0011-performance-ui-and-editors.md#a-controller-no-profile-describes); the Performance's own (`part` 0) may repeat a control with different targets, which then plays all of them (stacked), each target once, and a part's own at most once; `button:1` up are the assignable switches, the same on every device, and scene and mute buttons count from `button:101`) and what it plays: `kind` `parameter` with a node key and `param`, or `control`, `partLevel`, `partMute`, `partPan` or `scene` with that `id` (scene `id` 0: select by value, an absolute control choosing the scene at its position; `partPan`'s `id` is the part, the pan as a 0-to-1 control, 0.5 center), `sendLevel` with `id`, the part, and `bus`, one of its sends, `bypass` with a node key (the plugin off at half the control's travel or more), or `transport` (play or stop) or `panic` (all notes off) on every press (a `button:N`, `footswitch:N` or `cc:CHANNEL:NUMBER` only, `id` 0, `part` 0), and `part`: 0 for the Performance's override, or the part whose Sound's own assignment it is (only `parameter` on its plugins or `control` on its controls; the mod wheel's target, say). `passes` (true; absent means false): the control's own function (pitch bend, CC 1, a pedal's controller...) also reaches the instruments, that part's for a part's assignment, every part's for the Performance's own (`part` 0: the mod wheel set to a part's volume and still sending CC 1); without it, a part's assignment of a control replaces the control's function for that part, and the control still sends it to the other parts, and a Performance's own assignment replaces it for every part. An override whose target or part has been removed is left out at save; the controls of extra inputs (`lever:N`, `joystick:N`, `ribbon:N`: a lever's axis, a joystick's, a ribbon) are assignable like any, whether or not this device has them; a control without one plays its default layers. The Performance's are not in a Sound; an import of a whole Performance brings them for the controls this one assigns nothing, and an import of parts brings only those parts' Sounds' own |
| `unlinked` | Extra inputs the Performance has unlinked, a list of control identities (`lever:1`, `lever:2`: a lever's axes, `joystick:1`, `ribbon:1`): the device's profile links such an input by default to a logical control (`follows`: `wheel:1` the pitch control, `wheel:2` the modulation control), so it drives what the wheel drives; an unlinked one is a control of its own, assignable like any, and does nothing until assigned. Absent or empty: every extra input stays linked, as in a new or converted Performance; a save leaves it out when empty. Kept whatever device opens the Performance (on one without the control it does nothing), edited with `assignments.link`, undone with the edit |
| `physicalControls` | Settings of the physical controls themselves, an object by logical identity, each stored only when not the default (absent: none). An assignable switch's `latch` (`button:N`, `footswitch:N`, `cc:CHANNEL:NUMBER`): `true`, the default, each press toggles what it plays; `false`, momentary, on only while held (`{"button:1":{"latch":false}}`). A property of the control, not of an assignment: it applies to whatever the control drives. Edited with `assignments.latch`, undone with the edit |
| `input` | The Performance's input settings, each stored only when not the default (absent: all defaults). `aftertouch`: `"poly"` (the default, never written) passes key pressure on per note where the source sends it, channel pressure otherwise, so a keybed with channel pressure only plays the same either way; `"channel"`, only where a Performance says so, makes a key's pressure its channel's, the highest of that channel's keys' (sent when it changes; a note's end clears its key), so the parts get channel pressure whatever the source sends. Either way a part takes it only by its `receive` (`aftertouch`). The fold is applied as notes enter the engine (`Session::foldPressure`), for every part; edited with `input.set`. `controls`: `true` (the default, never written) while assignable controls — the panel's knobs, faders, strips and buttons, and the external controllers mapped to them — reach the parts; `false` switches every assignable control's input off at once, for every part, while notes, pedals and wheels still play (nothing the controls play reaches a part until it is `true` again). Edited with `input.set` (`controls`); a saved Performance keeps it, `false` written as `"controls":false` |
| `play` | What the Play screen shows for the Performance, each member stored only when set (absent: all defaults). `view`: `"mixer"` (the part strips), `"controls"` (a cell for each physical control the Performance assigns, with what it plays and its value) or `"both"`; absent, both when the Performance assigns a fader, else the mixer. `labels`: an object by the control's logical identity (`{"fader:1":"16'"}`), each a name of 1 to 64 bytes shown in place of what the control plays, at most 256. `pages`: its plugins' pages Play offers besides its views, in order, at most 16, each once: `{"node":KEY,"page":NAME}`, the page's name (1 to 64 bytes) in that plugin's layout; a page of a plugin removed is left out at save. For the UI alone: it changes no sound. Edited with `play.set`, undone with the edit; not in a Sound, and an import keeps this Performance's |
| `master` | The Performance's `level` (a gain, 0 to 2) and `pan` (−1 left to 1 right, a balance) on its main output, the first of `audioOutputs`: applied after every part, bus and user wire that plays there, so a Performance Volume need not be folded into each part. Not in a Sound. An import keeps this Performance's |
| `key` | The Performance's key and scale ([RFC 0033](rfcs/0033-script-block.md#the-parts-scale-and-chord)): `root`, 0 (C) to 11 (B), and `scale`, its pitch classes in semitones above the root, ascending from 0 (major: `[0,2,4,5,7,9,11]`). Which notes belong to the key, not tuning |
| `pads` | The pad map: the selected bank and eight banks of 16 pads, each with its note, MIDI channel (-1 follows the player), velocity (0 as played) and pressure mode |

`node-1` etc. are document-local keys, not runtime node IDs. `input` and `output` name
graph endpoints. Runtime IDs are assigned again on load; controls must refresh their
node/context references after `graph.changed`. A node's `engine` references itself or a
root node for shared native effect contexts. Roots are restored first, then siblings with
independent state. If the original root interface was removed before saving, a surviving
sibling becomes the saved root. No history buffers or pointers cross this boundary.

Parts sharing one instance ([RFC 0021](rfcs/0021-sounds-performances-and-library.md#parts-sharing-one-engine)):
a part's instrument is an engine plus a sound. Each part keeps its own node; the nodes playing
sounds of one instance share an `engine` (the first of them, as effect contexts do), and each
has a `sound`, `{"channel":C,"bus":B}`: the MIDI channel (0 to 15) whose selection is its sound,
on which its notes and parameters reach the instance, and the output bus its sound plays on (the
index of the instance's output port, 0 its main one), which is the node's one audio output,
saved under the ID of the instance's main output port whatever the bus (so the node's `outputs`
list that one port, and its wires name it). A node with an instance of its own has
`"sound":null`. The engine's first node's folder holds its own values (a `parameters` snapshot)
and, in `engine/`, the instance's whole snapshot, every sound and all 16 selections; each other
node's folder holds its values only. Reading restores the instance from `engine/`, then gives
each node the sound its channel selects there; another node whose channel or bus is taken, or
whose channel selects nothing, opens as a stand-in. At a Performance change a saved engine whose
sounds fit beside a playing engine of the same plugin build goes into it whole, each node on a
free channel and bus of that instance; otherwise it loads its own.

Sharing is formed as a document is read, too: a node with `"sound":null` alone on its `engine`,
whose plugin can share an instance (the Basic Synth), whose saved snapshot selects one sound on
every channel and whose wires leave only its main output, plays its sound in an instance of the
plugin with room, the Performance's own or the playing one's; failing that, one of several such
nodes loads an instance of its own, with its state, that the next ones join, and so
on, spilling to another instance when one has no free sound, channel or bus; one such node alone
keeps an instance of its own. Saved again, those nodes have their `sound`s. Reading keeps, in the
Performance's own shared instances, only the sounds its nodes play (and any a channel no node has
still selects): sounds prepared and not selected, a joining node's included, are discarded. A converter writing
an instance per part may therefore write each Basic Synth node plainly, with its own snapshot.

A Sound holds each sharing part's sound on its own: a node sharing an instance is saved with
`"sound":null`, as its own `engine`, its folder holding a snapshot of an instance holding that
sound alone on its main output (oscairn.sound-snapshots draft 4) and its `outputs` the
instance's, so loading it joins an instance where it fits, as above.

The graph's channel routes and note connections are compiled from the wires on load, as
during editing. A wire port of 4294967294 or 4294967295 marks an end a plugin replacement
could not map (a main port awaiting one, or none); such a wire is kept and loads
unconnected.

Plugin identity is `(format, id)`, plus the observed version as state provenance.
`pathHint` locates an installed binary/bundle and is verified against that identity and
version. It is only a hint: it is used only where it names an installed build (in the plugin
store, the app's bundled plugin folder, the plugin folders this machine scans, or a build the
control client added by path in this run), strictly inside one of those folders and judged by
how it is written before anything there is looked at, never a build anywhere else a document names,
such as beside a library item or on a drive; elsewhere it is passed over as if missing. A stand-in
keeps only the build's name as its `pathHint`, and an export writes each `pathHint` as the build's
name alone, so no document leaves a machine saying where things are on it. The [plugin store](library-archive.md#the-plugin-store)
(`OSCAIRN_DATA_HOME/Plugins/<format>/<id>@<version>/<platform>/<bundle>`, RFC 0006, where
installing an archive puts the builds it carries) is tried next, then the plugins bundled with
the app (the engine's `--plugins` folder, wherever the app is now: a release in
`/Applications`, a build tree, an image's `/usr/lib/clap`), by format and ID, so a Performance
using a bundled plugin opens on another device or with the app moved. Each is held to the saved
version; as for the saved path and the store, the lock's digest is not compared when loading,
and the next save locks the build that loaded. The path is **not** a package ID or portability guarantee. There are no silent upgrades
or untested state conversions: a plugin version that is not here is played by a newer installed one only when its
publisher signed that it opens that state and sounds the same ([RFC 0043](rfcs/0043-moving-sounds-to-newer-plugin-versions.md#when-the-version-is-not-here));
saving then writes the version that played. Otherwise a plugin that is not here, or only in another version, or that
fails to load, that refuses its saved state, or whose saved state is missing or damaged in any of
its files (a shared instance's `engine/` included, which fails the nodes that share it), opens as
a **stand-in** in its place (RFC 0006's unavailable-node preservation); the other parts play, and a notice in `session.status`'s `notices` names it.
The stand-in keeps the saved identity, ports and the parameters the snapshot and the document
name, so parts, wires, scenes and controls keep it; it plays silence, is reported among the
session's `failures` saying why, and writes its saved state back byte for byte on save, so
installing the plugin later restores it. Where that state is there but could not be read, a save is
refused instead of losing it. A document that is malformed is still refused, and so is a folder
that cannot be listed, holds a link, or is past the size limits.

### Controller boxes

A converted MODX controller box (a source such as the mod wheel, a curve, a ratio and a polarity,
on a destination such as an insertion effect's parameter or a send) is a part's control, assigned
to the source by the part's own assignment, with one target per box. The box law
maps onto the target's fields, with no field of its own:

- **Curve**: `{"kind":"table","points":[...]}`, the measured curve's 128 values (0..1024, or
  −1024..0 for a falling family) divided by 1024. The points spread evenly over the control's
  0..1, so with 128 points a 7-bit controller value v (the control at v / 127) is point v exactly,
  and a 14-bit or continuous source (the built-in wheel) falls linearly between two points; fewer
  points (2 to 128) spread the same way. The box law's own linear curve (8 v up to 64, then
  512 + (v − 64) × 512 / 63) is not `linear` (v / 127, 0.4 % off at the middle): write it as a
  table too (the curves file's `knots`).
- **Ratio and polarity**: the swing is ratio / 64 of the destination's range (ratio −128..+128).
  A relative target moves its destination from its base, so the base is the destination's stored
  value: unipolar is `start` 0.5, `end` 0.5 + swing; bipolar is `start` 0.5 − swing / 2, `end`
  0.5 + swing / 2 (the polarity is the offset the curve's output is taken from, not part of the
  curve). A negative ratio gives an end below the start. Start and end may lie within −2..3 for
  this. (An absolute target, `start` = base, `end` = base + swing, gives the same alone, but its
  ends hold the base, so the relative form is the one to write.)
- **Several boxes on one destination** are several targets on it: their offsets add, and the
  sum on the base is clamped to the destination's range, as the engines add the boxes and clamp.
  The engines also clamp the summed boxes to one span first; with the span taken as the whole
  range, as the converter does for effect parameters and sends (neither span is measured), that
  first clamp never changes the result (a sum past one range already takes the destination past
  an end), so the host does not carry it.
- **A stepped destination** (the rotary's speed switch, 0 Slow and 1 Fast) is set to whole values
  only: a control's target rounds, so it switches where the destination reaches half a step (the
  engine's parameter-target lanes and scene glides do the same; an assignment straight to a
  parameter truncates). The plugin gets the value, never a glide; it ramps the rotors itself. To
  switch at half the box's swing, as the converter maps Speed Control, give the box a swing of one
  range (`start` 0.5, `end` 1.5 on a 0..1 switch whose base is 0).
- A relative target on a parameter that takes CLAP modulation is modulation around the parameter's
  own value ([RFC 0011](rfcs/0011-performance-ui-and-editors.md#the-control-tree)), the same law;
  the effects' parameters do not take it, so they are set as values.
- A control a plugin's lane drives (`source`) plays a table curve below it as a moved one does, at
  every sample its lane sends.

The organ case: part 3's mod wheel (`wheel:2`) moving its rotary insertion's Speed (parameter id 256 (Speed) of
the effects' tremolo-rotary in mode Rotary A, stored Slow), one unipolar box of ratio +64 through
the measured curve of type 0, parameter 1 5, parameter 2 0 (`curves.json`, the box law's linear
curve). The rotary is `node-1`; within the Performance's `controls` and `assignments`:

```json
{
"controls": [
  {"id": 7, "part": 3, "name": "Mod Wheel", "value": 0, "targets": [
    {"kind": "parameter", "node": "node-1", "param": 256,
     "start": 0.5, "end": 1.5, "relative": true, "base": 0, "offIn": [],
     "curve": {"kind": "table", "points": [0,0.0078125,0.015625,0.0234375,0.03125,0.0390625,0.046875,0.0546875,0.0625,0.0703125,0.078125,0.0859375,0.09375,0.1015625,0.109375,0.1171875,0.125,0.1328125,0.140625,0.1484375,0.15625,0.1640625,0.171875,0.1796875,0.1875,0.1953125,0.203125,0.2109375,0.21875,0.2265625,0.234375,0.2421875,0.25,0.2578125,0.265625,0.2734375,0.28125,0.2890625,0.296875,0.3046875,0.3125,0.3203125,0.328125,0.3359375,0.34375,0.3515625,0.359375,0.3671875,0.375,0.3828125,0.390625,0.3984375,0.40625,0.4140625,0.421875,0.4296875,0.4375,0.4453125,0.453125,0.4609375,0.46875,0.4765625,0.484375,0.4921875,0.5,0.5078125,0.515625,0.5234375,0.53125,0.5390625,0.546875,0.5546875,0.5634765625,0.5712890625,0.5791015625,0.5869140625,0.5947265625,0.6025390625,0.6103515625,0.6181640625,0.626953125,0.634765625,0.642578125,0.650390625,0.658203125,0.666015625,0.673828125,0.681640625,0.6904296875,0.6982421875,0.7060546875,0.7138671875,0.7216796875,0.7294921875,0.7373046875,0.7451171875,0.75390625,0.76171875,0.76953125,0.77734375,0.78515625,0.79296875,0.80078125,0.80859375,0.8173828125,0.8251953125,0.8330078125,0.8408203125,0.8486328125,0.8564453125,0.8642578125,0.8720703125,0.880859375,0.888671875,0.896484375,0.904296875,0.912109375,0.919921875,0.927734375,0.935546875,0.9443359375,0.9521484375,0.9599609375,0.9677734375,0.9755859375,0.9833984375,0.9912109375,1]}}
  ]}
],
"assignments": [
  {"control": "wheel:2", "kind": "control", "id": 7, "part": 3}
]
}
```

The wheel at v gives Speed round(0 + points[v] × 1), so Fast from v = 64 (point 0.5) up and Slow
below. `"node"` is the rotary's node key in the file; `"passes": true` on the assignment would
also send CC 1 to the part's instruments (without it the wheel's CC 1 no longer reaches part 3's
instrument, as a MODX box on the wheel takes it). A bipolar box of ratio +32 on the same switch
would be `"start": 0.25, "end": 0.75`; a ratio of −64, `"start": 0.5, "end": -0.5`.

Version: the table kind and the wider start and end came in without a version change (then 13,
the Sound's 8): a file using them is refused by a host from before them ("invalid curve", "invalid
control target range"), and every older file reads as it did.

### Part and Sound LFOs

An LFO that moves an effect's parameter (a MODX part or sound LFO on an insertion or rotary effect) is a plugin with a
parameter-target lane in the part's chain, and a control of the part with that lane as its `source`, with one target per
destination. No field is its own; a Performance and a Sound write it alike:

- **The LFO** is a node, `org.oscairn.lfo` ([its parameters](../plugins/README.md#lfo)), in the part's `chain`. A plugin with
  lanes alone lets the part's notes and sound by, wherever it stands; first in the chain, it hears the part's notes, which its
  Retrigger needs. An engine that offers its own LFO as a lane is a `source` in the same way, with no LFO node.
- **The control** has the `part` as its owner and `"source": {"node": <the LFO's key>, "lane": 0}`. A part's control takes only
  a plugin of that part as its source and only that part's plugins, sends and controls as targets; for a rotary outside the
  part's chain, use a control of the Performance (`"part": 0`), which a Sound does not hold.
- **Depth d**, a fraction of the destination's range either way of its stored value, on a relative target whose `base` is that
  stored value: with a bipolar LFO, its Depth 0.5 and Polarity 0, the control's `value` 0.5, `start` 0.5 − d and `end` 0.5 + d;
  with a unipolar one, its Depth 1 and Polarity 1, `value` 0, `start` 0.5 and `end` 0.5 + d. A negative d turns it over. The
  LFO's amount is added to the control's `value` and held to 0..1, so a bipolar LFO at Depth 1 around 0.5 is cut off at
  half its swing.
- **Several destinations** of one LFO (slots 1 to 3) are several targets of the one control, each with its own `start` and `end`.
- **With controller boxes** on the same parameter the offsets add around the one `base`, the same on every target, and the sum is
  clamped, as for several boxes.
- The lane's points are 32 samples apart or closer, each at its own sample. A stepped destination is rounded, as under a box.

Part 3 with the LFO on parameter 12 of its insertion A, a fifth of its range either way around 0.4, and its mod wheel's box on
the same parameter; part 3's `chain` is `["node-1", "node-2", "node-3"]` (the LFO, the synth, the insertion):

```json
{
"controls": [
  {"id": 8, "part": 3, "name": "Part LFO", "value": 0.5, "source": {"node": "node-1", "lane": 0}, "targets": [
    {"kind": "parameter", "node": "node-3", "param": 12,
     "start": 0.3, "end": 0.7, "curve": "linear", "relative": true, "base": 0.4, "offIn": []}
  ]},
  {"id": 9, "part": 3, "name": "Mod Wheel", "value": 0, "targets": [
    {"kind": "parameter", "node": "node-3", "param": 12,
     "start": 0.5, "end": 0.7, "curve": "linear", "relative": true, "base": 0.4, "offIn": []}
  ]}
],
"assignments": [{"control": "wheel:2", "kind": "control", "id": 9, "part": 3}]
}
```

A `sound.json` has the same `controls` and `assignments`, its chain in `part`. The LFO node's snapshot holds its rate, shape,
depth and polarity (`parameters 1`, [below](#snapshot-rules)). Its shapes are sine, triangle, saw, square and sample and hold;
it has no delay or fade-in. Switched off (`enabled` false), it still lets the part by, and still sends its lane: a scene
that is to stop its modulation holds its Depth at 0.

The versions did not change for this: a host from before 2026-12-25 reads such a file, but its part is silent (the LFO
ended its chain).

### Motion sequences

A motion sequence set (a MODX's Part lanes, Common lanes, Super Knob sequence and their switches, #564) is built from
nodes, controls and scenes the format already has, as the LFO above is. No field is its own:

- **A lane** is a node, `org.oscairn.motion-sequencer` ([its parameters and state](../plugins/README.md#motion-sequencer)),
  sending its steps on lane 0. Like the LFO it has no audio and no note output, so in a chain it lets the part's notes and
  sound by. A Part's lane stands first in that part's `chain`, so it hears the part's notes (Key On Reset, Velocity
  Low and High, and Sync's start from the note). A Common lane or the Super Knob's is a node in no part; to hear notes it has
  a user note wire (`"owner": "user"`) from `"input"`.
- **What a lane drives** is a control whose `source` is `{"node": <the lane's key>, "lane": 0}`. Its `targets` are the
  lane's destinations, each a [controller box](#controller-boxes) with the lane as its source: the same curve, ratio and
  polarity law, relative around the destination's `base`, one target per box, adding to the other boxes on that
  destination. A Part's lane drives a control of that part (`"part": N`); a Common lane a control of the Performance
  (`"part": 0`). The lane's value is added to the control's `value` and held to 0..1, as an LFO's: such a control keeps
  `value` 0 (a bipolar lane rests at 0.5 by itself).
- **The Super Knob sequence** is the `source` of the Performance's Super Knob control (its targets the Assign knobs'
  controls and anything else the knob moves): the sequence is added to the knob's own `value`.
- **The switches** are controls on the lanes' Switch (parameter 1): the Part's own, a control of the part with one
  absolute target (`start` 0, `end` 1, `base` 1) on each of its lanes' Switch, and the one for all, a control of the
  Performance with such a target on every lane's Switch. Both at `value` 1 play; either at 0 switches its lanes off, and
  a lane switched off rests, at 0 or, bipolar, at 0.5 (the two offsets add on the one `base` and are clamped).
- **The other sequences to choose from** are scenes with `parameters` in their `scope`: a scene's `values` hold every
  lane's parameters, the steps and their curves included, as plain values (a list parameter by its index: Grid 2 is 1/16).
  The Custom curves' points are in the node's state, which no scene holds.

Part 1 with one lane on its synth's cutoff (parameter 12, stored at 0.4) through a unipolar box of ratio +32, a Super Knob
sequence moving Part 1's Assign 1 (control 3), and the two switches; part 1's `chain` is
`["node-1", "node-2"]` (the lane, then the synth), and `node-3` is the Super Knob's lane:

```json
{
  "wires": [
    {"kind": "notes", "owner": "user", "from": "input", "to": "node-3", "fromPort": 0, "toPort": 0,
     "channels": [], "level": 1, "pan": 0, "mute": false, "solo": false, "zones": [], "send": 0, "split": 0, "lane": 0,
     "fader": false, "enabled": true}
  ],
  "controls": [
    {"id": 3, "part": 1, "name": "Assign 1", "value": 0, "targets": [
      {"kind": "parameter", "node": "node-2", "param": 20,
       "start": 0, "end": 1, "curve": "linear", "relative": false, "base": 0.5, "offIn": []}
    ]},
    {"id": 10, "part": 1, "name": "Motion Lane 1", "value": 0, "source": {"node": "node-1", "lane": 0}, "targets": [
      {"kind": "parameter", "node": "node-2", "param": 12,
       "start": 0.5, "end": 0.75, "curve": "linear", "relative": true, "base": 0.4, "offIn": []}
    ]},
    {"id": 11, "part": 0, "name": "Super Knob", "value": 0, "source": {"node": "node-3", "lane": 0}, "targets": [
      {"kind": "control", "control": 3, "start": 0, "end": 1, "curve": "linear", "relative": false, "base": 0, "offIn": []}
    ]},
    {"id": 12, "part": 1, "name": "Part Motion", "value": 1, "targets": [
      {"kind": "parameter", "node": "node-1", "param": 1,
       "start": 0, "end": 1, "curve": "linear", "relative": false, "base": 1, "offIn": []}
    ]},
    {"id": 13, "part": 0, "name": "Motion", "value": 1, "targets": [
      {"kind": "parameter", "node": "node-1", "param": 1,
       "start": 0, "end": 1, "curve": "linear", "relative": false, "base": 1, "offIn": []},
      {"kind": "parameter", "node": "node-3", "param": 1,
       "start": 0, "end": 1, "curve": "linear", "relative": false, "base": 1, "offIn": []}
    ]}
  ]
}
```

The box law's linear curve is a table, as under [controller boxes](#controller-boxes); `linear` keeps the example short.
`control-motion` (`core/control/rust/tests/motion.rs`) saves such a set with its lanes in no part, loads it and plays every
step at its sample: at two tempos, free, with each switch off and in a second scene, in the engine, in workers and in
plugin hosts.

Not in the format, as not in the plugin: a MODX's Random, Swing, Sync to the arpeggio and the trigger button. The
versions did not change for this.

### Envelope followers

A MODX controller box whose source is an envelope follower (Envelope Follower 1 to 16, one for each part, or the A/D input's) is
an Envelope Follower plugin with a parameter-target lane in the chain of the part it follows, and a control with that lane as its
`source`, with one target per box, as for an LFO. No field is its own; a Performance and a Sound write it alike:

- **The follower** is a node, `org.oscairn.envelope-follower` ([its parameters and law](../plugins/README.md#envelope-follower)),
  in the followed part's `chain`. It passes the sound unchanged; at the chain's end it hears all of the part's plugins. Its lane
  (0) is the level in decibels, 0 at −76 dB and 1 at +20 dB. Its snapshot holds Gain, Attack and Release (`parameters 1`,
  [below](#snapshot-rules)).
- **The A/D input** is a part whose `input` is `{"kind": "audio", "port": <the graph input port>}`, with the follower in its
  chain; it plays the input through the part as any part does.
- **Before the fader.** A chain is before its part's `level` and `pan`, the reference's follower after them: add the part's
  level in dB (20 log10 `level`) to the follower's Gain, held to Gain's −24 to 24 dB. A follower does not hear the part's
  `level` change once loaded.
- **The control.** A box on the followed part itself: a control of that `part`. A box on another part: a control of the
  Performance (`"part": 0`), as a part's control takes only a plugin of that part as its `source`; a file that breaks this is
  refused ("a part's control is driven only by the part's plugins"). A Sound holds only its own part's follower.
- **The box law** maps onto the target's fields as for any box ([above](#controller-boxes)): the follower's value takes the
  source's place, through the box's curve as a `table`, its ratio and polarity as `start` and `end` around the `base`.
- **On the followed sound itself** (the part's synth under its own follower) the values arrive 512 samples late, at every block
  size ([RFC 0002](rfcs/0002-param-target.md#a-lane-on-the-plugin-it-follows)); on effects after it in the chain and on other
  parts, at once.
- **Not built:** the Master's follower, which follows the whole mix after the Master effects.

Part 1 (drums) followed, its fader at 0.5 (−6 dB) and the reference's Gain at +4 dB, so the follower's Gain is −2 dB; its
follower moves part 2's filter (parameter 3) up to a quarter of its range from a base of 0.3. And the A/D input, part 3, moving
part 1's own effect:

```json
"nodes": [{"key": "part-1-follower", "plugin": {"id": "org.oscairn.envelope-follower", "version": "0.1.0"}, ...}, ...],
"parts": [
  {"id": 1, "chain": ["part-1-synth", "part-1-insertion-a", "part-1-follower"], "level": 0.5, ...},
  {"id": 2, "chain": ["part-2-synth"], ...},
  {"id": 3, "input": {"kind": "audio", "port": 0}, "chain": ["ad-follower"], ...}
],
"controls": [
  {"id": 10, "part": 0, "name": "Drums follower", "value": 0, "source": {"node": "part-1-follower", "lane": 0}, "targets": [
    {"kind": "parameter", "node": "part-2-synth", "param": 3,
     "start": 0.5, "end": 0.75, "curve": "linear", "relative": true, "base": 0.3, "offIn": []}
  ]},
  {"id": 11, "part": 0, "name": "A/D follower", "value": 0, "source": {"node": "ad-follower", "lane": 0}, "targets": [
    {"kind": "parameter", "node": "part-1-insertion-a", "param": 12,
     "start": 0.5, "end": 1, "curve": "linear", "relative": true, "base": 0.2, "offIn": []}
  ]}
]
```

The versions did not change for this. A file made before 2026-12-26 with a part's control on another part's follower was read; it
is now refused, and is written with the control on the Performance instead.

### Where plugins are published

Specified 2026-11-11 for Performance version 14 and Sound version 9
([RFC 0031](rfcs/0031-package-repository-and-distribution.md#the-repository-hint)). **Not built:**
no reader takes it yet, and the version 14/9 readers refuse a document that has it, as they refuse
any field it does not know. So it is not among the schema's properties yet; its shape is
`$defs/PluginRepositories` in [performance.schema.json](performance.schema.json).

`pluginRepositories`, top level, optional: for each plugin the document's nodes use, the package
repository it is published in, `{format, id, repository: {address, key}}`, exactly as in a
[library archive](library-archive.md#where-plugins-are-published), which gives the rules and an
example. A device that lacks the plugin may offer to install it from there, and asks before
fetching anything from the address. Being part of the document, it is in the content `hash`.
Saving keeps each entry whose plugin a node still uses and drops the rest; loading a Sound into
a part or importing parts adds their entries for plugins the document has none for, never
replacing its own. A Sound has the same field.

## Snapshot rules

- Native Basic Synth stores every prepared patch, name and all 16 channel selections,
  including accepted selections still queued at save time. Voices, pedal state and pitch
  modulation in progress are excluded. IDs are reconstructed, not persisted.
- Each node lists the sound assets its plugin declares as `assets: [{library, path, sha256}]`,
  and the top-level `libraries: [{id, name, fingerprint}]` names the libraries they come from.
  Before any plugin loads, every required reference must resolve: by library and path, or by identical
  content in any registered library. A reference with `optional: true` (one the plugin declares it
  can do without, such as an arpeggiator phrase it also embeds) may be missing: the node loads
  anyway, the plugin's own resolve of it fails, and `session.status` lists a notice instead of a
  failure. Absent, a reference is required. Otherwise loading fails, preserving the live graph,
  with a message per sound and library such as `Piano: 641 of 641 files from library
  'Salamander' unavailable, e.g. …`. Moving the Performance folder does not move the samples;
  registering the same folder on another device is enough.
- A sampler's `oscairn-sampler-2` snapshot stores every prepared SFZ patch (normalized) with
  its library, folder and the sample's SHA-256.
- Hosted instrument pools snapshot every prepared instance and the selected slot per
  channel. Restoring a pool checks every instance against the plugin's layout/parameters.
- Plugins with state support use their full state interface. The files an LV2 state names
  are asset references (its `assets.tsv`), so moving the folder does not depend on the original
  files, only on the store having their bytes; without a store they are copied into the folder.
- A plugin without a state interface saves its writable parameter values. This captures
  our parameter-only sequencer/MIDI effects, but cannot recover private state a third-party
  plugin does not expose. This fallback supports at most 2048 writable parameters and checks
  IDs, bounds and stepped values; unsupported snapshots fail instead of truncating.
- Samples, plugin state and each prepared context are captured sequentially. This is a
  patch/Performance snapshot, not a globally sample-synchronous capture of automation.
  Native context snapshots and non-concurrent state APIs briefly exclude plugin rendering;
  a racing callback may emit silence for that node. Do not promise seamless live saving.

The internal `snapshot` file starts with `state 1`, `parameters 1`, or `pool 1`.
`state` refers to a `state/` bundle. `parameters` contains one `id value` pair per writable
parameter, using locale-independent round-trip doubles. `pool` contains eight occupancy
flags with quoted names for occupied slots, then 16 selected slot indices; occupied slots
have recursive snapshots in directories `0` through `7`. These are host-owned records,
separate from the plugin's own state version. During initial development, incompatible
changes replace the format outright; development saves/fixtures are recreated, not migrated.
Unknown versions are rejected, preserving the current session and original folder. See the
[compatibility policy](developer-guide.md#initial-development-compatibility-policy).

## Sounds

A Sound ([RFC 0021](rfcs/0021-sounds-performances-and-library.md)) is a part saved without its
seat, in a folder with the same layout: `sound.json` and `nodes/`. It uses the same objects
and limits as a Performance, with `format` `oscairn.sound` and version 9 (version 6 added `assignments`; version 7 sums controls and adds the `db` and `power` curves, as a Performance's version 11; version 8 adds each node's `sound`, as version 12; version 9 adds `dependencies.items`; earlier versions are refused):

| Field | Meaning |
| --- | --- |
| `format`, `version`, `info`, `libraries`, `lock` | As in a Performance |
| `dependencies` | As in a Performance: the part's nodes' item references, written and checked exactly |
| `pluginRepositories` | Not built (version 9): as in a Performance ([where plugins are published](#where-plugins-are-published)) |
| `nodes` | The part's plugins only, keyed `node-1` onward; none may share an engine of effect contexts with a plugin outside the part; an instrument sharing an instance is saved on its own (above) |
| `wires` | The wires with both ends among those nodes: user wires, and the part's own wires for their Mix (the part's wires are rebuilt from its chain on load, taking those settings) |
| `part` | `chain`, `splits` and optional `groups`, as in a Performance's part; no ID, name, input, output, fader or sends |
| `mappings` | Those with both ends among the nodes |
| `controls` | The controls the part owns, as in a Performance |
| `assignments` | The Sound's own physical-control assignments ([RFC 0011](rfcs/0011-performance-ui-and-editors.md#physical-controls)): `control` (`wheel:2`), `kind` `parameter` with a node key and `param`, or `control` with the `id` of one of its controls. `passes` (optional, true) as for the Performance's. Loading the Sound into a part replaces that part's own assignments with these |

No `transport`, ports, scenes, pads or other parts. A Sound is loaded into a part of the open
Performance (`parts.loadSound`), never opened on its own. A Performance never reads the Sounds
its parts came from: each part is a full copy, so deleting a Sound from the library changes
no Performance, and only Save and Update from library look for it. There is no schema file for Sounds
yet; the reader checks every field.

## Publication and failure behavior

Saving requires committed graph edits and drained Session parameter commands. A sibling
staging directory is assembled and checked before rename publishes the final folder.
Exceptions remove staging data and leave existing saves intact. This provides atomic
visibility for normal filesystem failures; it is not an fsync/power-loss durability promise.
An abruptly killed process can leave a hidden `.oscairn-state-*` staging directory.

Loading parses and validates the complete document, creates new plugin instances, restores
all their state/assets, checks ports and compiles routes/cycle constraints before publication.
Missing plugins/assets, incompatible versions, invalid state or insufficient resources fail
without modifying the playing graph or the original Performance folder. A failed load reports
the failure instead of opening a partial graph with disabled placeholder nodes; that richer
missing-dependency workflow remains planned.

A successful load replaces the graph at an audio-block boundary. It starts stopped at beat
zero. It is seamless ([RFC 0021](rfcs/0021-sounds-performances-and-library.md#seamless-switching)):
the previous Performance's plugins come along, hidden, and ring out (held notes play on until
released, tails decay), each going once idle; notes queued before the change still play. The engine's absolute sample
clock keeps advancing, preserving the hardware MIDI timestamp domain. New node IDs avoid
stale controls addressing unrelated plugins. Old plans/plugins are reclaimed on the control
thread. Output-device settings and physical channel maps are host preferences, not saved
Performance data. Logical port layouts must match exactly; cue audio is never silently
folded into the master output.

The reader rejects duplicate/unknown fields, invalid references, duplicate part IDs or chain
entries, part wires of unknown parts, cycles,
path-traversal node keys, nonfinite numbers, missing state and symlinks/special files in the
bundle. Limits: 4 MiB manifest, nesting depth 32, strings 4096 UTF-8 bytes, 256 nodes,
4096 wires and mappings each, 256 parts, 256 audio channels, 16 note ports,
65536 filesystem entries and 16 GiB aggregate assets. Plugin state has its own bounded
reader. JSON Schema describes document structure; the engine additionally checks graph,
plugin, asset and real-time constraints that a schema cannot express. Load only trusted
Performance/plugin content: in-process plugin code is not sandboxed by JSON validation.

## Control API and checks

`performance.save` and `performance.load` each take `{"directory":"/absolute/path"}`.
They return `{"saved":true}` and `{"loaded":true}` respectively, or an error with the
failing plugin/reason. Load acknowledgment means publication, not proof the audio callback
has adopted it. The typed methods are `Control::savePerformance` / `loadPerformance`.
See [control-protocol.md](control-protocol.md).

`parts.rs` (`control-rust`) saves and reloads parts, wires of both owners, Mix settings and a flagged
wire, comparing the model and rendered audio, and checks a version 4 document is refused.
`performance.rs` (`control-rust`) checks sample-identical audio against a separately configured graph,
prepared native/hosted sounds, shared delay state, sequencer edits, load failures, queued
selections and concurrent publication with an audio allocation guard.
`control-performance-format` uses separate processes and a moved folder, exercises all eight
native contexts and malformed documents, and validates generated JSON against the schema
when Python `jsonschema` is available. Native socket tests exercise both remote methods.
The upstream LV2 sampler test checks copied sample assets and missing-asset isolation.

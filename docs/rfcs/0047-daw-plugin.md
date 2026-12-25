# RFC 0047: The DAW plugin, one Performance in a wrapper

Status: accepted 2026-11-26 ([the owner's answers](#decisions), #291); not built. Tracker: #307.
Builds on the one UI of [RFC 0019](0019-adaptive-ui.md),
the license boundary of [RFC 0001](0001-license.md) and the controls work of #287. It probably
replaces #280 (standalone engine plugins): an engine alone is a one-part Performance.

VST is a trademark of Steinberg Media Technologies, Audio Units of Apple, AAX of Avid and CLAP
of u-he and Bitwig. Oscairn is not affiliated with or endorsed by any of them.

## Progress

Checked when built and tested; the sections below say how.

- [x] 1. Wrapper core around one Performance (#293)
- [ ] 2. CLAP format (#294): built and tested in the build tree (Oscairn.clap: notes and MIDI, main stereo out, state, the universal controls as automatable parameters); clap-validator 0.4.1 passes (Linux); a run in a real CLAP host is left; learn waits for step 6, the Linux and macOS installs for step 14
- [ ] 3. VST3 format (#295): Oscairn.vst3 through clap-wrapper (`OSCAIRN_DAW_FORMATS`) on macOS and Linux, around the Rust CLAP shell (and the C++ one before it was deleted), passing the VST 3 SDK's validator and a test host that plays a Performance, automates it and restores its state; Windows waits for the core's port (RFC 0041); a run in a real VST3 host is left
- [ ] 4. AU format (#296): Oscairn.component (AU v2) through clap-wrapper on macOS, around either shell, checked by auval in CI and by the same test host; a run in Logic Pro is left
- [ ] 5. AAX format, after the first public release if need be (#297)
- [ ] 6. Parameter slots and learn (#298): built and tested in the Rust core and CLAP shell; turning learn on waits for the editor (step 12)
- [ ] 7. Performance switching with slot handling (#299): built and tested in the Rust core; the editor shows the warning (step 12)
- [ ] 8. Project state save and collect (#300): built and tested in the Rust core; the editor shows what is missing and offers to collect (step 12), a run in a real host is left
- [ ] 9. Offline render without shedding (#301): built and tested in the Rust core and CLAP shell, and through VST3's and AU's own offline flags on macOS; a bounce in a real host is left
- [ ] 10. Output buses and routing (#302): built and tested in the Rust core and CLAP shell; choosing a part's out waits for the editor (step 12), a run in a real host is left
- [ ] 11. Out-of-process workers and shared samples (#303): built and tested in the Rust core and CLAP shell, the worker ships in the bundles; the editor shows a crashed plugin (step 12), a run in a real host, a sandboxed one too, is left
- [ ] 12. Embedded UI (#304): built in the Rust CLAP shell and tested in a host's window on macOS and X11, where a Performance is picked in it, and a plugin's own window opens on X11. Left: a plugin's own window on macOS, from its worker (step 11), not tried yet; Windows, which waits for the core's port (RFC 0041), its view written; a run in real hosts, VST3's and AU's too
- [ ] 13. Host tempo and transport (#305): built and tested in the Rust core and CLAP shell, and through VST3 and AU, whose test hosts tell tempo, position, play and stop as those formats do; a run in a real host is left
- [ ] 14. CI and release builds of the formats (#306): the macOS dmg and the Linux tarballs carry them, each checked ([releasing](../releasing.md#the-daw-plugin)); signing and notarization are written and wait for the owner's secrets, so not tried; Windows waits for the core's port (RFC 0041), the installer is #292

## Problem

The owner, 2026-11-26: Oscairn as a DAW plugin is a minimal wrapper around one Performance.
Inserting Oscairn inserts a Performance. Its editor picks a Performance from the library, and
the Performance's parameters are offered to the DAW. DAW users get every Oscairn Performance as
one plugin, without a second product to maintain per engine.

The hard parts are what a DAW expects: a fixed parameter list tied to automation IDs, a fixed set
of outputs, a project file that must open later, and a host that must not crash.

## Design

### One Performance per instance

Each plugin instance holds one Performance, picked in the editor from the library. Setlists,
Groovebox and Recordings are not in the plugin. The wrapper core (step 1) is shared by every
format; each format is a thin shell over it. It is `hosts/plugin-core`, in Rust (`hosts/plugin-core/rust`) over the engine's
Session: the instance's Session runs on a control thread of its own, where picks and restores
load while the DAW's blocks keep playing; the state is the Performance's identity and its folder
as Session::save_performance writes it, versioned; its test host is `hosts/plugin-core/rust/tests/plugin_core.rs` (the `plugin-core-rust` test).

### Parameter slots

DAWs tie automation to parameter IDs and handle a changing list unevenly (CLAP can announce a
rescan; VST3 and AU hosts mostly cannot take one). The plugin offers a fixed pool of slots with
stable IDs:

- The first slots are the universal logical controls (knobs, sliders, wheels, scene), which every
  Performance has by default (see #287).
- Learn fills the next slot: move a control in a plugin's editor and it takes the next free slot,
  so reaching a plugin parameter from the DAW stays one step.
- Learned slots are saved with the Performance.

The pool is 256 parameters, IDs 0 to 255, announced once. IDs 0 to 18 are the universal controls (#294):
Knob 1 to 8, Slider 1 to 8 (the faders: part levels by default), the pitch and mod wheels, and Scene (stepped,
0 for none, N for the Performance's Nth scene). The DAW's value plays at once, without the panel controls'
pickup, and the values are saved in the state.

IDs 19 to 255 are for learn (#298), named "Slot 20 (unassigned)" and on until learned, then "Slot 20: Lead Level" after
the part and its parameter. While learn is on, a parameter whose gesture begins in a plugin (its editor's knob
grabbed) takes the first slot free in every Performance of the project, so no slot plays two of them. A parameter
that has a slot keeps it. The DAW's value plays the parameter without becoming an undo step, and a
control moved in the plugin shows on its slot. A parameter a plugin changes without a gesture is not learned.
The CLAP shell asks the host to read names and values again (a rescan of both); the IDs and ranges never change.

### Switching Performances

- The universal-control slots keep working across a switch: Knob 1 stays Knob 1, whatever it does
  in the new Performance.
- Learned slots belong to the Performance they were learned in. After a switch they show as
  unassigned: the DAW keeps the lane, it drives nothing. They come back when that Performance is
  selected again.
- The editor warns before a switch that would leave automated learned slots unassigned.

The core keeps every Performance's learned slots in the project state, by Performance ID (#299). A slot counts as
automated once the DAW has moved it. `Instance::unassigned_by` names the slots a pick would leave so, for
the editor to ask with. After a switch back a slot has the Performance's value until the DAW moves it.

### What the project saves

The project saves the whole Performance. Packages and samples are referenced by ID and version,
not embedded. On load the plugin reports what is missing and offers to collect what the project
uses into one place, like Kontakt's references, "save with samples" and missing-files search.

The state keeps the version of each sample library beside the Performance, whose document has only the ID. After a load
the status lists each plugin, sample library, sample and model item that is not here, by ID and version, why, and the
name where the document has one. A plugin that is not here is silent and keeps its place and state; a sample a plugin
cannot play without fails the load. The project's bytes are then kept and saved back as they came, so that opening a
project on the wrong machine loses nothing.

`Instance::collect` writes one new `.olib` file, the export the Library app makes and installs (RFC 0050): the
Performance as it is now, its plugins' builds, its samples and sounds, and says what it had to leave out. Once that is
installed, a project opened again finds everything by ID and content. The plugin installs nothing itself.

### Offline bounce

When the DAW renders faster than real time, voice shedding and load limits are off, so a bounce
sounds like playback on a machine that is not loaded.

The host says so in each format's own way: CLAP's render extension, VST3's process mode, AU's OfflineRender. Until it
says real time again, the voice budget and the load guard are off, the plugins are told they render offline, in the
DAW's process and in workers, and a block waits for what it needs: a Performance still loading, a value the DAW just
moved, a slow plugin. The change of mode cuts what sounds at that moment. An LV2 plugin keeps the mode it was loaded in.

### Outputs

MIDI comes in by part channel. Audio: a main stereo out plus a fixed set of 16 optional stereo
outs, declared up front because VST3 and AU mostly cannot change ports after load. Each part can
be routed to one of them.

The Rust plugin declares Main and Out 1 to Out 16. A part routed to an out is heard there alone, and the
Performance in the project keeps the routing. An out the host gives no buffer for is played and not heard.
A Performance opens whatever outs it was saved with: a part whose out is not there, as in a Performance
saved in the plugin and opened on the device, plays to the first one, and the load says so.

### Inside the DAW's process

- Plugin workers stay out of process, so a crashing plugin cannot take the DAW down. The worker program ships beside
  the plugin's own binary; where it is not there, the plugins run in the DAW's process. A worker that fails is silent and
  started again by itself, and the instance's status names its plugins and why.
- Sample loading is shared between instances, to save memory: the instruments of one plugin and version that use the same
  sample libraries or samples run in one worker process, whichever instance loaded them, and its cache holds each sample
  once. They share that worker's audio thread and its crash too; the one that crashed it gets a worker of its own. With
  no worker the plugin's own cache in the DAW's process does it.
- The plugin follows the host's tempo and transport. Every plugin of the Performance gets the
  host's tempo, time signature, position and play state in place of the Performance's own, from
  the frame the host gives them at; between two of them the position moves on at the tempo. A
  value that is no number, or no time signature, is as if not given: the last good one holds, or
  the Performance's tempo before any. The host's stop ends what note effects hold, as the panel's
  STOP does, and a scene set to wait for the bar waits for the host's. A host with no transport
  leaves the Performance at its own tempo, stopped. The Performance's saved tempo is not changed.
  The host's loop range and its tempo's change per sample are not passed to the plugins. A VST3
  host may give a plugin only what it asks for, and clap-wrapper asks for nothing, so the build
  patches it to ask (`hosts/plugin-clap/clap-wrapper-transport.patch`).
- Every event of a block plays, however many the host sends in one. A reset cuts every voice and
  tail at once, and the notes and transport that come after it play from their first frame.
- Of several loads asked for in a row, the status tells the last one's end: loading until then.
- What an instance writes for a restore or a save is in new folders of its own in the temporary
  folder, private to the user and gone with the instance or the save.
- These four, like the transport, are the Rust core's and shell's (#813); the C++ ones, since deleted, dropped a
  block's events past 256, ignored a reset, said ready between two loads and shared one folder.

### UI

The Rust UI is embedded in the DAW's window, scaling with it ([RFC 0019](0019-adaptive-ui.md)).
Plugins that draw their own editors open them in their own windows, as in the host.

- It is the desktop's UI, with the Performance, Library and Settings apps ([rust-ui](../rust-ui.md#in-a-daw)),
  one for each instance, a client of the instance's Session through a control socket in the instance's
  private folder. The instance's control thread answers it; the audio thread has no part in it.
- It opens on the Library until a Performance is picked, then on that Performance.
- What is changed in it marks the DAW's project as changed; what the DAW automates does not. An open
  Performance replaces a saved one that did not open, which the project otherwise keeps as it came.
- The DAW's window sizes it freely, down to 900 by 620. macOS and Windows windows, and X11 on Linux: a
  Wayland desktop shows it through its Xwayland, as CLAP embeds no Wayland windows.
- The DAW keeps its keys, the space bar among them. The editor takes the ones that move through lists
  (arrows, Page Up and Down, Home, End, Return, Escape, Backspace, Tab), and every key while a name is
  typed or the keys play its piano. Command, and Control on Linux and Windows, are always the DAW's.
- A plugin's own window is a plugin in the DAW's process's on Linux. On macOS only a plugin in a worker
  has one: AppKit is the DAW's main thread's, which the engine is not on.

### Formats and licenses

CLAP, VST3, AU, then AAX.

- CLAP is MIT and AU needs no license beyond Apple's tools.
- The VST 3 SDK was dual-licensed (GPLv3 or Steinberg's proprietary license); Steinberg's SDK
  repository now states version 3.8.x is under the MIT license and that the other two are no
  longer available (read 2026-11-29, [RFC 0048](0048-plugin-sdk.md#5-export-beyond-oscairn)).
- AAX needs an Avid developer account, the AAX SDK (believed to be offered under GPLv3 now;
  verify in step 5) and PACE/iLok signing for release builds to load in Pro Tools.

The first public release includes the DAW plugin in CLAP, VST3 and AU. AAX is in the plan but
not necessarily first.

### The installer

The desktop installer (#292) installs the standalone and lets the user pick the plugin formats
(all selected by default), each into its standard folder ([how](../desktop-installer.md)). The release pipeline (#278) builds
them (step 14).

## Decisions

All by the owner, 2026-11-26 (#291):

1. Parameters: a fixed pool of stable slots, the Performance's controls always mapped, learn
   filling the next slot.
2. Which parameters by default: the universal controls; everything else by learn.
3. Saving: embed the Performance, reference packages and samples by ID and version, report what
   is missing, offer to collect.
4. Offline bounce: shedding and load limits off.
5. Outputs: main stereo plus 16 optional stereo outs, each part routable to one; MIDI by part
   channel.
6. Workers out of process, shared sample loading, host tempo and transport.
7. UI: Rust UI embedded; plugins' own editors in their own windows.
8. Formats: CLAP, VST3, AU and AAX; AAX not necessarily first.
9. Switching: the proposal above, accepted.
10. The DAW plugin is part of the first public release.

## Open questions

- AAX timing: whether AAX ships with the first public release or after it, once the SDK license
  and PACE signing are settled.

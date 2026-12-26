# RFC 0002: Parameter changes between plugins (oscairn.param-target)

**Status:** done, frozen (2026-11-25); was draft, implemented

## Progress

Checked when built and tested; the sections below say how.

- [x] The host offers `clap.event-registry` and accepts validated param-target events
- [x] Mappings in the graph, converted to the target's parameter events in the same block
- [x] Lock lanes in the step sequencer; Basic Synth parameters to lock
- [x] `oscairn-render --map`
- [x] A lane moves the plugin whose sound it follows, 512 samples late ([below](#a-lane-on-the-plugin-it-follows), #890)
- [x] A lane drives a control of [RFC 0011's control tree](0011-performance-ui-and-editors.md#the-control-tree), flattened into the graph at commit ([below](#lanes-driving-controls))

## Problem

A sequencer's per-step parameter locks, and automation lanes in general, need to change
parameters of *other* plugins: the synth's cutoff on step 3, the delay's feedback on step 9.
CLAP has no way to do this. A plugin's output `CLAP_EVENT_PARAM_VALUE` names only its own
parameters (`param_id` and `cookie`, no plugin instance), and no stable or draft extension
addresses another plugin's parameters (prior-art review, CLAP ecosystem notes).

## Decision

A small CLAP extension, defined in `core/clap-ext/include/oscairn-clap/param-target.h`.

- **Lanes, not addresses.** A plugin sends `oscairn_event_param_target` events on numbered
  output *lanes* (for the step sequencer, lanes 0/1 are the two track locks). It does not know what a lane
  controls. The host keeps a mapping from (plugin, lane) to (target plugin, parameter), set
  by the user or UI: `Graph::mapParamTarget(source, lane, target, param)`. Plugins stay
  independent of each other and of the host's node IDs, and one sequencer works with any
  instrument.
- **Values are relative to the target's range.** `SET` carries 0..1 over the target
  parameter's range; `MODULATE` carries an amount of -1..1 of that range. The host converts
  to the target's plain values (rounding stepped parameters).
- **Standard CLAP events at the target.** The host turns each lane event into a
  `CLAP_EVENT_PARAM_VALUE` (SET) or `CLAP_EVENT_PARAM_MOD` (MODULATE) for the target, at the
  same sample, with port, channel and key fields copied over. An explicit note ID is
  remapped through the source-to-target note connection; without that connection the
  per-note lane event is dropped and counted. Target plugins need
  no knowledge of the extension.
- **Same block, sample ordered** (but for [a lane on the plugin it follows](#a-lane-on-the-plugin-it-follows)). A mapping is a dependency: the target is processed after
  the source in every block, so the converted events arrive in the block they were sent, at
  their exact sample. Global/channel/key locks are ordered before notes at the same sample,
  so a step's lock applies to that step's note. Explicit per-note events follow same-sample
  notes so the destination ID exists before the event is delivered. A target takes at most
  512 converted events a block (`maxBlockEvents`) from every lane reaching it; past that the
  newest replaces the last one waiting for the same parameter, each point lost counted in the
  graph's dropped events, and the target is not reset.
- **Discovered through CLAP's own mechanisms.** The event space is obtained with the stable
  `clap.event-registry` extension (name `oscairn.param-target`); the Oscairn host returns
  space 1000. A host that does not know it returns false and the plugin sends nothing.
  Lanes are listed through the plugin extension `oscairn.param-target-lanes/draft` (count,
  and a name for each lane) so a UI can offer them: the host reads them when the plugin loads
  (in a worker too), and `graph.get` lists each plugin's `lanes`.

### Lanes driving controls

Decided 2026-11-08. Besides a direct mapping, a lane can drive a **control** (RFC 0011): the
control's `source` is (plugin, lane), and the lane's events reach every parameter under the
control, through its targets' ranges and curves, absolute or relative, and the summing rule,
as when the control's knob moves.

- **The lane gives the control its value, 0 to 1.** A SET event's value is the control's
  value. A MODULATE event's amount (-1..1) is added to the control's own value (its knob, saved
  in the Performance), clamped to 0..1: around the control's value rather than around 0.5, so
  the knob sets the center a modulator swings about, and a control left at 0.5 is swept whole
  by a full bipolar swing (a unipolar one, 0..1, with the control at 0).
- **The control fans out as its knob does**: to any number of targets, each with its own range,
  curve and absolute or relative setting.
- **Delivery is decided per target, not by the lane's mode.** An **absolute** target gets a
  `CLAP_EVENT_PARAM_VALUE`, which sets the parameter: the value the control gives it there, with
  every other control's offset on that parameter where it is (the summing rule). A **relative**
  target gets a `CLAP_EVENT_PARAM_MOD`: its offset (its point in its range less a half) on top of
  the parameter's own value, which stays as it is, so the saved Performance and undo are
  untouched and the parameter can still be turned by hand while it is modulated. A relative
  target is therefore left out of the summing rule's stored value, and moving a lane-driven
  control's knob does not set it; it moves at the lane's next event. Under a control the lane
  drives through another, a relative target is modulation too, the path running through the
  control between. Several relative targets on one parameter add up into one modulation amount:
  the lane's event carries the others' offsets where their controls are.
- **A knob's relative targets are modulation too** (RFC 0011, built 2026-11-09). However a
  control is driven, a relative target on a parameter that takes CLAP modulation
  (`CLAP_PARAM_IS_MODULATABLE`) is a `CLAP_EVENT_PARAM_MOD`. For a control moved by a knob, the
  Session sends each such parameter's summed modulation through the graph's queue
  (`Graph::queueModulation`), heard at the next block's first sample; the controller input does
  the same from its MIDI thread. A parameter some lane already reaches as modulation is left to
  the lane, whose events carry the knobs' offsets. A parameter that does not take modulation
  falls back to the summed value, as before.

That is how CLAP itself separates the two: a parameter's value against modulation of it. A
MODULATE lane's natural targets are relative ones, which the Routing view makes when a lane is
connected to a parameter there (RFC 0011's control lines).

**Flattened at commit, sample-accurate.** The control thread is not in the per-sample path:
when the graph is committed, the Session flattens the tree under each lane's control into its
final parameters (`Graph::setControlTargets`), each a path of curves from the control down
(the control targets on the way, then the parameter's own) with the summing rule's rest (the
base and every other control's offset) folded into the last. The graph converts each lane
event at every one of them in the audio thread, in the same block and at the same sample,
with no allocation; the targets come after the source in the processing order. The flattening
is redone at every commit and when a control is played (its value, or another control's on the
same parameter, changes the rest), handed over with the plan as everything else is. Part levels,
mutes and sends under such a control move too, as live gains ramped from the lane's sample (RFC 0011, #812), and a morph
is flattened into a target for each thing its two scenes hold differently (#828).

A direct mapping of a lane (`mapParamTarget`) is kept as it was, beside any control the lane
drives: the sequencer's locks use it.

### A lane on the plugin it follows

Decided 2026-12-25 (#890). An envelope follower's lane may move the plugin whose sound it follows, such as the synth of the
part it sits in. The source then renders after its target, so its events cannot arrive in the block they were sent.

- **They arrive 512 samples late** (`LANE_DELAY`, 10.7 ms at 48 kHz), each at the sample it was sent plus 512, the same at
  every block size, in process and in workers. The value is worked out when the lane sends it.
- **Which lanes:** where the target's sound reaches the source, by audio connections or through the notes and sound of
  the plugins between (an arpeggiator before the synth as well). The planner finds them at each commit; there is no setting, and
  nothing is saved. Every other lane keeps its same-block delivery.
- **What is still refused:** a loop of sound or of notes, a lane on its own plugin, and a loop that comes back only
  through notes or other lanes, as they have no such delay.
- **512 is the longest block** the audio host and the DAW plugin give the graph. A graph made for longer blocks
  (`oscairn-render --block 1024`) refuses such a lane.
- A target holds up to 1,024 events on their way, with no allocation on the audio thread; past that the newest replaces the
  last one for the same parameter and is counted as dropped. A new plan takes over the events on their way to a plugin that stays,
  unless the lane no longer reaches that parameter.
- Part levels and what a morph moves are as before: where the lane's plugin hears them, they follow only the knob.

## Implementation

- `core/clap-host`: the host offers `clap.event-registry`, accepts param-target events from
  plugins (validated: size, mode, finite value), returns them in `outputEvents()`, and never
  delivers events from non-core spaces to a plugin.
- `core/engine` (`Graph`): mappings in the graph, as dependencies in the processing order;
  conversion to CLAP parameter events for the target in the same block.
- `plugins/step-sequencer`: one lane per track, a lock value per step, sent at the step's sample before
  its note. `plugins/lfo`: one MODULATE (or SET) lane, a point every 32 samples, closer at high rates
  (at least 16 a cycle, to 1,357 Hz). `plugins/motion-sequencer`: one SET lane, a point at each step and every 32
  samples while it moves. `plugins/envelope-follower`: one SET lane, a point every 32 samples while the loudness of
  the sound through it moves.
- The host loads a plugin whose only outputs are its lanes (`oscairn.param-target-lanes` with a
  lane): a modulator needs no audio or note output. `plugins/basic-synth` has parameters to lock (Brightness, Level).
- `oscairn-render --map SRC.LANE=DST.PARAM`.
- `core/control` (`Session::setMacroSource`, `flattenControls`): a control's `source`, saved in
  the Performance and Sound, undoable, `controls.source` and each control's `source` in the
  control protocol; a lane that would reach its own plugin, through the controls and the
  graph's connections, is refused, except where it [arrives late](#a-lane-on-the-plugin-it-follows).

## Verification

`param-target` test: lane 0 mapped to the gain of a test instrument whose output while a note
is held is exactly its gain. Every step's output equals that step's lock value from the
step's first sample, with 256- and 37-sample blocks; without the mapping the gain stays at
its default.

`control-source` (and `control-source-workers`, every plugin in a worker): the sequencer's lane 0
drives a control whose two absolute targets are the gains of two test instruments, one range reversed
(0.2 to 0.6, 0.6 to 0.2); each output equals its mapped lock from every step's first sample, with
256- and 37-sample blocks; with a second control's relative target on one gain moved by its knob,
that output adds its offset (the summing rule) from the next step; the source is refused for a
lane reaching its own plugin (through the control, a target or a mapping back), survives a save
and load, and is undone.

`note-routing` checks explicit per-note lane ID remapping and ordering after same-sample
notes. Not yet verified by a test: the ordering of global locks before notes at the same sample (the test
instruments read parameters every sample, so the order does not change their output).

The `MODULATE` path has its first first-party sender, the Oscairn LFO (`plugins/lfo`).
`control-source` drives a control at 0.5 with its lane (sine and triangle, 3 Hz, depth 0.5), the
control's two relative targets the gains of two test instruments (0.3 to 0.7, and reversed),
which add their gain's CLAP modulation to their gain: at each of the LFO's points (every 32
samples) and up to the next, each output equals 0.5 plus that target's offset at the LFO's
value there, with 256- and 37-sample blocks and with every plugin in a worker; the swing is
±0.2, and the gains' own values stay at 0.5. The LFO on the Basic Synth's Brightness through a
relative target changes its sound while Brightness keeps its value. At 1,000 Hz (a point every
3 samples) four relative targets get every point, every sample checked, with nothing dropped.

The envelope follower (`plugins/envelope-follower`) in `control_source.rs`: its lane through a control moves one test
instrument's gain with another's sound, in that sound's chain and at the end of a wire of its own, with 256- and
37-sample blocks, in the engine, in workers and in plugin hosts; every sample is what the follower's rule gives for the
sound played.
`control-source` also has a level follower's lane move the gain of the synth it hears, every sample checked against the gain
worked out 512 samples back, in blocks of 512, 256, 100 and 37, in process, in workers and in plugin hosts, with commits
on the way and nothing allocated; then saved and loaded, the lane taken away, a loop of sound refused, and the lane refused in a graph of
1,024-sample blocks.

## Open questions

- A lane that moves the plugin whose sound it follows (an envelope follower on its own part's synth, which the MODX has).
  Within a block that is a loop, so it is refused; it would need the lane's events a fixed time late, whatever the block size.
- Should the header be licensed permissively (MIT) so other hosts and plugins can adopt it?
  It is AGPL-3.0-or-later like the rest of the repo for now.
- Whether to propose it to the CLAP project as a draft extension, and how it should relate to
  `CLAP_EVENT_PARAM_MOD`'s per-note modulation and to host-side modulation routing.
- Lane metadata beyond a name (units, default mapping hints, bipolar or unipolar).

The two-track sequencer exposes global (default) and channel-scoped locks. The desktop
Brightness locks action selects channel scope; generic LV2 control ports need global
scope. The graph does not silently widen a channel address into a global change. See [the parameter contract](../../plugins/README.md#step-sequencer-020).

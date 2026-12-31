# Reference plugins

These are ordinary CLAP modules, built by `plugins/CMakeLists.txt`. They do not depend on
JUCE or a particular panel layout. Start with the [developer guide](../docs/developer-guide.md)
for build commands and the contracts for a new plugin.

| Plugin | Source | Demonstrates |
| --- | --- | --- |
| Basic Synth | [lib.rs](basic-synth/rust/src/lib.rs), in Rust on the [SDK](../sdk/rust/README.md) | Polyphonic instrument, sample-timed parameters/expression, native sound contexts, channel parts and per-voice output buses, pitch bend and the mod wheel, `oscairn.ui` hints with roles |
| Step Sequencer | [lib.rs](step-sequencer/rust/src/lib.rs), in Rust | Note-only source, transport timing, editable steps and parameter-lock lanes |
| LFO | [lib.rs](lfo/rust/src/lib.rs), in Rust | A modulator with no sound: a MODULATE param-target lane to parameters and controls, free or transport-synced rate, `oscairn.ui` hints |
| Motion Sequencer | [lib.rs](motion-sequencer/src/lib.rs) | One lane of a motion sequence, in Rust on the [SDK](../sdk/rust/README.md): a SET param-target lane to parameters and controls, at the tempo or free, starting with the notes |
| Envelope Follower | [lib.rs](envelope-follower/src/lib.rs) | An effect that passes its sound unchanged, in Rust on the [SDK](../sdk/rust/README.md): how loud it is on a SET param-target lane to parameters and controls |
| Test Sampler | [test_sampler.cpp](../core/engine/tests/test_sampler.cpp), built for the tests, not installed or bundled | A stand-in for the Oscairn Sampler (its own repository): one WAV per sound named by an SFZ-shaped patch, resolved through the asset store, held in memory and played from its start, with the library, folder and file saved in its state |
| Test Delay | [test_delay.cpp](../core/engine/tests/test_delay.cpp), built for the tests, not installed or bundled | A stand-in for Oscairn Delay (`org.oscairn.delay`, shipped from oscairn/effects): independent native effect contexts, parameter/state APIs, tails and tempo glide, a `mix` role |
| Split / Join | [lib.rs](splitters/rust/src/lib.rs), in Rust on the [SDK](../sdk/rust/README.md) | The nodes at either end of a part's left/right, mid/side and band lanes (RFC 0011 step 3): two plugins in one bundle, fixed ports, the mode a parameter; Linkwitz-Riley crossovers whose bands sum flat |
| Transpose / MIDI Delay | [lib.rs](midi-effects/rust/src/lib.rs), in Rust, [behavior](midi-effects/README.md) | Held-note mapping, pressure/sustain, bounded sample-timed event queues and portable state |

Split / Join 0.1.1 fuses the crossover biquad's multiply-adds (`std::fma`) so every compiler and CPU matches the Rust build, and computes the mode index before indexing the names so GCC 13.3's Join mode texts are right. Split / Join 0.1.2 takes a non-finite input sample as silence and flushes a decayed filter tail to zero.

[Modular](modular/README.md), chillbeast's patchable grid synth, is no longer built or bundled here: it is moving to a repository
of its own (#441), and its source stays in `modular/` until then.

There is no arpeggiator in the current tree. Automatic Sound/effect-chain management is
not implemented; explicit routing supports independent chains and preserved tails. These small plugins are executable references, not a complete production
synth/preset library. Keep stable IDs and license notices when adapting their source.

Basic Synth and the Test Sampler share one implementation of native context ownership, voice
release rules and snapshots: [sound-contexts-plugin.hpp](../core/clap-ext/include/oscairn-clap/sound-contexts-plugin.hpp),
part of the MIT plugin SDK beside the extension headers.

## Basic Synth sounds

One instance shares 128 voices across up to eight prepared sound contexts (including
Default) and 16 MIDI channel assignments. Each context owns all fourteen parameters;
held voices retain their context when new notes switch to another sound. Oscillator
and sine pitch-LFO phases are per voice and restart at note-on.

| Parameter ID | Control | Plain values |
| --- | --- | --- |
| 1 | Brightness | 0–1; envelope opens the two-pole low-pass filter |
| 2 | Level | 0–1 |
| 3 | Pressure | 0–1; aftertouch filter depth |
| 4 | Oscillator | 0 = saw, 1 = detuned saw pair, 2 = square |
| 5 | Detune | 0–50 cents either side of the note, saw-pair mode only |
| 6 | Pitch LFO rate | 0–40 Hz |
| 7 | Pitch LFO depth | 0–200 cents either side of the note |
| 8 | Output bus | 0 = Main, 1–8 = separate stereo sound buses; captured at note-on; reads as "Main", "Bus 1" to "Bus 8" (a number is accepted too) |
| 9 | Pitch bend range | 0–24 semitones either way at full bend; default 2 |
| 10 | Mod wheel | 0 = vibrato (default), 1 = off |
| 11 | Attack | 0–2 s, linear; default 0.002 |
| 12 | Decay | 0–2 s time constant, exponential toward the sustain level; default 0.25 |
| 13 | Sustain | 0–1; default 0.35 |
| 14 | Release | 0–2 s time constant; default 0.12 |

The saw and square edges use PolyBLEP correction; the saw pair is averaged to keep
its level comparable to a single saw. A zero LFO rate or depth disables vibrato.
Pitch bend applies per MIDI channel to held and released voices, smoothed over about 5 ms.
The mod wheel adds vibrato through the pitch LFO: at full wheel, as much depth again as
Pitch LFO depth, or 50 cents when that is 0, at the LFO's rate, or 5 Hz when that is 0.
Its state is `oscairn-synth-2`; version 1 states, saved before parameters 9 and 10 existed,
are refused. A sound saved before parameters 11 to 14 existed loads with their defaults, the
envelope it had.
Continuous parameters support sample-timed automation/modulation; oscillator mode is
stepped. The envelope's four stages are on an Envelope page, described to Oscairn's editors as
an ADSR view (`oscairn.ui` draft 4), which draws its curve to drag; their defaults are the
envelope it had when fixed. Stereo outputs carry the same signal.

Its factory presets, published through CLAP preset discovery and prepared as sound contexts
([RFC 0005](../docs/rfcs/0005-sound-contexts.md#presets)), include **Detuned saws** (±7 cents)
and **Square vibrato** (18 Hz, ±70 cents), alongside Warm, Bright and Pressure swell; the
desktop picker lists them after Default. Choose a prepared sound
and press **Use sound**. Per-channel assignments are available through `sounds.select`;
the picker switches all channels together. These sounds still share the basic filter
and envelope shape; there is no general modulation matrix, sample playback or FM synthesis.

The proposed [native portability and DAW delivery contract](../docs/rfcs/0006-packages-and-portability.md)
adds manifest/lock-based installation, shared dependencies and standard-format desktop
exports. "Native" does not require running the Oscairn app: direct plugins should work in
compatible hosts using standard APIs. Current references build as CLAP only; VST3/AU and
individual standalone exports, and the native portability qualification, remain planned.

## Independent Delay contexts

The Test Delay supports `oscairn.effect-contexts/draft` (the Oscairn Delay released from oscairn/effects does
not, as of 0.5.2): up to 16 logical effects share an engine,
with independent CLAP lifecycle, parameters, state and histories. Its IDs are 1 = Delay
beats (0.0625–4, default 0.75), 2 = Feedback (0–0.95, default 0.45), and 3 = Wet (0–1,
default 0.3). Dry stays at unity. The history capacity is two seconds; longer beat values
are capped to that capacity at slow tempos. Default tempo without transport is 120 BPM.

Use `Graph::add_effect_context(source)` or `effects.create` through control, then connect
normal audio routes. This preserves serial dependency ordering even when siblings share
an engine. `effects.resources` reports memory/capacity and whether history remains.
See [RFC 0007](../docs/rfcs/0007-effect-contexts.md) for retirement and measurements.

## Step Sequencer 0.2.2

Two tracks and A/B patterns share transport; each pattern has a 1–16-step length per track.
Tracks have separate MIDI channels and mutes. Track 2 defaults muted, channels default to
MIDI 1 and 2. A launch request waits for the next bar (CLAP time signature, 4/4 fallback),
or selects immediately while stopped. Launch resets both cycle phases; stop/seek/channel
changes/mutes send matching note releases. Sound release tails continue in the instrument.
Sixteenth-note steps use a half-step gate. Swing and variable gate length are not implemented.

[`params.rs`](step-sequencer/rust/src/params.rs) holds the IDs, ranges and defaults, and a test there holds this table to it. All IDs below use
zero-based pattern `p`, track `t`, and step `i`:

| ID | Meaning / values |
| --- | --- |
| 1 | Requested pattern, 0=A / 1=B |
| 2 | Playing pattern, read-only |
| `10 + 10*t` | MIDI channel, 0–15 (displayed as 1–16) |
| `11 + 10*t` | Mute, 0/1 |
| `12 + 10*t` | Playing step, read-only, −1 stopped / 0–15 |
| `13 + 10*t` | Lock scope, 0=global (default) / 1=track channel |
| `10000*p + 1000*t + 50` | Track length, 1–16 |
| `10000*p + 1000*t + 100 + i` | Step enabled, 0/1 |
| `10000*p + 1000*t + 200 + i` | MIDI note, 0–127 |
| `10000*p + 1000*t + 300 + i` | Normalized lock, 0–1 |

There are 206 parameters, 203 writable. The parameter-only snapshot captures all patterns,
channels, mutes, scopes and the launch request; live playheads/queued timing are not persisted.
Performance reopening stops/rewinds and makes the saved request active. Recreate development
saves after incompatible changes; supporting earlier Oscairn plugin versions is not required
by the [development policy](../docs/developer-guide.md#initial-development-compatibility-policy).

Lanes 0/1 belong to tracks 1/2. Locks precede their notes and use wildcard note/key/port;
channel scope selects the track's channel. Native contexts support this addressing.
Global is the plugin default so generic mappings to global-only targets keep working.
For an ordinary LV2 control port or a CLAP parameter without per-channel automation, keep
that track's scope global. Global locks affect the entire target; two lanes
mapped to the same global parameter are ordered by track. If two channels select the same native
context, they share its patch edits; select distinct contexts for independent locks.

`step-sequencer-cargo` holds every output to what the C++ plugin this one replaced gave
(`rust/tests/vectors.txt`). `graph_sequencer` (in `control-rust`, `core/control/rust/tests/graph_sequencer.rs`) checks different lengths/channels, mute/channel release identity,
inactive edits, launch cancellation and exact 3/4 and 4/4 boundaries across 37/512-frame
blocks with allocation guards. Performance and sound-picker tests cover persistence and
channel-specific sound/mapping selection. Audible acceptance is tracked separately.

## LFO

`org.oscairn.lfo` (`oscairn-lfo.clap`, 0.1.2) has no audio output and no sound: it sends on one
param-target lane, **LFO** (lane 0, [RFC 0002](../docs/rfcs/0002-param-target.md)), which the
user maps to a parameter or makes a control's source ([RFC 0011](../docs/rfcs/0011-performance-ui-and-editors.md#the-control-tree)).
In a part's chain it lets the part's notes and sound by, wherever it stands, and a control of the part may move the part's
effects with it ([Part and Sound LFOs](../docs/performance-format.md#part-and-sound-lfos)).
It sends a point every 32 samples of its own count (1.5 kHz at 48 kHz), whatever the host's
block size, and one at each note that restarts it, each the shape's value at that sample. Above
about 94 Hz (at 48 kHz) the points come closer, to keep at least 16 a cycle, down to one every
sample: every 3 samples at 1,000 Hz, every 2 at the top, 1,357 Hz (64 points in a 128-sample
block).

| Parameter ID | Control | Plain values |
| --- | --- | --- |
| 1 | Rate | 0–1, a position on a log scale from 0.01 Hz to 1,357 Hz (Yamaha's Extended LFO), free; value texts in Hz; default 1 Hz (0.39) |
| 2 | Sync | 0 = free, 1 = synced to the transport's beat |
| 3 | Synced rate | a cycle of 0 = 4 bars, 1 = 2 bars, 2 = 1 bar, 3 = 1/2, 4 = 1/4 (default), 5 = 1/8, 6 = 1/16, 7 = 1/32 |
| 4 | Shape | 0 = sine, 1 = triangle, 2 = saw, 3 = square, 4 = sample and hold |
| 5 | Depth | 0–1; default 1 |
| 6 | Phase | 0–1 of a cycle where it starts (and restarts); default 0 |
| 7 | Retrigger | 0 = off, 1 = each note on its note input restarts it at Phase |
| 8 | Polarity | 0 = bipolar (−Depth to +Depth), 1 = unipolar (0 to Depth) |
| 9 | Mode | 0 = MODULATE (default), 1 = SET |

MODULATE sends the amount; through a control it is added to the control's value, so a bipolar
LFO swings around the knob. SET sends a position, 0.5 ± Depth/2 bipolar or 0 to Depth unipolar.
Synced while the transport plays, its phase follows the song position; stopped, or free,
it runs on. Sample and hold draws a new value at each cycle
from a fixed seed, so a render repeats. It has no state extension: the host saves its
parameters. `control_source` (`core/control/rust/tests/control_source.rs`) checks its sine and triangle at every point through a control's
relative targets, in the engine and in a worker, at 3 Hz and at 1,000 Hz (four targets, every
point, nothing dropped); its other shapes, Sync, Retrigger and SET are not checked by a test yet.

Its limits at high rates:

- Saw and square are band-limited with polyBLEP once the points come closer than 32 samples, so
  their steps alias less; triangle is not, and sample and hold is a new random step each cycle,
  which at hundreds of Hz is noise that aliases as it is.
- A point is a parameter event. A target that applies parameter events once per block, rather
  than at their sample, steps once per block however many points arrive.
- It is modulation by parameter events, not an audio signal: the target holds each point until
  the next. True audio-rate modulation, FM above all, needs an audio-rate signal path, which
  CLAP's parameter events are not ([roadmap](../docs/roadmap.md)).
- A target takes 512 points a block from all the lanes reaching it. At the top rate a lane
  brings it 64 in a 128-sample block, 256 in a 512-sample one; past 512 the graph thins them,
  each newest point replacing the last one waiting for the same parameter, and counts each point
  lost in its dropped events. `control_source` reaches that with three controls on one gain in
  512-sample blocks: the points are thinned and counted, and the target is not reset.

## Motion Sequencer

`org.oscairn.motion-sequencer` (`oscairn-motion-sequencer.clap`, 0.1.4) has no audio output and no
sound. One instance is one lane of a motion sequence: 1 to 16 steps, each a value and a curve
through it, sent on one param-target lane, **Motion** (lane 0, [RFC 0002](../docs/rfcs/0002-param-target.md)),
which the user maps to a parameter or makes a control's source
([RFC 0011](../docs/rfcs/0011-performance-ui-and-editors.md#the-control-tree)). A control may carry
it to several parameters, each with its own range and curve.

- **A Part's lanes** are instances in that Part.
- **A Super Knob sequence** is an instance whose lane is the Super Knob control's source.
- **A switch per Part, and one for all of them**, is a control on the lanes' Switch.
- **Other sequences to choose from** are scenes: a scene keeps the lanes' parameters.

A lane says its value where a step starts and every 32 samples while it moves, whatever the host's
block size, and nothing while it stands still. It runs from when it is loaded or switched on, and
starts again with the first note it is sent.

| Parameter ID | Control | Values | Default | |
| --- | --- | --- | --- | --- |
| 1 | Switch | Off, On | On | Off, the lane rests: 0, or the middle, 0.5, when bipolar; turned on, it starts from step 1 |
| 2 | Loop | Off, On | On | Off, it plays once and holds the end of the last step |
| 3 | Sync | Off, Tempo, Beat | Tempo | Off: Speed. Tempo: Grid and Unit Multiply at the host's tempo, from the note. Beat: as Tempo, starting on the next whole beat; until then a lane at rest rests and a playing one goes on |
| 4 | Speed | 0 to 20 | 4.00 steps/s | With Sync off, whatever Grid and Unit Multiply say |
| 5 | Grid | 1/32, 1/16 triplet, 1/16, 1/8 triplet, 1/8, 1/4 triplet, 1/4 | 1/16 | A step's length |
| 6 | Unit Multiply | 50%, 66%, 75%, 100%, 133%, 150%, 200%, 266%, 300%, 400%, 600%, 800%, 1600%, 3200%, 6400% | 100% | Times that length: 200% is half as fast. 66%, 133% and 266% are 2/3, 4/3 and 8/3 |
| 7 | Key On Reset | Off, First, Each | First | Which later notes start it again from step 1: none, one played with no other held, or every one |
| 8 | Polarity | Unipolar, Bipolar | Unipolar | Bipolar steps move from the middle, 0.5, up or down to their value |
| 9 | Amplitude | 0 to 1 | 1.00 | Scales the steps toward the rest (0, or 0.5 when bipolar) |
| 10 | Smoothing | 0 to 1 | 0.00 s | The time constant of a one-pole filter on the value; a start is not smoothed |
| 11 | Length | 1 to 16 | 16 | The steps played |
| 12 | Loop Start | 1 to 16 | 1 | The step it loops to after the last; the first pass starts at step 1 |
| 13 | Delay | 0 to 32 | 0 steps | It rests this many steps after each start |
| 14 | Fade In | 0 to 32 | 0 steps | Then grows from the rest over this many |
| 15 | Velocity Low | 1 to 127 | 1 | A note that would start it, softer than this |
| 16 | Velocity High | 1 to 127 | 127 | or louder than this, puts it to rest instead, until one within them |
| 17 | Curve A | Ramp, Hold, Custom | Ramp | From the rest to the step's value: evenly, at once, or along saved points |
| 18 | Curve B | Ramp, Hold, Custom | Hold | The other curve a step may use |
| 19 to 34 | Step 1 to Step 16 | 0 to 1 | 1.00 | Each step's value |
| 35 to 50 | Step 1 Curve to Step 16 Curve | A, B, A reversed, B reversed | A | Each step's curve; reversed, from the value to the rest |

The saved state is the Rust SDK's ([state.rs](../sdk/rust/oscairn-plugin/src/state.rs)). Its body,
version 1, is the **Custom** points, which no parameter shows: for Curve A, then Curve B, a count
(one byte: 0, or 2 to 128) and that many little-endian 64-bit floats within 0 to 1, spread evenly
over the step and linear between. A converter writes measured curves there. Custom with no points
is the ramp. A state with any other body is refused. A scene keeps the choice of curve, not the
points.

The rules follow a MODX's as measured; its Speed `s` is `8 s / 127` steps a second here. Not here:
its Random, its Swing, Sync to the arpeggio and the trigger button. A lane with Sync off delays
and fades by steps here, not by time.

## Envelope Follower

`org.oscairn.envelope-follower` (`oscairn-envelope-follower.clap`, 0.1.3) is a stereo effect that passes
its sound unchanged and says how loud it is on one param-target lane, **Envelope** (lane 0,
[RFC 0002](../docs/rfcs/0002-param-target.md)), which the user maps to a parameter or makes a control's
source ([RFC 0011](../docs/rfcs/0011-performance-ui-and-editors.md#the-control-tree)).

- **Following a part, a bus or an audio input:** put it at that place in the chain, or wire the sound
  to it and leave its output unconnected.
- **It hears what reaches it**: a follower in a part's chain is before the part's fader.
- **What is before it, late.** A lane that moves a plugin whose sound it follows reaches it 512 samples
  late, whatever the block size (#890). Effects after it in the chain, and other parts, are moved at once.

| Parameter ID | Control | Values | Default | |
| --- | --- | --- | --- | --- |
| 1 | Gain | -24 to 24 | 0.00 dB | Added to the level; 24 dB is a quarter of the lane's range |
| 2 | Attack | 1 to 40 | 26.00 ms | The time constant while the sound is above the level |
| 3 | Release | 10 to 680 | 75.00 ms | and while it is below |

The two channels are rectified, added and smoothed by one pole, whose level in decibels is the lane's
value: 0 at -76 dB, 1 at +20 dB, evenly between. So a steady sine at full scale on both channels is
about 0.84, and after a sound ends the value falls in a straight line, faster the shorter the Release.
A sample that is not a number counts as silence. The lane has a point every 32 samples while the value
moves, whatever the host's block size, and none while it stands still; the plugin sleeps in silence. The
saved state is the Rust SDK's, the parameters alone.

The rules follow a MODX's followers as measured: eleven recorded levels, at several peaks, pitches, Attacks
and Releases, agree within 1.1 dB, where the recording itself steps by 1 dB. It moves its targets about
every 10 ms and starts 10 to 20 ms late; this one does neither. That the channels are added
is measured on a sound at the center and at one side; how it adds channels out of phase is not, and
here they do not cancel.

# RFC 0045: Audio scheduling and placement on small devices

Status: accepted 2026-11-13 but for decision 6, held ([decisions](#decisions-for-the-owner)),
from the FANTOM-07 measurements of that week and the owner's wishes and decisions of the same
day ([below](#the-owners-wishes)). Steps 1 to 3 are built (measurement
and an opt-in experiment); step 4, the miss policy, is built and changes what a missed block
does by default. Builds on plugin worker isolation
([RFC 0010](0010-plugin-worker-isolation.md)), parallel graph rendering
([RFC 0034](0034-parallel-graph-rendering.md)), resource budgets
([RFC 0025](0025-resource-budgets.md)), reliability levels
([RFC 0027](0027-reliability-levels.md)), sound contexts and shared instances
([RFC 0005](0005-sound-contexts.md), [RFC 0021](0021-sounds-performances-and-library.md)),
the voice budget ([RFC 0018](0018-voice-budget-and-stealing.md)), device profiles
([RFC 0024](0024-device-profiles.md)) and the system base
([RFC 0035](0035-system-base.md)).

## Progress

Checked when built and tested; the sections below say how.

- [x] 1. The worker allowance as one named quantity with its derivation in one place
      (`worker_allowance`, `core/engine/rust/src/worker_host/mod.rs`), a supported setting (`OSCAIRN_WORKER_BUDGET_US`, the
      profile's `compute.workerAllowance`); default unchanged ([status](#step-1-status))
- [x] 2. Blocks past the allowance counted apart: played late and silenced, in `session.status`,
      `engine.timing` and `oscairn-engine-timing` ([status](#step-2-status))
- [x] 3. The extra block, experimental: a listed plugin's worker one block late, opt-in per
      plugin ID, fixed at load (`OSCAIRN_WORKER_EXTRA_BLOCK`) ([status](#step-3-status))
- [x] 4. A missed block no longer ends the plugin's notes: no panic for a block the worker was
      handed; the events of a block not handed carried to the next; a short fade instead of a
      cut ([miss policy](#the-miss-policy), [status](#step-4-status))
- [x] 5. "Too slow" no longer restarts a worker that is making progress
      ([when a restart is right](#when-a-restart-is-right)) (#195)
- [x] 6. The allowance from the block's deadline and the graph's waves, behind its setting
      (`compute.workerDeadline`); no wait on a worker past the callback's deadline, always
      ([status](#the-allowance-from-the-deadline-step-6-status))
- [ ] 7. One profile field for the audio cores; the display and the app off them
      ([core placement](#core-placement))
- [ ] 8. The extra block entered and left under measured load, with hysteresis, per instance
      ([entering and leaving](#entering-and-leaving)) (#197)
- [ ] 9a. Fair voices between the parts of a shared instance: a share per context even without a
      CPU budget ([fair voices](#fair-voices-between-the-parts-of-one-instance)) (#199)
- [ ] 9. Share by default, split under load ([sharing](#share-by-default-split-under-load)) (#199)
- [x] 9b. The same layout on every load: which parts share an instance is the Performance's
      alone, whatever played before or is loaded already
      ([status](#the-same-layout-on-every-load-2026-11-13))
- [x] 9c. Parts apart by default: each part's instrument an instance of its own, a Performance
      saved sharing split as it opens; sharing where apart would not fit the memory, said;
      `OSCAIRN_SHARING=memory` shares as before ([status](#parts-apart-by-default-2026-11-17))
- [ ] 10. Readiness: a Sound not playable until prepared and warmed up, shown as loading
      ([first-use stalls](#start-up-and-first-use-stalls)) (#201)
- [ ] 11. The timing report: each part's latency state, misses by cause, panics caused by misses
      ([what the tools report](#what-the-timing-tools-must-report)) (#202)
- [ ] 12. The no-glitch guard, in the engine core in Rust ([the guard](#the-no-glitch-guard-2026-11-14)):
  - [x] 12a. Every plugin's notes can be given up, however it takes notes or reports its voices
  - [x] 12b. Lost blocks a trigger, on the lane and every instrument lane before it
  - [x] 12c. An instrument's lane limit leaves room for the chain after it
  - [x] 12d. The callback reaching its deadline a trigger, across every lane (a margin by profile)
  - [x] 12e. Effects at their cost awake, and a part's buses on its chain at admission
  - [ ] 12f. Bursts at note-on: a note's start cost counted when it starts (built in the core; not tested on a device yet) (#204)
  - [x] 12g. Step 5 above: "too slow" never restarts a worker making progress (#195)
  - [x] 12h. A chord from silence sounds whole: a voice-budget limit never below the voices admitted on the estimate alone
  - [x] 12i. Limit first: lost blocks and the deadline lower a voice-budget plugin's limit, a fade only as the backstop
  - [x] 12j. Each sound context of a shared instance its own limit
  - [x] 12k. A lowered limit comes back while notes are held: fast below its ceiling, probing above it, the ceiling aging out
  - [x] 12l. Losses far apart still shed (a loss within 2 s of the last), down to each part's last voice; a chain that cannot fit counted
  - [x] 12m. A plugin without the voice budget held under what lost, across keys struck again
  - [x] 12n. A voice comes back only where the measurements say it fits; a probe that loses doubles its wait until release
  - [x] 12o. The soft limit's fades leave each connection its last note, so every plugin of a Performance in one worker never leaves a part silent
- [x] 13. Plugin groups: a worker carries one or more plugins, the profile decides how many processes ([plugin groups](#plugin-groups-2026-11-15)) (built 2026-11-15 to 2026-11-16: e30752fb, 46abf2e2, 7a8943f8; sub-steps 13a to 13f)
  - [x] 13a. Nodes of one worker process whose audio flows between them rendered there in one round trip, any routing, sample for sample as apart
  - [x] 13b. A publisher on the own-host list (`com.example.*`): its plugins always in workers of their own
  - [x] 13c. `compute.workers` `chain`: a part's chain placed in one process as it loads
  - [x] 13d. Pool placement by group (a part's instrument alone while hosts allow, a group never split); `pool` 1 tested
  - [x] 13e. The engine's audio thread and the workers' their own core lists; with `chain` or `pool` a core per process
  - [x] 13f. Measured on the unit (Sick tines under each policy and core layout); `chain` the FANTOM-07's default

## Problem

On the owner's FANTOM-07 (four Cortex-A53 at 1.8 GHz, 1 GB, Linux 4.19 PREEMPT without the
real-time patch, 48 kHz, 128-frame blocks of 2.667 ms, performance governor), measured the week
of 2026-11-09:

- **The kernel is good enough.** `cyclictest` at FIFO 80 with a 2,667 µs interval for 30 s,
  engine stopped: worst latency 48 µs on core 0, 38 µs on core 1, average 6 µs. Every device
  interrupt is handled on core 0. Real-time priorities are granted (engine FIFO 80, helpers and
  workers' audio threads FIFO 70). Nothing was pinned.
- **The engine alone is comfortable.** Default graph (sequencer, synth, delay, each in its own
  worker), 15,000 blocks: callback p50 about 0.5 ms, max 1.4 ms; lateness max 0.36 ms; worker
  round trips 64–256 µs, max 0.52 ms; no misses. Load 0.13–0.23 at rest; a ramp of the built-in
  synth: 8 notes 0.28, 16 0.35, 32 0.53, 64 0.81.
- **The app drawing breaks it.** With the app drawing on the instrument's screen (software
  rendering under Weston and Xwayland): callback p50 about 1 ms, max 6.3 ms; lateness max
  3.75 ms; 2 misses in 40 s, the engine and two workers all stalled at the same instant for
  3–6 ms. The owner heard glitches.
- **Real instruments, one part each.** FM: clean to its 16-note cap at 0.23, about 18 µs of
  worker block per note. The Sampler: clean to 32 notes (worker block 936 µs at 8, 1,444 at 16,
  2,438 at 32, 2,855 at 48 where it failed on misses), and a stall on the first 8-note chord of a
  sample set not played yet. Analog (Surge-based): failed at one note, typical block 750 µs with
  stalls of 7–16 ms.
- **Sharing concentrates the work.** Several parts sharing one instance (RFC 0005, RFC 0021) are
  one worker, one core, one voice pool and one time allowance; the other cores idle.

Several Sampler blocks ran longer than the worker's allowance (1.33 ms) while the device never
underran: the rule that judged them is stricter than the device needs, and what it does on a miss
is worse than it needs to be ([below](#what-a-miss-does-today)).

## The owner's wishes

2026-11-13, recorded as given:

- Yes to reconsidering the half-block allowance per plugin; larger buffers for heavy
  instruments; keeping audio off the core the display uses.
- On buffer size: "i can hear the difference between 128 and 256 so idk if theres a way to
  automatically switch back and forth depending on performance."
- On sharing: "share by default split under load sounds great along with those other things":
  the device profile sets the bias between sharing (memory) and separate instances (CPU); voice
  limits follow the parts, not the instance, with the host's voice budget the real limiter; find
  out whether two Sampler instances can share loaded samples.

## The per-plugin time allowance

### The allowance today

`worker_allowance` (`core/engine/rust/src/worker_host/mod.rs`, built in step 1; in the C++ engine, deleted in RFC 0049
step 5, the same arithmetic had sat in `Process::setRate`, `core/plugin-host/src/WorkerHost.cpp`):

- **The quantity.** When the engine hands a worker a block (`WorkerHost::start`) it records the
  time; when it comes for the result (`finish`) it waits at most the allowance from that hand-over.
  The allowance is half the block's period: 1,333 µs at 128 frames and 48 kHz. Offline rendering
  waits 10 s instead. The period is that of the blocks the engine runs: until a block length comes
  twice in a row the most a block can be (the engine's 512 frames), then that length (`Process::follow`);
  so are the extra block's period and the misses in a row that end a worker. The worker's audio
  thread still gives macOS's time-constraint policy the most a block can be as its period
  (`makeRealtime`, set once as the thread starts); Linux takes only the priority from it, so the
  FANTOM-07 is not affected, and nothing waits on it: left as it is.
- **Why half.** RFC 0010 does not say; the code's reason, now written beside it, is that the
  graph's usual longest chain is two workers one after the other (an instrument, then its effect),
  and two whole allowances fit in a block. Since RFC 0034 a worker's wait counts from its own
  hand-over within its wave, so a chain of three workers (the default graph's sequencer, synth and
  delay are three waves) can in the worst case wait 1.5 periods: the rule does not actually
  guarantee the block, it relies on most workers being fast.
- **The override.** `OSCAIRN_WORKER_BUDGET_US` (whole microseconds above 0, up to 60 s), or the
  profile's `compute.workerAllowance`, replaces it. The tests use 50 ms. Nothing else changes it.
- **Too slow** is no failure since step 5 ([when a restart is right](#when-a-restart-is-right)): blocks late or silent
  (below) are counted, however many in a row, and the worker is left to go on. In the first two seconds after the
  worker's timing is warmed up (a load, a Performance opened, the first restart within a minute) they are its start's
  (samples read, pages touched), and a measure tick with misses then is not recorded as the plugin's cost
  (`Session::measure`). A block left unanswered for 250 ms, no other plugin of the worker handed one meanwhile, is a hang:
  the supervisor (every 10 ms) fails the worker and restarts it, at most 3 times a minute.

### What a miss does today

Until step 4 (below: [step 4 status](#step-4-status) says what a miss does now). Read in the C++ engine's `WorkerHost::start`, `WorkerHost::finish` and `Graph::process`'s `finish`
(`core/engine/src/graph.cpp`, the `if(!processed)step.host->panic();` line; deleted in RFC 0049 step 5):

1. **A block not finished within the allowance is silenced**, and the worker keeps rendering it;
   its sound is thrown away when it does finish.
2. **The next block is silenced at once if the worker is still busy** with the last one, and is
   never handed to the worker: its notes and parameter events are lost.
3. **Either way the host reports the block as not processed, and the graph then panics the
   plugin and clears the part's note routes.** Every note the part holds ends. One missed block,
   whose own audio would have been a 2.7 ms dropout, becomes every held note of that instrument
   cut. This is likely a large share of what the owner heard as glitches with the Sampler; it is
   unverified on the device (step 2's counts and step 11's report would show it).
4. A block found finished only after the allowance (the engine's own thread woke late, as when
   the display stalled everything for 3–6 ms) is played, and was counted toward "too slow" all
   the same, until step 5.

### Late and silent, counted apart (step 2)

`block_outcome` (`core/engine/rust/src/worker_host/audio.rs`) names the three outcomes the engine sees: **on time** (done when the
engine came for it, or found done within the allowance), **late** (found done past the allowance:
played) and **silent** (not done within the allowance, or not handed because the worker was still
busy: silenced, the dropout heard). `session.status` gives `lateBlocks` and `silentBlocks` and each
worker's `allowance`, `late` and `silent`; `engine.timing` gives each worker's since the last
reset; `deadlineMisses` keeps its old sum, which also holds a plugin's own block longer than the
period (measured inside the worker), and so can count one block twice.

### The allowance it should be

The allowance protects one thing: the device's deadline. What any worker may take depends on
what must still happen after it in the same block. Proposed:

- **A deadline per block,** not a share per plugin: the callback's start plus the period, less a
  margin for what the engine does after the last wave (mixing, taps, meters, the recorder's copy;
  measured per block, not yet on the FANTOM-07; and the reliability level's margin, RFC 0027).
- **Each worker waits until the deadline less the measured work of the waves after it on its
  path.** The plan already knows each step's wave and successors (RFC 0034); the engine already
  measures each step's cost (`Plan::Step::cost` for local plugins, round trips for workers). A
  worker whose output goes straight to the mix (an instrument with no effect after it, or the
  last effect) may use nearly the whole block; an instrument with a heavy effect after it waits
  less, by that effect's p99.
- **Parallel parts do not share an allowance:** they wait at the same time, so each may use the
  time to the deadline. Only serial chains divide it.
- With the Sampler's measured blocks, this alone would have made 1.4–2.4 ms blocks on time where
  it plays straight to the mix (2.667 ms less the engine's own work after it), without any
  latency (an estimate from the figures above, not measured).

This is step 6. It needs the engine to know the callback's start inside the graph (the host
already gives it to the session for `engine.timing`, `Session::blockTimes`), and it changes what
counts as late, so it goes behind its own setting first and becomes the default only after a
device measurement shows fewer silent blocks and no new underruns.

### The miss policy

In order of what to build (step 4):

1. **No panic for a block the worker was handed.** The worker has its events and will render
   them; a missed block's notes are not lost, only its audio. Report it as processed-but-silent
   (a new host result, or the graph telling a worker miss from a control silence), so the graph
   keeps the part's notes and routes. Panic only where events were really lost.
2. **Carry the events of a block not handed** (the worker still busy) into the next block handed,
   at time 0 and in order, instead of dropping them; then even that case needs no panic. Bounded
   by the event queue; on overflow, the panic as today.
3. **A short fade instead of a cut:** the block before a miss is already played, so the silent
   block starts with the last sample of the last good block faded to zero over about 1 ms, and the
   next good block fades in over 1 ms (the restart's 10 ms fade-in is already there). Repeating
   the last block with decay was considered and ruled out: on a pitched sound it is an audible
   buzz at the block rate, worse than a short gap.
4. **Late delivery** of a missed block, played in the next block instead of thrown away, is the
   extra block entered for one block; it shifts the part by a block from then on, so it belongs
   to [entering and leaving](#entering-and-leaving), not to the miss policy.

### When a restart is right

A restart loses the plugin's voices and costs 100 ms to seconds of silence; it fixes a plugin that
is stuck, not one that is slow. Step 5, built 2026-12-22 (#195):

- **Restart on a crash, a hang (a block unanswered for 250 ms), or memory over its limit,** as now.
- **Slow is not a reason.** The count of missed blocks in a row that failed a worker is gone. A worker that finishes
  every block but late is overloaded: the guard sheds load instead (12b, 12i; then the extra block, step 8, not built),
  its late and silent blocks are reported, and it is never restarted for them.
- **Progress is the worker's, not one plugin's.** The engine hands a plugin a block only once its last one is done, so a
  block handed to any plugin of a worker shows it moving. Several plugins, each long but under 250 ms, can keep a block
  of one waiting past 250 ms: that is no hang while the others are still handed blocks. A worker that stopped is seen
  250 ms after the last block handed to it: a plugin idle until then and first handed one during the hang puts that off
  once, by up to 250 ms more.
- **What it costs.** A plugin too slow for a shared host stays in it, where the count used to move it to a worker of its
  own after a restart: the plugins rendered after it in that host may be silenced with it, until the guard has shed enough.

Tested by `worker-failures` (every block past its allowance for 4 s: silenced, never restarted, blocks still finishing; a
hang restarted) and `plugin-hosts` (the same in a shared host; three plugins of 110 ms a block in one host, never
restarted; one stopped for 2 s in a shared host restarted, its neighbor back).

## Latency that adapts per part

The owner hears 128 against 256 frames, so the device stays at 128 and only heavy parts should
pay.

### One block late for one part

**The extra block** (step 3, built as an experiment): an instance in this state hands its worker
block N and plays block N−1, which the worker rendered during the last period. That part sounds
exactly one block late (2.67 ms at 128 frames); other parts are unaffected; the worker gets its
allowance plus a whole period for each block (4 ms instead of 1.33 at 128 frames), which covers
the Sampler's measured 2.4 ms at 32 notes and Analog's typical 750 µs, though not Analog's
7–16 ms stalls ([first-use stalls](#start-up-and-first-use-stalls)).

What it does to the rest:

- **Note timing between parts:** the delayed part is 2.67 ms behind the others. Layered parts
  playing the same notes flam by that much; for unlike sounds it is below what players notice
  (it is the latency difference between 128 and 256 frames for that part alone), for two
  near-identical layers it can comb. A layer group should enter the state together.
- **Effects:** effects after the part in its own chain follow it a block late, with nothing to
  do. Sends to shared buses (a Performance's reverb) carry the delayed sound into an undelayed
  bus, which is right: the send is late exactly as the dry part is.
- **Transport-following plugins** (an arpeggiator, a sequencer, tempo-synced LFOs) see block N's
  transport and are heard at N+1: a block behind the others. Note effects before the instrument
  are not delayed; only what the delayed instance renders is.
- **Recording:** the recorder copies taps at the end of each block (RFC 0020), so a part's tap and
  the main mix hold the part a block late, as heard. A multitrack recording of a part tap could be
  shifted back by the recorder (it would know each part's state); the main mix cannot be
  un-mixed and records what was heard, which is what the musician played to. MIDI is recorded as
  played. Proposed: shift part taps, not the mix, when step 8 makes the state automatic.
- **Plugin delay compensation** does not exist in the graph today (a host only reports
  `clap.latency`), so nothing has to be told; when it is added, the extra block is one block of
  latency for that node.

### Entering and leaving

Step 8, after the device has measured step 3:

- **The signal:** each worker's block time inside the worker (`Statistics::lastMicroseconds`, its
  distribution in `engine.timing`) against its allowance, over a window: enter when the p99 of
  the last second passes 80% of the allowance or any block is silent; leave when the p99 of the
  last ten seconds is below 40%. The gap between the two is the hysteresis, and leaving waits at
  least ten seconds after entering.
- **Entering** needs a block of sound that does not exist: the part repeats nothing; it plays one
  block of silence (or the 1 ms fade of the miss policy) and from then on is a block late. Best
  done when it misses anyway (the late delivery above): the dropout that would have happened
  becomes the entry.
- **Leaving** throws away one block: done only while the part is silent (the plugin reports sleep,
  or no voices for a second), so nothing is heard. A part that never rests stays late until it
  does.
- **Per instance**, as the state lives in its worker; parts sharing an instance enter together.

### Against switching the device buffer, and against a fixed setting

- **Switching the device's block** (128 to 256 and back) at run time is a device reopen: ALSA's
  period change needs the stream stopped; a gap of tens to hundreds of milliseconds, every part
  pays the latency, and every plugin is activated again at the new size. Ruled out as an
  automatic action; it stays a Settings choice.
- **A fixed profile setting** (a heavy plugin always a block late on this device) is simple and
  predictable, and a fine first use of step 3, but it makes the part pay all the time, including
  at rest.

Recommended: **the per-instance extra block, entered and left under measured load**, with a
profile list of plugins that start in it on a given device as the fallback while step 8 is not
built.

### Step 1 status

Built 2026-11-13. `worker_allowance(frames, rate, override)` in `core/engine/rust/src/worker_host/mod.rs`
holds the derivation and parses the override; the worker host calls it. `OSCAIRN_WORKER_BUDGET_US`
is documented in the developer guide as a supported setting; the profile's `compute.workerAllowance`
(0 to 1,000,000 µs) reaches it from the app (`hosts/common/rust/src/session_setup.rs`, unless the session set
it) and from `os/scripts/engine-args.py` for the headless session, which exports it. A malformed
value used to become 1 µs (`atol`); it now leaves the derived allowance. Tests: `control-session`
(the derivation at three block sizes, the override, malformed and out-of-range values),
`desktop-profile` (the field, refusals), `session-headless-engine-args`.

### Step 2 status

Built 2026-11-13. `block_outcome` in `core/engine/rust/src/worker_host/audio.rs`; the worker host counts `late` and `silent`
(a block not handed because the worker was busy is silent); `kick::clap::Statistics` carries
`lateBlocks`, `silentBlocks` and `allowanceMicroseconds`; the session sums them into
`session.status` and gives each worker's in `workers`; `engine.timing` gives each worker's
`allowance`, `late` and `silent` since the last reset (counted from the reset call); the remote
client reads them; `oscairn-engine-timing` prints a line per worker. Nothing that plays changed.
Tests: `control-session` (the outcome rule with given times), `worker-failures` (a 2 ms plugin
against the default allowance is silenced; late and silent are deadline misses; the reported
allowance), `control-local-stream` (both counts cross the socket), `control-json-*`
(`json_rpc.py`'s status shape).

### Step 3 status

Built 2026-11-13, experimental and off by default. `OSCAIRN_WORKER_EXTRA_BLOCK` lists plugin
IDs; each instance of one in a worker, in real time, is in the state for its life (read as it
loads). All of it is in `WorkerHost` (`startDelayed`, `finishDelayed`): two buffers of the
worker's block, one for the block handed and one for the block playing, so a block that cannot be
handed never overwrites the one playing; the wait for the last block happens as the next starts,
for what is left of the allowance plus a period; its output events, voice report, reset and
result come with it, so a panic or a note off takes effect exactly one block late, as everything
else does. The first block after loading is silent and processed; after a worker restart nothing
the old worker rendered is played. Offline rendering is never delayed. `roundTrip` in
`engine.timing` then spans about a period by construction; `block` in `session.status` (the time
inside the worker) is the one to read.

Test: `worker-extra-block`: against the same plugin in the engine, 40 blocks with notes on and
off and a panic come out one block late sample for sample with their events and results, through
`process()` and through `startProcess`/`finishProcess`; an effect in another worker beside it is
not delayed; a worker crashing on a note restarts, nothing stale plays, and a new note sounds a
block later as from a fresh instance; a graph of the Basic Synth into an effect, each in a
worker, comes out one block after the same graph without it, in waves and one step at a time.
A Performance change needs nothing more: a new instance starts with nothing to play, and one
retiring plays its last blocks a block late like the rest (reasoned, not tested).

### Transparent huge pages stall a worker's audio thread

Measured on the FANTOM-07 on 2026-11-13 (Linux 4.19, memory locked, audio threads SCHED_FIFO,
transparent huge pages on `madvise`): every 10.24 s, the grid of khugepaged's scan (`scan_sleep`
10 s), a worker's audio thread stalls for 5 to 23 ms while not running (its CPU time is a
fraction of the block's wall time, with one page fault per context switch). That fits
khugepaged holding the process's mmap lock while it collapses a 2 MB range, the audio thread
blocking in a page fault; the workers' 2 MB heap regions and 16 MB of the engine's carry the
`hg` flag. The fix, `disableTransparentHugePages` (`prctl(PR_SET_THP_DISABLE)`, from the engine,
which its workers inherit, and again from each worker's start), is built; `OSCAIRN_THP=keep`
leaves a process as it is, for measuring. Confirmation trial (transparent huge pages off
system-wide, then this change) pending.

### CPU wake-up latency

Measured on the FANTOM-07 (bundle c4bc60da and before): a worker's audio thread started 330 to
400 us after the engine handed it a block (`wake`), in every sample; cores 1 to 3 entered the
deep idle state `cpu-sleep` (exit latency listed as 1500 us) about 40 times a second each while
playing, core 0 never (it takes every device interrupt); cyclictest at priority 80 showed 44 us
at most. With a 1333 us allowance, a third of it went to waking up.

Built (2026-11-13): while its audio device runs, the engine holds a PM QoS request for no CPU
wake-up latency, the standard practice of audio servers: `/dev/cpu_dma_latency` opened, a 32-bit
0 written, the file kept open (`CpuAwake` in `hosts/audio/rust/src/audio_host/devices.rs`; taken when the
device starts, let go when it stops). The kernel then keeps every core out
of idle states whose exit latency is above 0, so no core sleeps deeply between blocks. Linux only;
needs no sysfs write; a device node absent or not writable (a desktop user who is not root) is
said once on stderr and the engine goes on. `OSCAIRN_CPU_LATENCY=keep` asks for nothing, for an
A/B on the unit. Power: the cores stay in shallow idle only while the device runs. Expected on the
unit (not measured): `wake` p50 from the 256-512 us bucket to under 64 us, and fewer silent
blocks at rest. Tested: control-session holds and lets go of a stand-in file, writes the 0,
keeps one request across a device restart, asks for nothing under `keep`, and goes on when the
node is absent; devices-fantom-start hands the variable on.

### The allowance from the deadline (step 6 status)

Evidence (2026-11-13, ST Final with the extra block on for the Analog and the Sampler): one
Sampler worker running long (3.07 ms mean, 8.6 ms max per block) made the engine's callback take
4,096 us at the median and 5.8 ms at most against a 2,667 us period, with 3,519 deadline misses in
10 s and every other part dropping blocks. The engine waited for the slow worker up to its
allowance plus a period (4 ms) inside the callback: a wait longer than the period overruns the
device whatever the allowance says, and starves every other part with it.

Built (2026-11-13):

- **A hard rule, always on where the engine runs an audio device:** no wait on any worker extends
  the callback past its deadline, the callback's start plus the period less a reserve for the
  engine's own work after the last wave (mixing, taps, meters, the recorder's copy). The host's
  callback sets the deadline for its length (`set_callback_deadline` in `core/control/rust/src/session/workers.rs`); the graph passes it to every wait
  (`set_worker_deadline` in `core/engine/rust/src/worker_host/face.rs`); the worker host's `finish` waits
  for the smaller of its allowance and the time to it. A block not done by then is given up as a
  block past the allowance always was (faded, its events kept, RFC 0045's miss policy). **With the
  extra block** see [below](#the-extra-block-under-the-deadline-2026-11-13). A host with no device
  (the tests, an offline render) sets no deadline, and the allowance alone applies as before.
- **The engine's reserve: 15 % of the period** (`mixingReserve`; 400 us at 128 frames and 48 kHz).
  Chosen, not measured: the engine's own work after the last wave was not measured apart on the
  unit. 15 % leaves 2,267 us for the waves at 128 frames.
- **Step 6, behind `compute.workerDeadline` (`OSCAIRN_WORKER_DEADLINE=1`), off by default
  everywhere:** each worker waits until its wave's deadline in place of its allowance: the
  callback's deadline less what the waves after its wave took in the last block (the costliest
  step of each later wave: a worker's round trip, a plugin's rendering here). Parallel workers of
  one wave share that deadline; only a serial chain divides the time. A block given up on keeps
  its step's last cost, so one miss does not inflate the reserve of the waves before it.

Tests: control-worker-deadline (on macOS: a worker stalling 230 ms with a 200 ms allowance is
waited for 200 ms without a deadline, 2.3 ms with the deadline set, not at all with the extra
block; a chain of two workers each taking 3 ms against a 1 ms allowance misses every block under
the allowance and none under step 6 with a 100 ms deadline; 100 of 100 runs in the Linux
container, where a busy host stalled single runs by up to 150 ms, so each bound is the best of
three runs). Not measured on the unit.

### The extra block under the deadline (2026-11-13)

The rule above first took an extra-block worker's block only if it was done when the next
callback started, with no wait. On the unit (bundle 79770480, ST Final, the extra block for Analog
and the Sampler) the Analog part behind the arpeggiator, 2.40 ms a block on average and 3.2 to
3.9 ms at most against a 2,667 us period, then lost 1,982 blocks in 10 s, 965 of them not handed
because the worker was still busy: taken at the next callback's start, a block had a period less
the jitter of its hand-over, and a block not taken left the worker busy for the next hand-over,
so one long block cost two. Before the rule the engine waited up to the allowance and a period
(4 ms), which let it through but could stall the callback.

First fix (5a6a3fd6, 2026-11-13), withdrawn the same day: when the block in flight was not done at
the callback's start, the graph waited for it after its wave's other workers, to the callback's
deadline, then handed the kept block. On the unit (bundle 90c5d6b5, ST Final) it failed with six
delayed workers and with one alone (Analog, 1.24 ms a block): callback p50 in the 2 to 4 ms bucket
and max 9.8 ms against a 2,667 us period, the engine's thread at 83 % of a core, and the ordinary
workers after the Analog part (its delay, the reverb, an EQ) silenced by the thousand with
0.2 ms blocks; the owner heard the arpeggio stuck on one note and the pads in the right channel
only. Waiting for a delayed block holds its wave, so the plugins after it are handed their blocks
late and miss; why the callback itself ran past its deadline on the unit was not reproduced:
`extra-block-paced` (below) shows no callback past the period with one or six delayed workers on
macOS, and no more than without the mode in the container limited to four CPUs. Nor were the stuck arpeggio and the right-channel
pads, which the Sampler parts also showed while they were not delayed; bundle 90c5d6b5 also
carries the instance reuse and memory-class commits of the same day, and the same bundle without
`OSCAIRN_WORKER_EXTRA_BLOCK` would tell the two apart (not run).

Built instead (2026-11-13): **the wait for a delayed block ends where the plugins after it need
their time.** As in the first fix, the block in flight is taken at the callback's start when it is
done and the callback's own block handed at once; otherwise the callback's block is kept (inputs,
events and transport copied) and the graph waits for the block in flight after every other worker
of its wave (`PluginHost::oneBlockLate`), but only to the callback's deadline less what the waves
after its wave took in the last block (the costliest step of each, as step 6 computes it, now
computed whenever a deadline is set), then hands the kept block. A delayed part playing straight to
the mix still waits to the deadline; the Analog part's delay, reverb and EQ keep the time they
took. A block that misses is faded, and the kept block behind it is handed as soon as the worker is
free and heard in that callback when what the worker's blocks usually take (an average of an
eighth each) fits before the deadline, else given up with its events carried to the callback's own
block, handed at once so the part is in step again. Without a device the block is waited for, as
one past its allowance always was. A variant that never waited (the block taken only if done when
its wave is taken) was tried and left: in the container a 2.4 ms block every period then lost
1,333 of 2,000.

Tests: control-worker-deadline as for the first fix (2.4 ms blocks lose none of 2,000; 5.5 ms
blocks nearly all, the longest callback 2.28 ms on macOS; among 1 ms blocks one of 4 ms costs
none, 5 ms one, 5.5 ms two on macOS). `extra-block-paced` (new): a graph of ST Final's shape (a
note effect into an instrument into an insert, five more instruments, a bus; nine workers;
instruments 1.2 ms a block, the rest 0.1 ms), paced with the deadline set, with none, one and six
instruments delayed and one 4.9 ms block, the best of three runs each. On macOS: no callback past
the period in any case; the engine's thread at 10.7 % without the mode, 7.6 % with one delayed,
3.8 % with six; ordinary blocks missed 2,281 without (the shape is near the deadline on this
machine), 1,075 with one delayed, 0 with six; no delayed block lost but two around the 4.9 ms
one; left and right equal in every block. In the container (16 CPUs): callbacks past the period 5
without, 8 with one delayed, 6 with six (noise of that size); ordinary missed 1,938, 1,772 and 80.
On four of its CPUs: callbacks past the period 7, 3 and 0; ordinary missed 2,158, 3,187 and 433, no
delayed block lost. So one heavy delayed worker on four cores can still cost the ordinary workers
(its block running into the next callback takes a CPU the next callback's workers want); with
several delayed the ordinary workers fare better than without the mode. Not measured on the unit,
where neither the callback past its deadline nor the stuck arpeggio and right-channel pads were
explained.

### The sharing bias, a stopgap (2026-11-13)

On the unit, ST Final opened once with each of its five Sampler parts in a worker of its own and
the next time with all five in one shared worker, whose blocks then ran 1,551 us at most against
a 1,333 us allowance (187 late, 38 silenced in 20 s) while a third of the machine was idle. Why
the two opens differ: `Session::read` (the C++ `performance.cpp`) lets a node that can share join an engine
formed by this Performance's own nodes of the same plugin, and failing that an engine of the
Performance playing (`playingEngines`); which engines exist, and which are free, depends on what
was playing and what was kept warm when it opened (a first open after the engine starts, a reopen
while ST Final plays, a change from another Performance). Sharing is the intended default (decided:
`compute.sharing`, `memory` on 1 GB devices), but without a split under load it puts five parts'
voices on one core against one allowance. Until plugin hosts assign chains by measured cost
([plugin hosts](#plugin-hosts-and-resident-instances)), `OSCAIRN_SHARING=cpu` forms no shared
engine on its own (`SoundContext::sharesOnItsOwn`, in `Session::read` and `Session::add`): each
part's instrument gets its own instance and worker. A Performance saved with parts sharing still
opens shared, and a Sound loaded into a part can still join a playing instance. Cost: a process
per part (about 34 MB a Sampler worker before samples on the unit). Not a profile field yet.
Why the two opens differed is fixed since: [the same layout on every load](#the-same-layout-on-every-load-2026-11-13).
Apart is the default since 2026-11-17: [parts apart by default](#parts-apart-by-default-2026-11-17).

### Parts apart by default (2026-11-17)

The owner's decision, on the unit's figures (3e022c57, the reconverted library, `chain` placement):
stacked Sampler parts sharing one instance ran its worker at about 1,600 us a block (TSO Carol
Bells, Hopeless and Slow burn 1 with every piano part's note wire on), a time-bound limit that gave
each part an equal share far below the keys held (Carol Bells: 12 voices each at 24 keys, 2 misses);
an instance each played every held key on the pianos (24, 24, 20 and 16) for about 70 MB and 1.4
times the CPU, and switched within about 0.12 s of shared (one instance starts in 0.025 s and loads a
piano in 0.28 s, about 45 MB). Sharing existed to hold a plugin's fixed memory and its samples once
(RFC 0021, and `compute.sharing` `memory` for 1 GB devices above); the unit showed the samples are
not shared between instances anyway beyond the kernel's file cache (the Sampler reads its pack
through a file descriptor into each worker's own memory), so what apart costs is each instance's own
copy, which the estimate already counts (an instance each, at its measured memory).

The rule now (`sharing_source` in `core/control/rust/src/session/sharing.rs`, `join_engine` in
`core/control/rust/src/session/performance/load.rs`):

- Unset or `cpu` (every profile): no shared instance forms on its own. Each part's instrument
  opens, is added or loads a Sound (`Session::addNodes`) on an instance of its own, under any
  placement: with `chain` an instrument is alone in its worker, so three stacked Sampler parts are
  three instances in three workers (their inserts beside them as before). `instruments.share` still
  shares on request, and a saved engine brought in by an import (`addNodes`) is kept as saved.
- A Performance saved with parts sharing is split as it opens: the engine's first node's instance
  loads the engine's state, each other node an instance of its own given its channel's sound saved
  on its own from it (sound-snapshots draft 4's `save_sound`, which every plugin that can share
  implements: the same as a part saved as a Sound), and last the first node's instance keeps its
  own sound alone. Each part's sound and values are the ones it played (`control-shared-parts`:
  sample for sample the same as shared). While it opens the first instance holds every sound of
  the engine, so the open briefly needs the engine's samples twice, which the estimate counts
  (#12, [RFC 0025](0025-resource-budgets.md)).
- Memory first: when the Performance apart would not fit the memory allowance and shared it would,
  it opens shared as before (saved sharing kept, nodes formed into instances) with the notice
  "Opened with its parts of one plugin share an instance: each in an instance of its own it needs
  N MiB of memory where this device allows M, so stacked parts share one instance's voices", and
  the library's fit and `budget.estimate` say it fits by that layout. A Performance must load: voices
  are shed under load, it is not refused for want of a layout. Only memory brings the fallback
  (sharing never frees CPU), and without a budget nothing is estimated, so apart.
- `OSCAIRN_SHARING=memory` (or `balanced`) shares as before for every Performance.

Tested by `control-chain-placement` (three stacked Basic Synth parts saved apart: three instances
in three workers by default under `chain` and `plugin` placement, one in one worker with `memory`),
`control-shared-parts` (the three parts saved sharing, opened apart: three instances, the second
part's values its own, sample for sample the reference, saved again an instance each and the same
reopened; a part's Sound loaded beside the three: an instance of its own), `control-multi-sampler-load` (an allowance between the shared and the apart estimates:
the Performance saved apart opens, said, its five sampler parts on one instance; under the shared
estimate still refused) and `control-worker-timing` (a second Basic Synth added: two workers unset
and `cpu`, one with `memory`). The tests about sharing itself ask for it (`OSCAIRN_SHARING=memory`).
`Session::sharesParts` decides; `SoundContext::sharesOnItsOwn` (`core/engine`), which did before, is removed.

### The same layout on every load (2026-11-13)

Seen on the unit with ST Final (an arpeggiator, Analog, the Sampler parts, a piano with EQ, delay
and reverb): 6 worker processes on one open, 10 on another, 6 after a reopen that reused
instances, 10 after a restart, 13 once with instances kept warm. Each layout has its own load,
misses and memory (a Sampler worker about 90 MB), and admission's figures were measured on
whichever layout played ([below](#a-sounds-cost-not-an-instances)).

**The rule before**, read in the C++ `Session::read` (`core/control/src/performance.cpp`, deleted in RFC 0049 step 5): a node that can
share (alone on its saved engine, a plugin offering sound contexts and an output bus, wired from
its main output only, and the bias not `cpu`) joined the first of this Performance's engines of its
plugin with room; failing that, any engine of the playing Performance with room (its sound
prepared beside and selected at the cue); failing that, with more such nodes of its plugin to
come, it started an engine of its own, its instance a free one taken over (playing or kept warm),
a playing one prepared beside (`claim`), or a fresh one. What made the same Performance open
differently, each found in the code and the first reproduced by the test below:

1. **Joining the playing Performance's engines wherever they had room** (`playingEngines`): with
   a Performance playing the plugin on an instance with room for some of the incoming parts, those
   joined it and the rest started an instance of their own; on the next load the room was
   different again. With the Basic Synth: five parts opened fresh on one instance, then on 4 + 1
   after a Performance of three parts, then on 3 + 2 reopened while playing.
2. **The first node of a group taking over a playing instance** (`claim`, or `take` of a playing
   one): its sounds there are selected only at the cue, so it led no group, and the rest formed
   one without it.
3. **A playing engine with effect contexts taking every group it had room for**, so two effects
   that open on an instance each could open as contexts of one.
4. **The room the group's next nodes found** included the sounds the first node's saved state held
   and did not play, discarded only after the read.
5. **A saved engine claimed into a playing one** was not among this Performance's engines, which
   nodes of its plugin formed on their own would have joined opened fresh.
6. **The measured cost** fed admission per instance, whatever shared it
   ([below](#a-sounds-cost-not-an-instances)).
7. **This Performance's own instances matched by the saved path hint** (found 2026-11-14, after
   the rule below shipped): a node joined one only when the path the instance loaded from was the
   node's `pathHint` text, while a playing instance was matched by the build the node would load.
   ST Final, converted elsewhere, names `oscairn-sampler-linux-arm64.clap`, a bare file name, and
   the Sampler loads from the store: opened fresh, its five Sampler parts each started an instance
   no later part could join (10 instances, as if saved apart); reopened while it played, they
   joined a playing instance wherever it had room for the rest, so the reopens alternated between
   one shared instance (6 workers) and Bass, Pad and Pad 2 alone with Sweep and K2 sharing (9).

Looked for and not found: no unordered container decides any of it (`nodes_` and `measured_` are
ordered maps, and node IDs grow in read order); a Performance's plugins load one after another on
the control thread, so no parallel opens race; a worker's restart restores its instance as it was.

**The rule now**, for the same Performance (its document), device profile and settings:

- A saved engine opens as one instance, as saved (a Performance saved while its parts shared an
  instance keeps that, whatever the bias, as before: its layout is that document's).
- With the bias `memory`, `balanced` or unset (sharing), the nodes that can share, of one plugin
  (ID, version and path hint, each instance matched by the build the node loads, wherever the hint
  points), in document order, fill instances: each joins the first of this
  Performance's instances of the plugin with room, else starts the next. The first node's unplayed
  sounds go as it starts the group, so the room is the plugin's (its free sounds, output buses and
  channels), not the saved state's.
- With `cpu`, each node an instance of its own. Every other node (effects, plugins that cannot
  share) as saved: an instance, or an effect context of its saved engine.
- Instances already loaded only serve the layout, so they make a load faster without changing it:
  a node alone takes one kept warm or a free one of the playing Performance (taken over, or its
  sounds prepared beside) as before; a playing engine stands in for a group only whole (it has room
  for every remaining node of the group's plugin, which a fresh instance would then hold too) and
  for one group only; the first node of a group takes no playing instance of a plugin that can
  share (its sounds there are selected only at the cue, so it could lead no group): one kept warm,
  else a fresh one.
  So a change between Performances sharing one plugin may load an instance that a partial join
  used to spare: a process start and the plugin's load per group (not measured on the unit).
- Each instance in a worker of its own (`OSCAIRN_PLUGIN_HOSTS` 0, the FANTOM-07's setting): the
  workers follow the instances. No worker is given a core; the scheduler places the audio threads
  on any core, or within `OSCAIRN_AUDIO_THREAD_CORES`.

Not deterministic still: **plugin hosts** (`OSCAIRN_PLUGIN_HOSTS` above 0, off on the FANTOM-07 and
by default) place an instance in the host whose nodes cost least as it loads, which counts what the
playing Performance and the instances kept warm hold there and the measured costs; which parts share
an instance is the same there, the process each lands in is not. And a part added, or a Sound loaded
into one, joins a playing instance with room as before (`Session::add`, `addNodes`): an edit, saved
as it plays.

Visible in `engine.timing` (`instances`: each instance in use with the open Performance's nodes and
parts on it and its worker, in the order of its first node; `cores`) and `oscairn-engine-timing`,
which prints a line an instance: its plugin, worker, memory, in use or idle, nodes and parts.

Tested by `control-shared-parts` (and its `-workers` and `-hosts` runs, the hosts' without the
worker): five Basic Synth parts saved with an instance each, so they share as they open, and the
fixture's effect, opened fresh, again after a Performance of three parts sharing an instance (room
for four), again while they play (room for two), and in a new Session, list the same layout, workers
included, each time; so do they with `OSCAIRN_SHARING=cpu`, an instance each. On the code before the
change the same test listed 5, then 4 + 1, then 3 + 2. Since 2026-11-14 the five are saved with the
Basic Synth's path hint a bare file name, loaded from the bundled plugins' folder as ST Final's Sampler
is from the store, and reopened while they play four times: before the fix of point 7 they opened on
an instance each and the reopens alternated between 5 and 1 + 1 + 1 + 2, as on the unit. Its earlier checks, that a change between
the separate and the shared layouts loads no instance, still hold.

#### A sound's cost, not an instance's

Before: `Session::measure` (in the C++, `core/control/src/budget.cpp`, deleted in RFC 0049 step 5) sampled a shared instance once, on its
first context (the only one `statistics()` answers for), and recorded the instance's whole block
under the plugin as one figure, with the first part's voices as its voices; admission (`nodeCost`,
`estimate`) then counted that figure for each node playing the plugin alone and nothing for the
other nodes of a saved engine. So five Sampler parts sharing one instance recorded 52 % of a core
as what one Sampler costs, and the same Performance, its parts costed apart, was refused. Each
layout changed the figure that admission judged the next one by.

Now an instance several parts share is recorded per sound: its block's share of the period over
the sounds on it (its contexts, the outgoing Performance's included while they ring out), at rest
and per voice (a sound's share less a sound's rest, over its share of all its parts' voices); its
memory only from an instance playing one sound. Admission counts each node its own sound's figure,
shared or not, and the CPU figures of `measurements.json` version 3 are measured again (version 4;
the memory kept). The layout no longer depends on any measurement (above), so nothing can flip
between two layouts through it.

What a sound's figure still depends on: an instance's own cost at rest (its process and wake-up,
the plugin's fixed work a block) is shared by its sounds, so a sound measured sharing records its
share of it and one measured alone all of it. In `control-shared-costs` (the Basic Synth in the
engine's process, M-series, eight runs): at rest 0.0045 to 0.0059 of the period alone, 0.0017 to
0.0019 per sound of three sharing, which is the same instance cost three ways; per voice 0.00065
to 0.00073 alone and 0.00064 to 0.0007 sharing. Before, the per voice figure of the shared
instance was 2.7 times the lone part's. So admission's figure for a plugin moves by at most that
cost at rest with whether it was last measured sharing, and no longer with how many notes the
other parts held. Admission does not hold a shared instance's sounds to one core's budget (one
lane): the load guard sheds their voices, and a split under load (step 9) is where it would go.

Tested by `control-shared-costs`: one Basic Synth part alone and three sharing an instance, each
at rest for 1,200 blocks and then holding eight notes a part for 3,000: the cost per voice within
a factor of 1.8 either way (0.92 to 1.06 seen in eight runs; 2.7 on the code before); a Performance of three
such parts, saved with an instance each, estimated after either history against a budget of 1.5
times the lone part's cost at eight notes: fits both times (before, it fit after the lone part and
not after the three sharing).

Corrected 2026-11-14 (measurements version 5, [RFC 0025](0025-resource-budgets.md#the-cpu-model-per-core)):
on the unit, after one play of ST Final, the Sampler's figures were about 0.25 of the period at rest
(one 0.5) and the Performance was refused at the default budget on every later load, where a
Sampler worker at rest uses about 32 us of CPU a block (0.012). A figure was one block's wall time a
service tick, held to its worker's CPU histogram only for a node with a worker of its own: a sound
context (a shared instance) has no `workerTiming`, so a shared Sampler's figure was the raw wall time
of its block, up to a whole period with waits for storage and for other workers on its core, over
the sounds on it (0.25 and 0.5 fit a block capped at the period over four sounds and over two; not
confirmed on the unit); and a block counted
as at rest half a second after the last key went up, while the pads' release tails still sounded.
Now the figure is the plugin's own CPU time per block over each tick's blocks (its worker's audio
thread's, a shared instance's on its lead context alike), at rest only with no key held and the
output silent for half a second, a node's first 32 blocks not measured; version 4's CPU figures
are measured again. A figure is certain only after 8,000 measured blocks (about 21 s): until then a
Performance its figures would refuse opens with a notice if it fits with them at a quarter, so a
Performance that opened unmeasured does not flip to refused after a first short play.

### The app's process and the audio (2026-11-14)

Why the app is worse than the engine alone on the unit, measured with ST Final (bundle 79770480
and bundles of 168c6bfd; `oscairn-engine-timing` over 11 s at rest, or the recorded 41 s take
with notes): the app's own process is the cause, and what in it is not yet known.

- **Stopping the app's process** (`SIGSTOP` for the window, the engine and workers untouched):
  41 s playing, 1,335 deadline misses with it running against 0 stopped, callback max 4,039
  against 1,560 us; at rest, 83 to 146 misses in 11 s against 0, every time it was tried (six
  runs over three bundles and settings). With it running, the workers' audio threads use more CPU time for the same
  block (Analog's at rest: at most 3,351 us against 741 stopped), in every worker shown, and the
  callback can start late (10.2 ms once).
- **Not the cause, each tried with the app stopped or apart:** the display (the app's window
  unmapped, Xwayland and Weston idle: 87 misses, its painting going on; a static window over it:
  110); the engine's work for the app (its requests replayed from a script at the app's rates,
  its refresh every half second, its main thread's polls, its subscription's pushes: 0 misses
  each); which core it runs on (the app on core 0 and the audio processes on 1 to 3: 105); a
  memory-bandwidth load (a copy at 1.6 GB/s at nice 19: 0 misses, Analog's block CPU up to 1.7
  times); a CPU load (0). A synthetic X client redrawing the whole screen 60 times a second does
  cause misses (242), 30 or 10 times do not, and a small area 60 times does not.
- **What the app does at rest:** about 10 to 15 % of a core on the Home screen, nearly all of it
  drawing, most of that text (a sampling of its main thread: `drawInked` shaping each label and tracing its
  outlines on every draw; the Home launcher drawn again behind the top bar four times a second).
  Drawing less (the top bar opaque and drawn only on a change: 500,000 to 130,000 pixels a
  second) and letting the app run a quarter of the time left the misses where they were (93
  and 70 against about 90). On the Library screen, untouched, the app took 3 % and caused 0
  misses; scrolling it, 137 (659 with a build that kept text layouts, since taken out).
- **Memory ruled out** (read-only counters over each 11 s window, the app running against
  stopped): the engine's and workers' audio threads took 0 minor and 0 major page faults either
  way; `/proc/vmstat` showed no swap in or out, no page scanning or stealing, no allocation stalls
  and no compaction; 323 MB stays locked (`Mlocked`). Swap is full, but nothing moves.
- **What changes with the app running:** the GPU's 2D interrupts (`galcore:2d`, all on CPU 0) 55
  against 0, the display's (`imx-lcdif`) about 595 against 240, and function-call IPIs 384 to 446
  against 48 (most on CPU 1); the engine's audio thread, on CPU 0, gained 87 to 95 ticks of system
  time (0 stopped), and lost them when moved off CPU 0 (9), while the misses stayed (160): that
  time is interrupt work charged to whatever runs on CPU 0, and the function-call IPIs followed
  the audio threads to CPUs 1 and 2 (4,728 and 4,179 in 11 s), about one a block. With the app's
  window unmapped the GPU still interrupted (21) and the misses stayed (59). The wake-up rates of
  the engine's and workers' threads are the same with the app running or stopped, so nothing of
  Oscairn's fires per block only while the app runs.
- **The compositor is Roland's:** Weston runs from Roland's `weston.service` as `/usr/bin/weston
  --xwayland --use-g2d=1` (the GPU's 2D renderer), outside Oscairn's bundle, and starts the
  Xwayland the app draws through; only Weston, its helpers and Xwayland hold `/dev/galcore`.
  Trying Weston's pixman renderer or Xwayland without the GPU means changing or replacing that
  service, which is the owner's decision.
- **The Library screen left untouched:** the app at 3 % of a core and 0 misses in 11 s.
- **Not built:** a fix. The figures fit something in the kernel that the app's activity sets off
  and that runs on the audio cores billed to whatever thread is there (an interrupt or
  inter-processor call, or a lock), not a share of CPU or memory bandwidth; that is unverified,
  and the unit has no `perf` or tracing to show it. Next: the kernel's per-CPU interrupt and
  softirq counts at a finer grain around the stalls, the GPU driver's (`galcore`) interrupts and
  cache maintenance, and the app's rendering with the same drawing done offscreen.

### Drawing less (2026-11-13)

Built, off the unit (the Mac and a Linux container; nothing measured on the FANTOM-07 yet):

- **A paint counter** (`PaintCounter`): with `OSCAIRN_UI_PAINT_LOG=1` the app, the Setlist and
  Settings write a line a second for each window that drew: its frames, the pixels painted (each
  frame's clip region) and the milliseconds painting took. `oscairn-fantom-start` passes it on.
- **Nothing drawn at rest.** The top bar drew itself four times a second and, not being opaque,
  Home's tiles under it each time; Home drew everything once a second; Record and Capture four
  times a second. Each now draws only a change, in the smallest area (the tempo and load alone, a
  tile's line alone), and the top bar, Home and an app's frame are opaque, so the panel's hidden
  screen and the board under them are not drawn with them. Text outside what is being painted is
  no longer shaped and traced (`drawInked`).
- **30 frames a second at most on a device's screen** (`capFrameRate`): JUCE's X11 windows paint
  on a timer at the display's refresh rate, which this holds to 30.
- **Paging lists without touch** (`pageList`, each list's `scrollPage`), for a panel's buttons.

The `ui-draw` test's screens, at the FANTOM-07's scale on its panel's layout (pixels of its
1280 × 720 screen a second; Linux: Xvfb in a container, two runs each; Mac: one to three runs,
its test window painting at one pixel a point; the machine loaded throughout, so the milliseconds
vary between runs):

| Screen | Before | After |
|---|---|---|
| Home, at rest | 4 to 5 frames, 1.2 to 1.3 million pixels, 8 to 16 ms | nothing |
| Library, Performance, at rest | 4 frames, 384,000 to 389,000 pixels, 2 to 8 ms | nothing |
| Setlist, Settings, at rest | nothing | nothing |
| Library scrolling (Linux) | 60 to 62 frames, 28.2 million pixels, 205 to 301 ms | 29.5 frames, 13.7 million pixels, 101 to 102 ms |

After, a value changing draws only itself: the tempo 11,552 pixels (the bar is 95,211), a tile's
line 7,672, a chord playing on the Performance screen about 5,000 a frame (its meter). A scroll
frame draws the list's view (466,000 pixels) before and after: JUCE has no copy-scroll, so the
rows are all drawn again each frame, and fewer frames is what is left. In a scroll frame on the
Mac the rows' favorite stars took about a fifth of the time (left out, 1.7 to 1.9 ms against 2.2
to 2.6) and the names' widths nothing measurable; neither was changed. Not measured: what any of
this does to the unit's misses, and the X server's share there (Xvfb's was 1 % throughout, which
says nothing about a shadow frame buffer turned on a Cortex-A53).

### Spinning before sleeping

How a block crosses to a worker and back (`start_process` and `finish_process` in `core/engine/rust/src/worker_host/audio.rs`, the worker's
audio thread in `core/engine/rust/src/worker/mod.rs`): the engine writes the block into shared memory, stores the request's sequence number
and wakes the worker's futex; the worker's audio thread, asleep on that futex, runs, renders and
stores `done`, then wakes the engine's futex; the engine, if the result was not there when it
came for it, sleeps on `done` until it is or the allowance runs out. Before 2026-11-13 neither side
spun: every block cost the worker one wake-up and, when the engine had to wait, the engine
another. The graph's own helpers (RFC 0034) already spin 4096 polls before sleeping.

Built (2026-11-13), behind `compute.workerSpin` / `OSCAIRN_WORKER_SPIN_US` (microseconds; off
by default, 200 on the FANTOM-07):

- **The engine** polls `done` for up to the spin window before it sleeps, within the allowance
  (`WorkerHost::finish`). One thread, the engine's, which has nothing else to do then: a worker
  done within the window costs the engine no wake-up. Real time only. Since 2026-11-13 only while
  every worker's audio thread and the engine's have a core each, as for the workers below, and
  never for an extra-block worker's block: on the unit ST Final's engine audio thread went from 430
  to 450 ticks per 10 s to 655 (about 65 % of a core) with the spin on, the engine polling up to
  200 us for an outstanding worker in each of its waves while nine workers shared four cores, the
  core it polled on one they needed (an explanation that fits, not measured apart).
- **A worker** sleeps until the window before its next block is due (a period after the last one
  came, read from the block it rendered), then polls `request` until the block comes or as long
  again after, then sleeps as before. It spins only around a block the engine is about to hand
  over, never between blocks that stopped coming (power: spinning ends with the audio). The engine
  allows it, per block, only while every worker's audio thread and the engine's have a core each
  (`spinWindow`, against `usableCores`): a worker at FIFO 70 spinning on a core keeps any other
  thread of its priority off that core, so with more workers than cores it would delay the very
  blocks it waits for. ST Final's nine workers on four cores therefore never spin; Rd 73 Chill's
  two do.
- The window is held to half the allowance.

Measured in the Linux container (the Docker VM on four CPUs, real-time priority allowed, no
high-resolution timers): no conclusion. The host machine's load was 58 to 86 (other builds) while
it ran, and the spread between runs of one setting was wider than any difference between settings
(`oscairn-worker-bench`; [the A/B plan](#the-device-ab-plan)). Expected on the unit, not measured:
with the wake-up latency request held, the engine's spin removes its own wake-up after a worker
finishes (a few tens of microseconds on the A53 per worker waited for); the workers' spin removes
the worker's wake-up (`wake` p50 near 0) for Performances of up to three workers.

### Step 4 status

Built 2026-11-13, the owner's first decision. What a missed block does now:

- **A block handed but not done within the allowance** is silenced and the worker goes on
  rendering it, as before, but the plugin is not panicked and the part's note routes are kept:
  the host reports it as not processed with its events kept (`PluginHost::eventsKept`, new), and
  the graph (and the prepared instrument's instances) reset only where events were lost. The late
  block's sound is discarded; its output events (note ends, a note effect's notes) are delivered
  at the start of the next block handed, so a note effect's releases are not lost either, and a
  reset the plugin made in it counts as the next block's.
- **A block not handed because the worker is still busy** has its events carried to the next
  block handed, at time 0 and in order, before that block's own; SysEx bytes copied into a pool of
  their own. The carry holds one block's events (`maxEvents`, a graph block's capacity). Decided
  while building, as the owner asked: when it is full, the oldest event that is not a release goes
  (a note on, a parameter value, a controller), counted in `droppedEvents`; a release (note off or
  choke, a MIDI note off, sustain pedal up, all notes or sound off) is never dropped for another
  event. Only when the carry holds nothing but releases is a release lost, and then the plugin is
  reset, as an overflow is today: the block reports its events lost (the graph panics), or, when
  the loss happens merging the carry into the block being handed, the worker resets the plugin
  before that block, which reports it as `wasReset`.
- **The fade:** a silenced block starts from each channel's last sample heard and fades it to zero
  over about 1 ms (48 frames at 48 kHz, continued across blocks shorter than that), then silence;
  the next block heard fades in over as long. A restart's 10 ms fade-in is unchanged. No
  allocation on the audio thread: the carry, its SysEx pool and the last samples are allocated
  with the node.
- **The extra block** follows the same rules: the block played's result carries whether its
  events were kept; a panic still waits for the next block handed (commit 9ee713bf's ordering).
- **A control silence stays a reset.** The worker's own host drops a block's events when its main
  thread holds the control gate, so that block lost its events and the panic after it stays, as
  the policy says ("panic only where events were really lost"). Found only when a late block's
  result comes in (it was a control silence there), the reset goes to the plugin before the next
  block handed.
- **"Too slow" was unchanged** (step 5, built since, removed it): it still counted blocks silenced
  after waiting and played late, a worker that hangs is still failed at 250 ms, and carrying events
  does not touch either count.

Tests: `worker-miss` (new): the fixture stalling 150 ms in one block against a 30 ms allowance,
in a graph: a note held through it sounds afterward at its level, with no panic (`missPanics` 0);
the dropout's largest step between samples is the sound's 48th (a cut's is the whole sound); a
note off sent while the worker is busy takes effect afterward (the tail instrument's release
decays to silence); a note on sent then sounds afterward; two parts sharing one Basic Synth
(stalled by a test build of the worker, `oscairn-stalling-worker`) both keep their notes; the
three single-part cases again with the extra block; the carry overflowing with controllers keeps
the note off and drops the oldest of the rest, and overflowing with releases reports the block's
events lost. Each check fails with the old panic, without the carry or with a cut instead of the fade, whichever it is about (checked by putting each back). `control-worker-timing`
now expects no panic after the stall's blocks.

## The no-glitch guard (2026-11-14)

The owner's requirement: notes never glitch, and anything that would push the CPU hard enough to
glitch notes is given up before that happens; voices may be given up for load from outside the
audio too (the app, the engine's other threads), which separate UI work keeps rare. The guard is in
the engine core (`core/engine/rust`; its C++ reference,
which had rule 12a and none after it, was deleted on 2026-11-16, its outputs on the differential
tests' streams kept as recorded vectors in `core/engine/tests/vectors`). Its rules, as built:

- Which note goes, for every rule: released notes before held ones, held notes beyond their part's
  reserve next, a part's highest and lowest held keys last; within each, the part of lower priority,
  then the quietest (the plugin's report of a note's loudness, else its velocity), then the oldest.
  A held note is the last thing to go. Notes fade (5 ms, eight volume steps, then a choke); one is
  choked at once only where its lane's block would otherwise be missed.
- 12a. Every note connection is in the budget, a MIDI-dialect plugin's too: a MIDI note given up is
  sent its note-off (no volume reaches it), so its release plays out and frees its time only as it
  ends; the guard may give up more such notes than it needed while releases sound. A plugin that
  reports no voices while notes sound, or whose block was not rendered, is counted by its notes;
  one that gives up its own voices is exempt only while the voices it reports (else its notes) stay
  within the limit it was given, so a zero report never exempts it. Found on the FANTOM-07: an FM
  plugin reporting cost 0 overloaded its lane for 10 s, 1,497 blocks lost, nothing given up.
  Tested by `load-guard`: 20 notes, twice the allowance, into the fixture taking MIDI notes only,
  then into one reporting no voices and no cost: before, nothing given up (299 blocks missed after
  block 300, single run); after, notes give way and the worker is not restarted.
- 12b. Lost blocks are a trigger. A step whose block was played late or silenced (a worker past its
  allowance) marks its lane, and every lane before it on the plan's audio routes (an insert's
  instrument, a bus's senders), each with the largest gain on the way. On a lane marked in two of
  its last eight blocks, this one among them, one note fades: from the marked lane where it frees the
  most time (cost per note times that gain), quietest released first; then three blocks (the fade
  and a block to see it) before the next (as first built; 12i makes it every marked lane, two blocks
  apart, a limit lowered first). Notes whose cost was never measured go too: losses are the
  evidence. Never choked for this signal. `engine.timing`'s guard counts them (`fadedForLoss`) and
  the lane's lost blocks (`lost`). Tested by `guard` (losses): an instrument of eight notes, within
  its own lane, into an effect in its own worker whose block grows with its input past its
  allowance: before, nothing given up and the effect lost 254 blocks between blocks 500 and 800;
  after, 7 notes faded and none lost from block 500 on (single runs).
- 12c. Chain-aware limits. An instrument's lane limit is also at most LOAD_MARGIN (80%) of the
  callback's deadline less the costliest way after it to the output: the steps its audio goes to
  (its inserts, the buses it sends to at any level, and theirs), each at its last blocks' usual time,
  summed along the way; never below a quarter of its own limit (effects alone past the deadline are
  not helped by losing every note: 12b answers their losses). A lane rendering a block late is left
  out. Tested by `guard` (chain): an instrument of ten notes at 90 us into an effect of 700 us into
  a bus effect of 600 us, each in its own worker, waiting to the deadline (step 6): before, the
  instrument's limit 1,813 us and nothing given up; after, 772 us and 4 notes faded (single runs).
- 12d. The callback's slack. After each block the engine measures the time left before the
  callback's deadline once every step was collected (`callbackDeadline` less now; none in a host
  without one). That deadline is the one collection enforces: the callback start plus the period
  less the mixing reserve (2,266 us of 2,667 at 48 kHz and 128 frames), and every wait for a worker
  ends at it (or at its wave's share under step 6). So the callback's duration includes those waits:
  a heavy but healthy block, its workers done just before the deadline, leaves little slack (ST
  Final's take reached about 2,000 us of 2,266 with no block lost), and a threshold set in a share of
  the period would shed there while nothing is wrong. The threshold is the profile's
  `compute.deadlineSlack` (microseconds; `OSCAIRN_DEADLINE_SLACK_US`), default 0: at or under it in
  two of the last four blocks, this one among them, one note fades across every lane, quietest
  released first (whatever its cost: load from outside the audio, the app or the engine's other
  threads, leaves notes as the only thing to give). With 0 it fires only where the callback reached
  its deadline, a wait given up, so never on a healthy callback; it is then the global answer to
  lost blocks beside 12b's per-lane one. A device whose measurements show the edge comes earlier
  sets a margin. Counted as `fadedForDeadline`. Tested by `guard` (deadline): two parts in the
  engine's process, each well within its lane: with the deadline reached after each block, 12 notes
  faded (before the rule, none); with 1,000 us of 2,266 left, none at the default; with the whole time,
  none; with 1,000 us left and a threshold of 900 us, 10 faded (single runs). To be measured on the
  unit: `fadedForDeadline` at rest and in the take on ST Final and Sick tines (expected 0 at rest).
- 12e. Effects at their real cost. In the guard an effect asleep on silence counts, on its lane and
  on the chains before it (12c), at its time when it last ran awake, and one never awake at its
  learned cost with signal (the Session seeds it from the measurements, as `rest`); so the first note
  into a sleeping chain is costed before it wakes. At admission a part's chain counts the buses it
  plays through or sends to at any level after its own, the costliest way on (RFC 0025's longest
  chain). An effect not yet measured still never refuses a Performance for its CPU (the owner's
  rule of 2026-11-13 stands); the proposal's "never free" holds only in the guard, from its first
  block. Tested by `guard` (asleep): the chain's case after its notes end and the effects sleep:
  before, the instrument's limit 1,811 us; after, 773 us; and by `control-admission`: a part of one
  effect at 40 % sending at 40 % to a bus of one at 40 %: before, longest 40 % and it fits; after,
  80 % and refused (single runs).
- 12f. Bursts at note-on (2026-12-22, #204). A note costs more in the block it starts in than once it sounds, so a chord
  the estimate said fit could still lose its block. Each plugin's start cost, per note, is what a block with notes struck
  in it took past its estimate, the median of the last three such blocks: two teach it, and one held up from outside
  moves nothing. Its cost per note sounding is measured without it. A lane counts the starts of the block it is in,
  apart from its estimate: they are over with the block, so the soft limit does not see them and nothing fades for them.
  Where they alone take the lane past the time before its block is missed, sounding notes are choked, those fading
  already first, then the least important by the budget's order, just as many as bring it in: from plugins giving up their own
  voices too, whose new limit would act a block late. Never taken are a note struck in the same block, one of a plugin
  handed its block already, a MIDI-dialect note (let go, it frees nothing at once), or a part's reserve. And none at all
  where what may go would not bring the block in with the notes still to start in it: a burst whose starts alone take
  longer than the block is lost, as before, but takes no held note with it. Limits: a new plan learns the start cost
  again, and the chain after an instrument's lane (12c) is not counted against a burst. Tested in the core with a modeled
  plugin (`notes.rs`, a_burst_ and a_start_): ten notes held and eight struck at once, 100 us each to start, lost the
  block before and now choke six. Not measured on a device yet.
- 12h. A chord from silence sounds whole (2026-11-15). A plugin giving up its own voices
  (`oscairn.voice-budget`) was held to at most `max(1, ¾ of its voices, voices + room)`, its voices
  those it sounded a block before: eight notes in one block on an idle lane got a limit of 2. Its limit
  is now the voices of the notes the host has admitted for it (its notes not given up, times its
  voices per note) plus the room the lane's soft limit leaves at its cost per voice, never fewer than
  those admitted on the estimate alone; fewer only where the lane is measured over its limit, and then
  at most a quarter fewer than it sounds a block. Plugins without the extension were never capped by
  it. Tested by `guard` (burst), in the engine's process, its cost per voice seeded at 150 us: eight
  notes in a block, before 2 voices, after 8; spaced a block apart, 8; with the fixture really at
  300 us a voice, its limit falls to 6; without the extension, 8 notes sound, none given up.
- 12i. Limit first, fade as the backstop (2026-11-15). For a plugin giving up its own voices, 12b and
  12d lower its limit by one voice instead of fading a note; it picks the voice (its layers and
  levels are its to know). The host fades a note from outside only where the plugin is not within its
  limit by the block after the limit came in, or its limit is 1 already. A lowered limit does not
  grow straight back with the room the voices given up free (that brought Sick tines' losses back
  step by step after shedding began); how it comes back is 12k. Found on the FANTOM-07 with ST Final under UI load: 557 blocks
  lost, `fadedForLoss` 0, `fadedForDeadline` 3; its instruments give up their own voices and 12b and
  12d skipped any plugin within its limit, so nothing was shed. Now 12b sheds on every lane marked
  (two lost in its last eight blocks, one this block), a voice each and then two blocks (the fade)
  before that lane's next, and a block lost anywhere counts as the deadline reached for 12d (with
  waits cut wave by wave under step 6 the callback ends before its deadline and its slack never
  reaches 0). Tested by `guard` (limit-first): the losses case with an instrument giving up its own
  voices: its limit falls and it sounds fewer voices than the host holds notes, at least 6 notes
  kept; one that ignores its limit has notes faded from outside, at least 4 more than the first. By
  `guard` (starved): two such parts, each well within its lane, into a bus effect losing blocks: with
  the effect's level at 0.2, before, nothing given up and 271 blocks lost from block 500 to 800;
  after, 16 voices given up within 10 blocks of the first loss and none lost late. The case now runs
  the effect at 0.4, where the limit used to grow back: 10 blocks lost late with voices taken off the
  regrowing limit, 2 with 12k (single runs).
- 12j. Each sound its own limit. Parts sharing one instance (sound contexts) each get a limit: the
  voices of that context's admitted notes and its share of the instance's room (or of its excess),
  0 for a context holding no notes; so one sound's tails are not given up for another's notes while
  the instance keeps within its own. The host reads `active_voices` for the instance as a whole, not
  per context; each context's admitted voices come from the host's own note ledger. Covered by the
  differential test (the two cores give the same per-context limits); not yet by a graph-level case.
- 12k. A lowered limit's way back (2026-11-15). A first version held a lowered limit until every
  note was let go; the owner rejected it, since a pedal held through a long passage would keep a part
  at reduced polyphony for minutes after one moment of overload. Now, as flow control does: remember
  where it hurt, come back fast below that, probe slowly above it. Each voice given up for 12b or 12d
  (the plugin's limit lowered, or the backstop's fade for such a plugin) is trouble: the ceiling is set
  at the limit in force, the limit capped one under it. A block is healthy where its lane lost no
  block in its last eight, took no more than its soft limit (85 %), and the callback's slack did not
  run low and no block was lost anywhere. Each healthy block in a row counts; any other starts the
  count again. Below the ceiling less one, a voice comes back each 8 healthy blocks (21 ms); at or
  above it, a voice each 750 (2 s), the probe. Trouble after a probe's wait at or past the ceiling is a
  failed probe: the ceiling is reset to the limit then, the limit falls at once, and the wait for the
  next probe doubles, at most twice (8 s). The ceiling is forgotten after 3,750 healthy blocks (10 s),
  or once the plugin's cost per voice moves by a quarter from when it was set; the cap then comes back
  at the fast rate and goes once it no longer holds. All of it goes at once when the plugin holds no
  note. A sound context's limit is its share of the instance's, so it follows. It is the Rust core's
  alone, as 12b-12d are: the C++ reference has none of it. A lane measured over its own limit is not
  trouble for it (the C++ reference's rule there, which the differential test holds the Rust to, is
  unchanged). Tested by `engine-core-recovery`, the core driven through its interface with the plugin
  a function of its voices (20 us and 50 us a voice; blocks lost while an overload is on and more
  voices sound than fit), sixteen keys held, one struck again every 4 blocks: an overload of 10
  voices from block 300 to 500: voices fall to 9 in it, the limit is at 9 or more from its end, past
  10 by probing 1,322 blocks after it, all voices back by block 5,000 and nothing lost after it; a
  permanent overload of 8 voices for 16 s: 18 blocks lost in its first second, 4 in the 15 s after,
  never more than 9 voices, 7 at the end. And `guard` (starved), above.
- 12l. Losses one at a time, and a chain that cannot fit (2026-11-15). On the FANTOM-07, Sick tines
  pedalled (five parts on one shared FM instance in a worker, then five serial effect workers): the
  guard shed in the first 5 s and then nothing more, while about 7 blocks were lost each 5 s for the
  next 25 s with the callback 100 to 250 us inside its deadline. Cause, shown by `engine-core-recovery`
  (sparse): losses that far apart never met 12b's trigger (two in a lane's last eight blocks) nor 12d's
  (two in the last four blocks' slack bits, which shift every block once the slack is measured). Now a
  loss on a lane counts as losses going on as well where its last was within 750 blocks (2 s). And
  12b and 12d stop at each part's last voice (a voice-budget plugin's limit at 1, else one note
  left): a block lost on a lane with every part there at its last voice is counted on the lane's nodes
  holding notes (`unfit` in `engine.timing`'s guard; `unfitBlocks` in NoteCost), the chain after it
  having no room for even that. A failed 12k probe is now trouble with the cap at or past the ceiling
  (the healthy count is no test: a second loss a probe's wait later resets it before it is answered).
  Tested by `engine-core-recovery` with the callback 150 us inside its deadline: 8 voices fit and one
  block in 150 lost while more sound, for 30 s: before, nothing shed, 512 voices and 50 blocks lost in
  the last 20 s; after, 8 voices and 6 lost in the last 20 s (each a probe's). One block in 150 lost
  whatever sounds: before, 162 voices at the end and nothing counted; after, one voice from block
  3,000 on and 21 lost blocks counted as `unfit`. Not reproduced on a shared instance over five
  buses in a graph (the case is the core's arithmetic, driven directly).
- 12m. A plugin without the voice budget held under what lost (2026-11-15). With 12l on the unit,
  Sick tines pedalled still lost about 2 blocks a second for 30 s, voices hovering at 2 to 3 a part:
  each loss faded a note and the next key struck brought one back, as 12k's ceiling and cap applied
  only to plugins giving up their own voices (whether FM 0.5.4 offers the extension was not known
  then; the engines session says it does, and then the voices came back by 12k's way back, which 12n
  makes wait for the measurements). Now trouble on any plugin
  sets the ceiling at the notes the host holds for its node (all its connections, every sound of a
  shared instance) and caps it one under; a note into a capped node first fades the node's quietest
  released note, so a key struck again does not bring back what the losses took; the cap comes back
  by 12k's rule and goes once the notes are let go. Tested by `engine-core-recovery` (chain): three
  sounds on one instance without the extension on one lane, into an effect on another that loses a
  block with a chance of 0.004 a block for each voice past 6 across the three; the pedal down, each
  sound striking a key again every 375 blocks: before, voices at 5 s steps 18 8 9 8 9 8 and lost per
  5 s 26 14 16 14 16 13; after, voices 18 7 7 7 7 7 and lost 15 2 0 2 2 1 (each later pair a probe).
- 12n. The way back by the measurements, not by a loss (2026-11-15). The owner's rule: notes never
  glitch, so a probe that costs a pair of lost blocks every few seconds is no steady state. A voice
  comes back (below the ceiling or past it) only where the measurements say it fits: the lane's
  recent worst block (the largest, falling 1 % a block) plus the node's cost per note within the
  lane's soft limit (85 %), and the callback's recent worst slack (the same) less that cost still at
  least 15 % of the deadline (340 us at 48 kHz and 128 frames). Without those measurements (no slack,
  no cost or no lane limit) a voice comes back only after 10 s healthy, at the probe's pace. A probe
  that still loses a block doubles the wait for the next until the notes are let go. The ceiling is
  per node: a shared instance's sounds share it (`voice_limit`'s cap is the least over the node's
  connections, and each sound's limit is its share of the node's), and a loss on a lane after the
  node reaches it through the plan's audio links. Tested by `engine-core-recovery` (chain), now with
  the callback's slack its deadline less the instrument's block and the effects' (1,900 us), a block
  lost by chance once less than 150 us is left, then the effects at 500 us from 75 s: voices 18, 7,
  6 from 15 s on, the last block lost at 12 s, none in the 63 s after with keys struck again each
  second, and voices back to 29 once the effects' load fell. The transient case recovers by the same
  measurements (past 10 voices 1,318 blocks after the overload, all back by the end).
- 12o. A lane of many plugins (2026-11-16). With every plugin of Sick tines in one worker (`pool` 1) a pedalled
  passage held 0 to 1 voices and lost no block, against 9 to 13 a part with a worker each: the lane's estimate adds every
  node's cost, the 21 effects' beside the instrument's, against the one lane limit, where a worker each compares each alone,
  so the soft limit's fades (a note-on, a block past the limit, the lanes' total) took every sustained note once the others
  alone passed it. They now leave each connection its last note (`choose_soft`, both cores); only `choke`, for a block that
  would be missed, takes it. Fewer voices than a worker each is right where the costs are real, one worker being one
  allowance; none is not. Tested by `engine-core-pool`: three sounds and 21 effects of 40 us in one lane, 2 voices in
  all (a sound with none) before, 4 after; a worker each keeps 21.

## Core placement

What the device showed: interrupts on core 0, nothing pinned, and the display's software
rendering stalling the engine and two workers together for 3–6 ms. With nothing pinned, the
scheduler is free to put the compositor, Xwayland and the app's drawing thread on the same core as
an audio thread; the audio threads (FIFO 70–80) preempt them, but a non-real-time kernel holds
locks and runs softirq and memory work (page reclaim, the compositor's buffer traffic) that FIFO
priority does not preempt. Whether the 3–6 ms came from shared cores, memory bandwidth or a
kernel lock is **unverified**; pinning (below) is the cheap experiment that separates them.

Proposed (step 7):

- **Audio threads off the interrupt and display core.** On the FANTOM-07: audio on cores 1–3
  (`compute.audioThreadCores` exists, built 2026-11-12, off by default), and the display stack
  (Weston, Xwayland, the app's UI) on core 0, set by the session (`taskset`/a cpuset for the
  shell), not by Oscairn's threads. The RFC 0035 cpuset partition (`os/scripts/audio-cores.py`,
  the session's `oscairn-audio` partition, `irqaffinity=`, `nohz_full=`) is the image's version
  of the same, verified only in QEMU.
- **Not a core per thread.** The engine's thread mostly sleeps while workers render; workers of
  one wave want different cores, but which ones are busy changes block by block. Pinning each
  worker to one core would put two heavy workers on one core with others idle. Let the kernel's
  real-time scheduler place them within the audio cores (it pushes a runnable FIFO task to an idle
  core). Pin only when one instance is known to need a core alone (a split instance, below), and
  then by the placement step, not the profile.
- **Two cores:** core 0 for the system and display, core 1 for all audio. Parallel waves gain
  nothing there and each worker costs a wake-up on the same core, so the bias moves to sharing
  and to plugins in the engine where trusted (RFC 0010's placement policy). The allowance from the
  deadline (step 6) matters more than ever.
- **Eight cores:** two for the system and display, six for audio; the helpers' cap of three
  (`AudioHelpers.cpp` in the C++ engine, deleted in RFC 0049 step 5) should become the audio cores less one.
- **One profile field.** Today `realtimeCores` is a count (the last N cores, used by
  `audio-cores.py` for the partition, `nohz_full` and `irqaffinity`) and `audioThreadCores` a list
  (thread affinity). They describe one thing. Proposed: `realtimeCores` becomes the list
  (RFC 0035 already planned that), `audioThreadCores` goes, and the threads keep to the list
  wherever the image's partition is not there to do it. Pre-release formats break freely, so no
  compatibility reading.

## Plugin hosts and resident instances

Status: design, approved by the owner 2026-11-13 ("the resident host processes thing sounds like
a good idea ... go"); stage 2, the hosts themselves, built the same day
([status](#stage-2-status-plugin-hosts-2026-11-13)); stages 3 to 5 not built. Constraints from him: crash isolation between the engine and
every plugin stays; the engine treats every plugin alike (no first-party fast path); any CLAP
plugin works. Placing plugins in the engine's process is not the path.

### What a block costs today

One process per plugin instance (RFC 0010), each with one real-time audio thread. Per block the
engine, for every worker: writes the block into the shared memory, wakes the worker's futex,
later sleeps on the worker's done word unless it is done already, and copies the result out.
ST Final is ten nodes in nine processes: nine hand-overs and up to nine engine waits per block,
nine FIFO 70 threads beside the engine's FIFO 80 and three graph helpers on four cores, and three
waves one after another for its longest chain (arpeggiator, Analog, delay; or an instrument, its
insert and a send effect), each a wake-up and a wait.

Measured:

| | unit, ST Final at rest (7114a440) | container, ST Final's shape (oscairn-worker-bench, fixture plugins at 150 us a block) |
|---|---|---|
| processes / real-time threads | 9 workers + engine / 9 + 1 + 3 helpers | 10 workers + bench / 10 + 1 + 3 |
| hand-overs a block | 9 | 10 |
| worker wake p50 | 32 to 64 us with the wake-up latency request (330 to 400 before) | 32 to 64 us |
| callback p50 / max | 1,024 to 2,048 us / 4.1 to 5.8 ms | 1,024 us / 1.8 to 2.2 ms (quiet host) |
| engine CPU | ~94 % of a core: audio thread ~45 %, main thread ~38 % | audio thread 5 %, main thread 2.6 % (Apple M-series host) |
| memory | Sampler workers 34 to 60 MB each, effects ~15, arpeggiator 9; ~480 MB locked for one Performance; swap 229 of 256 MB used | 8.4 MB resident per locked fixture worker, 23 MB the engine |

The main thread's share was mostly the 5 ms service tick asking every worker for its main-thread
work (cut to every 20 ms on a device, commit "Engine main thread: each worker serviced at most
every 20 ms"). The audio thread's 45 % is not reproduced by the fixture graph (5 % here, a faster
CPU, plugins with few parameters and no voices); it is the next thing to profile on the unit with
`perf` (`perf record -g -t <engine audio tid>`), unverified where it goes.

### The options

- **A. Hand-overs that do not sleep.** The engine polls for a result, and a worker polls for its
  next block, instead of a futex sleep and wake. A hand-over becomes a cache-line transfer
  (sub-microsecond) instead of a wake-up (32 to 64 us at p50 on the unit now, up to 380 us). It
  works only while the real-time threads that poll are no more than the cores: a FIFO thread
  polling keeps every other thread of its priority off its core. Built, bounded, behind
  `compute.workerSpin` ([spinning before sleeping](#spinning-before-sleeping)): the engine always
  may; workers only while every worker's thread has a core, so not for ST Final's nine.
- **B. A few resident plugin hosts.** About cores minus one host processes (three on the
  FANTOM-07), each able to hold many plugin instances of any plugin, with one real-time audio
  thread that renders the nodes the engine assigned it, in graph order. The engine assigns each
  part's chain to one host (arpeggiator, instrument, insert in one host: no hand-over between
  them), balances the chains over the hosts by measured cost (not by plugin identity), and hands
  each host one block per wave it has work in, not one per node.
- **A+B.** With three hosts on four cores, every host's thread has a core: A's polling becomes safe
  for every Performance, and a hand-over costs about nothing.
- **C. One deadline per callback.** Built and on for every variant (the hard rule; step 6 behind
  its setting).
- **E. A host-wide voice budget** from the plugins' reported voices and `voice_cost` (RFC 0018,
  `oscairn.voice-budget`; the Sampler 0.8.3 reports real counts and honors limits): shed voices
  across parts before a block is missed. Exists per plugin today (`Graph::setVoiceBudget`, the
  Session's measurements); to be fed from the hosts' measured block times.
  Built 2026-11-14 as the load guard, the smallest form: the shared budget is kept per lane, the
  thread a plugin renders on (`PluginHost::lane`: its worker process, shared by every plugin in a
  plugin host; one lane for the plugins in the engine's process), since lanes render side by side.
  With a CPU budget set each lane gets the budget's share of a block (RFC 0025's per-core model);
  with none (`budget.set {"cpu":0}`, an engine without the app) the Session sets the guard
  (`setVoiceBudget(-1)`): each lane gets the time its blocks have before they are missed, a
  worker's allowance (half the period, `OSCAIRN_WORKER_BUDGET_US`), the deadline under step 6, a
  period for a lane rendering a block late. From the existing machinery, unchanged: each block's
  measured time per plugin; stealing from 85 % of the limit, released and quietest notes first
  (by the plugin's report where it has `oscairn.voice-budget`, else velocity), a part's reserve
  last; `set_limits` for a plugin that gives up its own voices; chokes after two blocks past the
  limit. No change to the extension. Test: `load-guard` (two voice fixtures in workers of their
  own, 100 us a voice against a 1 ms allowance, paced in real time: without the guard the one
  holding 20 notes loses its blocks (and until step 5 was restarted as too slow); with it its notes give way,
  it is not restarted, its last block fits the allowance, and the other part, a lane of its own,
  loses none). `voice-budget-workers` now runs its three parts in one plugin host, one lane, as
  its total budget takes them. On the unit (168c6bfd with this change and UI experiments since
  taken out, ST Final played and recorded for 41 s, the app's process stopped so its own effect is
  out): 0 deadline misses with the guard, 1 with it off (`budget.set {"cpu":64}`), the arpeggio
  part's level the same in both takes. How many notes the guard gave up there was not read, and
  whether it sheds before a miss under real overload on the unit is unmeasured.
  Corrected after review: the guard applied only with no CPU budget set, which the app always sets
  (the profile's 60, 75 or 90 %), so on the app and the unit each lane got 75 % of a block, more
  than a worker's allowance, and the plugins' total was no longer held to anything. Now each lane's
  limit is the smaller of the budget and 80 % of the time its blocks have before a miss (a worker's
  allowance, the deadline under step 6, a period for a lane whose plugins are all a block late (one on
  time beside them in a plugin host keeps the allowance), the callback's time, less
  the mixing reserve, for the engine's process, whose plugins share one lane, their times summed),
  budget or none; and every lane's together are held to the budget (with none, 80 % of a block) on
  each of RFC 0025's audio cores (`usableCores() - 1`), a lane's limit leaving the others what they
  took in the last block. `budget.set {"cpu":64}` therefore no longer turns the guard off.
  `load-guard` also plays with the instrument profile's 75 % budget (before the correction its
  overloaded worker was restarted as too slow), runs alone (`RUN_SERIAL`), and checks only that
  notes give way where they should under `--no-timing` (sanitizers, CI), as the other paced tests.
  Spikes: on the unit a worker's block measured 700 us went past 3,000 us for single blocks while the
  app drew, its plugin doing no more (interrupt work billed to the audio threads, so a thread's CPU
  time is inflated as much as its wall time and would not tell them apart). So a lane's total is now
  each plugin's median of its last five blocks, which one or two blocks held up do not move and three
  blocks of a real overload do, the chokes still waiting for two totals past the limit in a row; and a
  plugin's cost per note skips a block past twice both its median and what its notes are estimated to
  cost (new notes raise the estimate with them, so they still count at once). `load-guard`: 2.5 ms
  more in one block, or in two in a row, with a note right after, gives no note up (two in a row gave
  notes up before); 0.4 ms more in every block from then on gives notes up in the third block (the
  first before).
  Corrected 2026-11-14, from two 41 s takes of ST Final on the unit at the instrument budget: the
  guard gave up 0 to 1 notes faded and 0 to 3 choked, all on the arpeggio part, whose worker took 128
  to 256 us a block against its 1,333 us allowance, while the lanes near their limits were the
  Sampler worker serving five parts and a delay. The cause was the lanes' total: each lane's limit was
  cut to the total less what the other lanes took in the last block, so with the Sampler's lane and
  the others near the total the arpeggio's limit fell below what its few voices cost, and its note-ons,
  the most frequent, choked at once (a note-on past the limit choked, as a lane measured past it twice
  did). Now a lane's notes give way only for its own limit; the lanes' total is checked after each
  block, and past it twice in a row notes fade on the lane where giving one up frees the most time
  (the highest cost per note), until the excess less the notes already fading is covered; and every
  give-up is a fade (1 to 3 ms), a choke only where the lane's estimate passes the time its block has
  before it is missed (its allowance, the deadline or a period, not 80 % of it). The guard's figures
  are in `engine.timing` per worker (`guard`: the lane's limit, what it took in the last block, and the
  notes faded for the lane, faded for the total and choked), printed by `oscairn-engine-timing`.
  `load-guard`: a lane a block late with five notes of three voices each (1,500 us) and one on time with
  six notes of one voice (600 us), the total held to one core's 2,000 us (`OSCAIRN_AUDIO_CORES=1`, which
  sets the audio cores' count for the total on a desktop): the cheap lane loses nothing, the costly
  one fades notes for the total and none is choked.

Expected (an estimate, not measured) for ST Final on the unit with A+B: three host processes in
place of nine; at most three hand-overs a wave and two waves (instruments with their inserts, then
the send effects) in place of three; no sleeping on either side; callback at rest the plugins' own
work plus a few tens of microseconds; memory about 25 to 40 MB less per process removed (the
locked runtime, allocator arenas and thread stacks of each process: 8.4 MB for a fixture worker in
the container, 9 MB for the arpeggiator's worker on the unit), and one copy of each plugin's code
and, for the Sampler, a chance to share its sample pool between its instances in one host.

### Isolation

Today a plugin's crash takes down its own process and only it. With hosts it takes down its host
and every instance in it; the engine survives as now, the host is restarted and each of its
instances restored from its recovery record as a worker is today (state, prepared sounds,
selections, parameter values: `WorkerHost::restore`). What is lost is the granularity: one
plugin's crash silences the other parts in its host for the restart (hundreds of milliseconds).
A policy covers what needs more: a plugin can be given a host of its own (a profile or user list,
the same shape as `OSCAIRN_WORKER_EXTRA_BLOCK`'s IDs; and automatically a plugin that crashed in a
shared host, for the rest of the session), so a suspect or third-party plugin behaves exactly as
today. Memory limits become per host (the sum of its instances' declarations, RFC 0025); "too
slow" applies to a host's block and is answered by moving a chain to another host before any
restart. Every plugin goes through the same host; the engine knows no plugin by name.

### Resident instances (the agreed "resident engines")

What happens today, from `Session::read` (the C++ `performance.cpp`; `join_engine` in
`core/control/rust/src/session/performance/load.rs` is its Rust): a node of the incoming Performance
reuses, in order, a shared engine it can join, a playing instance that can prepare its sounds
beside, an effect context, or a free instance (silent 3 s, same plugin, version, path, build
digest and placement); otherwise it loads a fresh one, a new process. On a seamless change every
free playing instance is marked to be kept (`readTaking`'s "middle rule", RFC 0021), so that
switching back finds each Performance's instances holding their state; `take` skips kept ones,
so every incoming node loads fresh: nine new processes for ST Final, about 5 s on the unit. Only
a cut offers them. Outgoing instances ring out into `warm_` (at most 32, least recently used
first); with memory classes on, `evictOpportunistic` lets warm ones go when memory is needed, but
the FANTOM-07's profile has no `osMemory`/`performanceMemory`, so its memory classes are off and
warm instances are bounded by count alone.

The smallest change, before hosts: `take` takes a kept playing instance when no other is free,
before a new process is started (the save and put-back of its state already exist), and the
FANTOM-07's profile names `osMemory` and `performanceMemory` so warm instances are let go by
memory, in the background (`evictOpportunistic`, the pressure trigger). With hosts, residency is
the hosts' normal state: the hosts start with the engine and stay; an instance stays loaded in its
host across changes; opening a Performance loads its state into a matching free instance, starts a
new instance in a host (no new process) only when none is free, and lets unused instances go in
the background only when the memory budget would be exceeded.

Measured first (built 2026-11-13): `engine.timing` lists `instances`, each instance loaded with its
plugin, memory, in use or idle and for how long, and `open`, the last Performance opened: the
instances it reused and loaded, of the reused those holding their state already, and its time
taken apart, the read (within it the loads, process start, plugin load and activation together,
which the engine cannot tell apart; the state loads; the resets and state saves of reused
instances) and the publish at the cue. `oscairn-engine-timing` prints both, so a switch on the
unit shows where its time goes. `control-performance-switch` checks the counts against what the
change did and that the stages fit in the read.

Reuse before a new process, built 2026-11-13: `take` (`Session::read`) offers, last, the free
playing instances the middle rule keeps, before a new instance is loaded; the rule now only
orders them ([RFC 0021](0021-sounds-performances-and-library.md#free-instances-across-a-change-and-instances-kept-warm)).
When a still-ringing instance may be taken: never on a seamless change (free means silent three
seconds with nothing sounding into it, as before); on a cut, any. A node whose instance still
sounds gets a new one beside it on a seamless change, which admission allowed only where both
fit; otherwise the change is a cut (RFC 0025). The reused instance is reset and given the node's
state through the existing restore (its own state saved first and put back if the load fails);
one that does not take the state is let go for a fresh one, as before; the graph gives it new
note routes and, at its first budgeted block, its voice limits (by the graph's code, not tested);
`session.status` counts its late and silent blocks from the takeover. Measured in
`control-performance-switch` (M3 Max, other builds running, two runs): 34 plain fixture
instruments in workers 522 to 665 ms all loaded, 191 to 224 ms all taken over (the loads 432 ms
of the first, against 63 ms of state saves); in the engine's process 26 to 33 ms and 120 to 160 ms,
the state save of each playing instance (RFC 0021's put-back) costing more than loading it.

A resident pool under a memory budget, built 2026-11-13: with memory classes the instances kept
warm are bounded by memory (admission's room for opportunistic data), not by the count of 32,
which remains only without them; before a Performance is read at the cue, kept instances of
plugins it does not use go, the largest first (least recently used until issue 9, 2026-11-27),
until its new instances fit (its estimate less what it may take over: instances kept warm and the
last one's free instances, of its plugins), and after the change admission's eviction takes the
rest as before (a change that cut or let go for memory lets them go only as far as the room needs,
the largest first: it had let every one go); a worker let go ends on a thread of its own
(`Session::letGo`), never on the audio thread and without the control thread waiting for its
exit. The FANTOM-07's profile names `osMemory` 250 and `performanceMemory` 300 MiB, about 380 MiB
for plugin instances in use and kept warm ([the arithmetic](../fantom-0.md#what-oscairn-has)).
`control-performance-switch-workers` checks: one byte short, the least recently used instance kept
warm goes and its worker exits in the background, the instances in use stay; with no room every
one kept warm goes and none in use. Memory comes from each worker's resident memory as the
engine reads it (`residentBytes`); a plugin in the engine's process counts none, so is never let
go for memory (the shortcut RFC 0021 names). Unverified on the unit: whether 250 MiB keeps the UI
out of swap. Only where the app sets the budget: `--engine-only` runs without one.

Residents that cost nothing but memory, and give it back (2026-11-14). On the FANTOM-07 seven
workers kept warm from earlier Performances held 135 MB (a 76.5 MB Analog and a 21 MB FM no loaded
Performance used), their main threads at 0.5 to 2.6 % of a core while idle, and MemAvailable fell
from 300 to 172 MB over a session. What was built:

- **An idle worker costs next to nothing.** A worker's control thread woke every 10 ms to copy
  its plugins' parameter values into the shared block, playing or not, and the engine asked each
  instance kept warm for a service (a request and an answer) every tick, or every 20 ms on a
  device. Now the control thread copies the values only when its audio thread has rendered a
  block since the last copy, every 10 ms while it renders, and with none rendered it sleeps until
  a request (every request still copies them after it); the engine services instances kept warm
  once a second (a plugin's main-thread callbacks, which an idle one needs rarely). The audio
  thread still wakes once a second from its doorbell wait, as before. Nothing on the audio path
  depends on the control thread's tick: it serves the socket and copies values the engine reads,
  and the audio thread waits on its doorbell. A first build kept a 100 ms tick after
  `control-performance-switch-workers` failed 1 run in 5 in the Linux container with the control
  thread sleeping (blocks silenced after takeovers) and 0 in 5 with a tick; those runs were not
  interleaved, one setting after the other while other builds loaded the host, and later, at a
  host load average of 140 to 186, the test timed out with the 100 ms tick as with the sleep, and
  its silenced blocks came with wake-ups of the workers' audio threads of 2 to 12 ms and round trips
  of 53 ms, which points to the host's scheduling (not shown). On the unit the engine holds the CPU wake-up
  latency request while it plays ([CPU wake-up latency](#cpu-wake-up-latency)); a takeover's first
  blocks after a worker kept warm a long time are to be checked there (`oscairn-engine-timing`'s
  wake). Measured in the Linux container: a worker kept warm 0.5 % of a core before, 0.0 % in 10 s
  after (below `/proc`'s 10 ms resolution). `control-residents-workers` holds each worker kept warm
  to 0.3 % of a core while another Performance plays.
- **By the memory the system really has.** The profile's `compute.availableMemory` (MiB; the
  budget's `available`, Linux's MemAvailable less CmaFree, the free part of the kernel's CMA reserve,
  which plugins do not get) is what must stay available. Once a second, while
  less is available, instances kept warm are let go, oldest and largest first (the longest idle
  times its resident memory), until those let go held the shortfall; after letting go, the next
  check waits two seconds more, as a worker's memory comes back only as it ends. A Performance
  about to load first lets go of those it does not use until what is available, less its
  estimate (less what instances kept warm of its plugins hold, which it may take), stays above
  the floor. A Performance prepared ahead does the same, and where that is not enough it is not
  prepared and loads when it is cued (#901). Admission and the load guard do not change: an estimate still refuses as before;
  instances kept warm are opportunistic and never counted there. The FANTOM-07's profile names
  100 MiB ([why](../fantom-0.md); to be measured on the unit). The memory
  pressure trigger (PSI) stays, for what this misses.
- **A build replaced on disk** (a library install of a new version or build): an instance kept
  warm whose plugin's build digest no longer matches the file at its path can never be taken over
  (a free instance must match plugin, version, path and digest), so it is let go at the next
  once-a-second check.
- **`memory.release`** lets go of every instance kept warm now, each worker ending on a thread of
  its own, and says how many and their memory ([control protocol](../control-protocol.md)).
- `memory.state` gives the floor (`available`) and what the system has available (`systemAvailable`).

The engine at rest, outside its audio thread (2026-11-14; the Linux container, one Performance in
seven workers, no notes, each thread's CPU over 10 s): the main thread 5.3 to 5.9 % of a core, each
worker's supervisor 0.6 to 0.7 %, the MIDI-out thread 0.3 to 1.1 % and JUCE's timer thread 1.0 to
1.5 %. A supervisor read its worker's memory and CPU time (`/proc` on Linux) every 10 ms: now every
100 ms, crashes and hangs still seen at the 10 ms tick (0.2 to 0.4 % each). The
MIDI-out thread woke every millisecond with no MIDI output open: now every 100 ms then (0.0 %).
The engine's main loop, `runDispatchLoopUntil`, woke every millisecond to look for messages: on
Linux it now sleeps in JUCE's message loop until one comes, a timer ending it on a signal (4.5 %,
within the spread). The 5 ms service tick itself and the timer thread that drives it are unchanged.
Engine CPU outside the audio thread at rest, summed: about 12 % of a core before, about 8 % after.

`control-residents-workers` checks each: five workers kept warm idle while a Performance
plays; one of them let go when its build is replaced; 1 KiB short of the floor, one more let go and
none in use; above it, the rest stay; `memory.release` lets go of the rest; and a Performance
opened with only the floor available lets go of the instance it does not use and takes over the four
it uses.

### Migration, in stages that each leave main working

1. Independent of hosts: the deadline rule, the engine's main-thread service cut, the sharing
   stopgap (`OSCAIRN_SHARING=cpu`), the spin, admission per core (RFC 0025), all built
   2026-11-13.
2. **Built 2026-11-13** ([stage 2 status](#stage-2-status-plugin-hosts-2026-11-13)), but for the
   chain placed together. A worker process that holds several instances of different plugins: `Op::Init` loads the first,
   a new `Op::Load` adds another node (the node index, shared block and control protocol are per
   node already: a worker holds a root and its effect contexts today); one audio thread per
   process serving every node with a request pending, in order, behind one doorbell word, so a
   wave's hand-overs to one host are one wake-up. The engine places nodes on a fixed pool of
   hosts (a placement step in `loadPlugin`, by measured cost with the Session's measurements);
   a plugin on the own-host list gets a host of its own. Default stays one per instance until
   measured.
3. Chains rendered in a host: the graph fuses a part's chain whose nodes share a host into one
   step, the host routing each node's output to the next itself (events and parameters still per
   node, meters from the host's per-node peaks). Built 2026-11-15 for any routing, as
   [plugin groups](#plugin-groups-2026-11-15): each node keeps its step and shared block.
4. Residency across changes with background replacement (above). Before hosts, built 2026-11-13
   for one process per instance: reuse before a new process, the instances kept warm bounded by
   memory and let go in the background.
5. A+B's polling everywhere, now safe; the host-wide voice budget fed from hosts' block times.

What oscairn-worker-bench measures before and after each stage: hand-overs a block, real-time
threads, the callback's distribution, engine CPU (audio and main thread), resident memory of all
processes; on the unit, `oscairn-engine-timing` per worker (to become per host) and `top`.

### Stage 2 status: plugin hosts (2026-11-13)

Built, behind `OSCAIRN_PLUGIN_HOSTS` (the profile's `compute.pluginHosts`; 0, a worker per instance, everywhere, the FANTOM-07 included
since three hosts measured worse there: [fantom-0.md](../fantom-0.md)). What was built and decided while building:

- **One audio thread and one doorbell per worker, in both modes.** `Op::Init` now starts a worker
  with no plugin (the rate, the block, the mode and the doorbell, a small shared block of its own);
  `Op::Load` loads a plugin into it, as often as wanted, beside those it holds. The worker's single
  audio thread sleeps on the doorbell's ring, which the engine moves after handing any node a
  block, and renders every node with a block pending, in node order, until a pass finds none. A
  worker of one plugin and its effect contexts, which had an audio thread per node, now has one.
  Nodes are published to the audio thread at a pass's boundary and taken from it after the pass
  that may use them, so loading and unloading an instance never stops the others.
- **No system call that wakes nobody.** The engine makes the wake-up's call only while the worker
  says it sleeps on its doorbell, and the worker wakes the engine only while the engine says it
  sleeps on the node's `done` (both sides a store, a full fence, then a read of the other's word).
  Before, every hand-over cost the engine a futex wake and every result the worker one, waiting or
  not.
- **Placement at load, by measured cost, never by plugin identity.** An instance goes, as it loads,
  to the host whose nodes cost least (each plugin's cost the Session's measurement of its busiest
  sustained share of the block, `set_plugin_cost`, fed from `measured_` as it loads and as it
  measures; a plugin never measured counts a tenth); ties go to the host with fewer nodes; while
  there are fewer hosts than the policy's, a new one is started. Instances never move while they
  play; a Performance's load or a part's added instance is where placement happens.
  **Not built: a part's chain placed together** (that needs the chain known at load, stage 3).
- **Hosts are resident.** Started as instances need them, kept for the engine's life, also when
  empty (stage 4's first part: a Performance switch reloads instances into running hosts, no new
  process). The interface to the Session's resident pool (being built elsewhere) is `loadPlugin`
  as before, `pluginHosts()` (each worker process: its process ID, pooled or not, its nodes'
  plugins, their cost) and `set_plugin_cost`; the Session's Performance loading is untouched.
- **Waiting in a host.** A host's nodes render one after another, so a node's own allowance from
  its hand-over (half a period) does not hold: a node in a host waits to the callback's deadline
  (as step 6 does), the allowance only where no deadline is set.
- **A crash takes down one host.** The supervisor restarts it with every instance it held, each
  from its recovery record (each plugin loaded again in the order its node came, then its effect
  contexts; one whose own node is gone loaded only to make its contexts from). The host's memory
  limit counts each plugin's shared bytes once (they were the largest of all nodes' when a worker
  held one plugin). A hang is the host's: a block past the limit with no
  plugin of the host handed another meanwhile (step 5).
- **The plugin a failure is put down to gets a worker of its own.** On a crash by a crash signal
  (not SIGKILL, which is the engine's own or the system's) or a hang, the doorbell says which node
  the audio thread was rendering, else which node's request the main thread was serving; that
  plugin's nodes move to a worker of their own (it starts failed, and its own supervisor restarts it
  with them), the host restarts with the others, and the plugin's later instances get workers of
  their own for the engine's life, as do those on `OSCAIRN_OWN_HOST` (`compute.ownHost`). A plugin
  whose load takes a host down joins them too. A crash on a plugin's own thread while the audio
  thread renders another is put down to that other: a known limit.
- **Spin.** Workers count as audio threads per process now, so three hosts and the engine's thread
  on four cores spin (the rule of [spinning before sleeping](#spinning-before-sleeping) unchanged).

Tests: `plugin-hosts` (new): seven instances placed by cost in two hosts, an effect at half the
block beside one instrument and five instruments in the other, the hosts staying, empty, when the
instances go; three instruments and an effect in hosts sounding sample for sample as in the
engine; **a host killed with SIGKILL while it plays (from another thread, as a crash comes): the
other host's effect sounds exactly as without the kill and misses no block, no callback runs past
the period, and the killed host's two effects come back and play as before** (10 of 10 runs on
macOS, back within 10 to 30 blocks); a plugin crashing a shared host (the fixture's crash on key 0)
moves to a worker of its own and a later instance of it gets one too, the other plugin back in its
host, each restarted once; instances loaded into and unloaded from a host while one plays there,
which sounds as before and misses nothing. Every graph and Session test that runs with workers runs
again with three hosts (`-hosts`). Found on the way, not changed: an instrument without sound
contexts renders through the graph's prepared instances, which wait for each worker block in turn
(`process`, not handed over and collected), and a block on an audio helper thread has no callback
deadline (`callbackDeadline` is the callback thread's), so such a worker's wait runs to its
allowance; with a dead host the instrument after it in the wave then missed its block.

Measured with `oscairn-worker-bench` (ST Final's shape: ten fixture plugins at 150 us a block;
10 s, three runs each, medians; before is main at 79770480), not on the unit:

| | before | a worker per instance (this build) | three hosts | before, spin 200 | three hosts, spin 200 |
|---|---|---|---|---|---|
| Linux container (4 CPUs): worker processes / resident MB | 10 / not printed | 10 / 39.1 | 3 / 17.4 | 10 | 3 / 17.4 |
| engine audio thread, % of a core | 9.5 | 9.7 | 8.9 | 37.4 | 38.0 |
| engine main thread (service every 5 ms), % | 5.6 | 5.8 | 5.7 | 5.3 | 5.4 |
| blocks late / silent in 10 s | 67 / 95 | 121 / 200 | 20 / 30 | 29 / 132 | 39 / 218 |
| macOS (M-series): resident MB / callback p50 (us) / audio thread % | not printed / 626 / 4.8 | 91 / 645 / 5.8 | 34 / 751 / 5.1 | | |

The container's spread between runs of one setting was as large as the differences between the
first three columns (single: silent 66 to 261); only memory and the process count are clear.
System calls over 6 s of the ST shape under `strace -f -c` in the container (which slows
everything, so most blocks are late and every hand-over sleeps): futex calls a block 41 before,
37 with a worker per instance, 24 with three hosts; `getrusage` 10 a block before (one per worker
block), 7 with hosts (one per pass). On macOS three hosts lengthen the callback (751 against
645 us at the median): ten workers ran in parallel on a machine with more cores than workers,
and three hosts render serially what ten processes rendered at once; on four cores ten workers
cannot all run at once either.

**The spin with hosts:** three hosts and the engine's thread fit four cores, so the profile's
spin applies again, and in the container it cost the engine's thread about 29 points of a core
(9 % to 38 %) and missed more blocks, not fewer. The unit should be measured with and without it
(the A/B plan below) before the profile keeps both; the engine's thread at 65 % on the unit with
the spin on is the same effect.

### Plugin groups (2026-11-15)

Why: on the FANTOM-07 each worker costs the engine about 45 us a block even with its plugin asleep,
and a 22-worker Performance spends a third of a core on it at rest. The 45 us is two scheduler
wake-ups (the worker's audio thread woken by the doorbell, then the engine's thread woken from its
wait on `done`; in an arm64 container 17 to 18 us of a 36 to 48 us round trip is the first, 4 to 5
us the render of an asleep plugin, the rest the second). Fewer round trips is the lever; the
owner's direction: a worker carries one or more plugins and the device profile decides.

How (built, behind placement: with a worker per plugin instance, the default, nothing changes):
the plan compiler forms groups inside each worker process. Walking nodes in dependency order, a
node joins the group of its audio sources when it and they render in the same worker process and
can hand blocks over, all its audio comes from members of one group (none from the graph input or
a node elsewhere), its note and lane sources are in earlier waves (so its events are known when
the group is handed over), it shares no engine with a node of that wave, it is not retiring and
has no ring-out routes, the plan is not a played change whose gains ramp (`commit(true)`: the
ramps are the engine core's state), blocks fit the worker's buffer, and `OSCAIRN_WORKER_GROUPS`
is not 0. A joining node takes its group's wave. A path leaving a group and coming back is
impossible by the second condition, so groups are convex; splits, merges, gains, live gain slots
and taps to consumers outside all stay in a group.

Each node keeps its own step, shared block, request and done; the engine hands every member its
block in the group's wave and collects each as before, so meters, listening, lanes, NOTE_ENDs,
the output guard, `called`/`rested`/`asleep`, render time, the voice report and cost stay per
node; the run cores are unchanged. A follower's request carries its routes (the source's index in
the worker, channels, gain, the block's live gain products, first); the worker renders a follower
after its sources in the same pass, its input mixed from their outputs with the engine core's
formula (`-ffp-contract=off`) after a mirror of the engine's output guard, run on a source's block
only when a follower first mixes from it (2026-11-17: run on every node's every block, its scan of
every output channel was 27 % of a worker's audio thread at rest on the unit, about 14 us a block
for an instrument's 18 channels; the engine guards what it reads from a worker itself, so a node
nothing in its worker mixes from is never scanned there, and the scan is four lanes at a time;
`control-group-guard`: a runaway mixed between two effects of one host stays in the first). Per block a follower
is fused (a source was handed; a source not handed has its engine output, final by then, written
into its shared output first), standalone (no source handed: its engine input is exact), or lost
(a source still busy with an old block, or moved to another worker by a crash: silenced as a busy
block, events carried). A follower is never rested while a source was handed that block, so a
group rests only when every node in it may. A crash takes the process down with every group in
it; each node is restored as in a plugin host. Exactness holds without lost blocks, restarts or
voice-budget pressure (a follower's lane limit is set before its sources' block is measured).

Tested: `plugin-groups-rest-{disabled,all,0}` render a serial chain, a send tapped mid-chain, a
split and merge with gains, a live gain moving inside a group, a NaN through the guard between
nodes, audio from the input splitting a group, notes from the input into a member, a part
switched off and on, a node retiring and a ramped played change, each grouped in one host against
groups off in the same host and against a worker per plugin, sample for sample and event for
event, and check which nodes the rule groups; a publisher on the own-host list forms none; a host
killed while a group plays comes back grouped and sounding. Not covered: a shared instance with
sound contexts as a member, notes or lanes from a group's own wave (the fixture plugins send
neither).

Measured with `oscairn-group-bench` (Sick tines' shape: an instrument into five parts of three
inserts, five sends, a master, every plugin the fixture's effect asleep on silent input; arm64
container on 4 CPUs under other load, two runs, block p50 at rest / first block after a second of
silence): a worker each 401 to 913 / 448 to 682 us; one plugin host with groups 215 to 229 / 404
to 409 us (21 of 22 nodes in one round trip), without 644 to 698 / 703 to 773 us; three hosts 670
to 741 us either way, as cost placement scattered every chain over them and no group formed.

#### Placement by group (2026-11-15)

Groups form only where their nodes share a process, so placement decides them. The unit of
placement is the group, decided before anything loads: as a Session opens a Performance
(`addNodes`), `placementGroups` reads the document's audio wires by the same rule the plan
compiler groups by (a node no plugin's audio reaches is alone: a part's instrument or a shared
instance; one whose audio all comes from one group that is not alone joins it; any other heads
its own: a part's first insert, a bus, the master) and each plugin loads under its group
(`PlacementScope`). A Performance's open time did not change (`control-performance-switch-workers`,
the cold open 22 to 25 ms on main and on this branch, 23 to 30 with `chain`, two runs each, in the
container). Instances reused from the Performance playing or kept warm stay where they are.

The policy, `compute.workers` (`OSCAIRN_WORKERS`), engine-independent of the device:

- `plugin` (the engine's default where the profile says nothing, and `compute.pluginHosts` 0): a
  worker per plugin instance, as before; nothing groups. Desktops and the other profiles keep it:
  the choice of `chain` was made on the FANTOM-07's four cores, and a desktop with many cores may
  render better with a worker per plugin; nothing measured there says otherwise yet.
- `chain`: a worker per group, made with its first plugin and gone with its last. A part's
  instrument alone, its inserts one process and one round trip, each bus and the master their own;
  parts stay isolated from each other and instruments from effects. Sick tines: 7 processes and 3
  waves in place of 22 workers. The FANTOM-07's profile sets it (the owner, 2026-11-17, on the
  unit's lost blocks in a pedalled passage in Sick tines: a worker per plugin 26 to 31, `chain` 0
  to 1, a pool of 3 unstable); a crash there takes down one part's chain, which comes back with
  each plugin's state while the other parts sound (`plugin-groups`' chain kill).
- `pool` with `compute.pluginHosts` N (3 if absent; `pluginHosts` alone still means `pool`): at most
  N hosts, a group never split over them, placed by measured cost, a group placed alone (an
  instrument) taking a host of its own while there are hosts enough.
- `pool` 1: every plugin of the Performance in one process, for the smallest devices. Its whole
  graph becomes as few round trips as the rule allows (Sick tines and the 22-plugin shape: one after
  the first node's). What a device gives up: no parallel rendering over cores (one audio thread
  renders everything), one crash silences every part until the host restarts (each plugin restored),
  and one slow plugin delays all. Hosting plugins in the engine's process (no worker,
  `OSCAIRN_PLUGIN_WORKER` empty) would save the last round trip and the host's memory on a
  single-core device, but a plugin's crash then ends the engine and its hang stalls the audio
  thread with nothing to give up on it: against the owner's isolation rule, so not a profile choice.

The own-host list (`compute.ownHost`, by ID or publisher) wins over every policy. With
`compute.engineAudioCores` and `compute.workerAudioCores` (`OSCAIRN_ENGINE_AUDIO_CORES`,
`OSCAIRN_WORKER_AUDIO_CORES`; each in place of `audioThreadCores` for its side) the engine's audio
thread and helpers keep to one list and workers to the other, and with `chain` or `pool` each worker
process takes one core of its list, round-robin, so groups of different parts land on different
cores (the unit, unpinned, piled nine workers on two cores and left one nearly empty).

Two parts using the same effect:

1. Each part its own insert of one plugin (its own settings): two instances, each in its part's
   group, so under `chain` each in its part's process, run in its part's round trip; code pages are
   shared by the system, each instance's state is its own as before.
2. One effect as a send or bus fed by several parts: one instance, the head of its own group (its
   audio comes from several groups), its own process under `chain`, one round trip a block.
3. Effect contexts (`oscairn.effect-contexts`, RFC 0007: several logical effects on one engine,
   each with its own parameters, state and history; of the shipped plugins only the Delay offers
   it): a Session makes one only when a document saved one (`engine` naming another node) or on
   `effects.create`; inserts of different parts never share one instance on their own. Nodes on one
   engine never render in one wave (the compiler's existing rule), so five chains each holding a
   context of one instance would break at it: the contexts in five waves one after another, each
   chain's nodes after its context a group of their own. In one process the worker renders serially
   anyway, so a later step can let a group take a context of an engine all of whose nodes are in
   that process; not built. For the five-chain shape, separate instances keep five processes and
   five parallel round trips, one wave; one multi-context instance forces the five chains into one
   process and five waves. The memory saved is the instance's overhead only (each context keeps its
   history: the Delay's two seconds of stereo float, 768 KiB, either way), and each block touches the
   same per-context state. So the default stays an instance per insert; contexts where a document
   asks for them.

Tested (`plugin-groups-rest-*`, with the Basic Synth): under `chain`, `pool` 3 and `pool` 1, Sick
tines' shape (a shared Basic Synth over five buses, five four-deep chains, each tail into the master
with its level, pan and two sends summed per channel, as a Session compiles the three wires), two
instruments sharing an effect bus and the 22-plugin shape render sample for sample as under
`plugin`; which nodes share a process (`lane`) and a round trip (`grouped`) is checked for each;
`pool` 1 with the instruments on the own-host list keeps them apart and the rest in one process;
under `chain` one part's process killed while a note is held silences that part alone and it comes
back (as under `plugin`, with KILL_PLUGIN set); the core lists' parsing.

## The device A/B plan

On bundle c4bc60da or later, engine alone (`--engine-only`), the performance governor as the
start script sets it. For each configuration, each Performance ("Rd 73 Chill", "# Organ", "ST
Final"): open it, wait 10 s, then `oscairn-engine-timing /run/oscairn/engine.sock --seconds 20`
at rest and again with four keys held (ST Final: its arpeggiator running), and `top -b -n 2 -d 5`.
Stop with `./oscairn-fantom-stop` between configurations.

| configuration | start | expected if it helps |
|---|---|---|
| baseline | `OSCAIRN_CPU_LATENCY=keep OSCAIRN_WORKER_SPIN_US=0 ./oscairn-fantom-start --engine-only` | wake p50 256 to 512 us, as measured before |
| + wake-up latency request | `OSCAIRN_WORKER_SPIN_US=0 ./oscairn-fantom-start --engine-only` | wake p50 under 64 us (seen on 7114a440) |
| + spin (profile default 200) | `./oscairn-fantom-start --engine-only` | Rd 73 Chill: wake p50 near 0, round trip p50 drops by the wake; ST Final: no worker spin (more workers than cores), the engine's waits shorter by its own wake-up |
| + deadline allowance | `OSCAIRN_WORKER_DEADLINE=1 ./oscairn-fantom-start --engine-only` | fewer silent blocks for the instrument in a chain; callback max never above 2.27 ms from waiting |
| + parts not shared | `OSCAIRN_SHARING=cpu ./oscairn-fantom-start --engine-only` | ST Final's five Sampler parts in five workers every time; no worker above its allowance at rest |
| plugin hosts (profile default since stage 2) | `./oscairn-fantom-start --engine-only` | ST Final in three worker processes (`ps`), engine audio thread above the no-spin figure while the spin is on; memory about 25 to 40 MB less per process removed; then kill one host's process (`kill -9`) while ST Final plays: the other hosts' parts go on, the killed host's come back within about 0.1 s (21 to 72 ms on macOS) |
| hosts, no spin | `OSCAIRN_WORKER_SPIN_US=0 ./oscairn-fantom-start --engine-only` | engine audio thread lower than with the spin; whether blocks go late or silent more often decides the spin |
| a worker per instance | `OSCAIRN_PLUGIN_HOSTS=0 ./oscairn-fantom-start --engine-only` | as before stage 2, for comparing |

Read from `oscairn-engine-timing`: each worker's `wake` and `round trip` p50/p99/max, `silenced`
and `not handed: busy`, the callback's duration p50 and max, the deadline misses over the
interval; from `top`, the engine's and each worker's CPU and the free memory and swap. The
deadline rule and the main thread's 20 ms service are always on in these builds; their effect
shows against bundle c4bc60da's figures: the engine's main thread well under 38 % of a core, and
no callback longer than the period from a worker's wait.

### Resting asleep workers is the default (2026-11-27)

A worker whose plugin returned `CLAP_PROCESS_SLEEP` is left uncalled, after a hold of 192 blocks,
until something comes for it (RFC's rest: `OSCAIRN_WORKER_REST`). From 2026-11-15 the default rested
only a worker no note could reach, so a part that could be played was never cold; `all` rested any.
On 2026-11-27, after the FANTOM measurement (ST Final at rest, 13 workers: the engine thread about
20 % cheaper; 40 notes after more than 1 s of silence, alone and with ten keys held on another part,
with no late, silent, lost or deadline-missed block), the owner made `all` the default. Unset and
`all` are the same; `disabled` keeps the 2026-11-15 rule and `0` calls every worker every block.
Workers of the extra block never rest, so on the FANTOM the Sampler (alone in its profile's extra
block) does not rest either. `worker-rest-diff` plays one session unset, `all` and `0` and compares
every output bit for bit.

## Share by default, split under load

### Where it is decided today

- **The host decides, with no setting anywhere** (not per profile, Performance or part).
  `Session::add` asks `sharing_source` (`core/control/rust/src/session/sharing.rs`): a new part shares an
  instance with the same plugin ID and the same file path that has room; `share_instrument` adds
  an instance when none has. Room (`room` in `core/engine/rust/src/context.rs`) is
  the smallest of free output buses, free MIDI channels and free sound contexts. A Performance's
  load forms sharing again (`join_engine` in `core/control/rust/src/session/performance/load.rs`),
  the same way on every load, and the next Performance's sounds are prepared in a playing instance
  only where that changes nothing ([the same layout on every load](#the-same-layout-on-every-load-2026-11-13)).
  A plugin can share when it offers native sound contexts, a sound saved on its own, several
  output ports and a stepped output-bus parameter: FM (8 contexts), Analog (16) and the Sampler
  all share in today's builds, as does the Basic Synth (8).
- **Nothing can give a part an instance of its own** while another of the same plugin has room
  (RFC 0021 says so). The only way today is loading the plugin from byte-identical copies at
  different paths, a test trick that also defeats instance take-over between Performances.
- **A shared instance is one worker, one audio thread, one core and one allowance:** its parts
  render one after another in one block request. A silent block silences every part on it, and
  the panic of [what a miss does today](#what-a-miss-does-today) ends every part's held notes.
- Placement is per plugin ID only: in the engine or in a worker (`PlacementPolicy`). Nothing
  looks at CPU or cores.
- RFC 0025's CPU budget is one pooled number, a share of one audio thread's time, with no per-core
  notion.

### Fair voices between the parts of one instance

A requirement of its own, apart from load: **sharing must not starve a part.** The voice pool is
the plugin's and all its contexts draw on it (FM: one pool of 16; Analog: one store of 2 × 64
Surge voices; the Basic Synth: 128). The host's voice budget is one figure, measured once per
instance, with each part's reserve and priority passed through `oscairn.voice-budget`; but with no
budget set it does nothing, and the per-context `limit` it passes is 0 ("the host keeps each
part's note limit itself", `voice-budget.h`). Observed in a container (not CPU-dependent; a code
reading and test kit of 2026-11-13, `reports/Oscairn engine sharing and voices.md` outside the
repository): two FM parts sharing one instance with 16 keys held gave the first part 0 voices and
the second 16; with four parts the first three were silent or nearly; four separate instances
held 16 each. FM and Analog give up voices themselves, so the host's `stolen` and `chokes` stay 0
and the Mixer shows nothing. Sharing today can silence whole parts, not just lower the total.

Proposed (step 9a, before any load-based split):

- **A fair share per context, always:** the host passes each context a limit even with no CPU
  budget: its part's `maxNotes` if set, else the plugin's pool divided among the parts sounding,
  with each part's reserve (RFC 0018) guaranteed first. The extension already carries a limit per
  context; the plugins must honor it (FM, Analog and the Basic Synth implement the extension; that
  they honor a per-context limit, not only the instance's, is to be checked per plugin).
- **A host rule for plugins that do not:** where a plugin ignores per-context limits, the host
  counts notes per part (it already does for `maxNotes`, `NoteRoute::route`) and steals within the
  part that is over its share before the plugin's own stealing reaches another part.
- **Reported:** `parts.meters` gives each shared part its own voices and steals, which it does not
  today for shared nodes.

Tested with the test kit's two- and four-part shared instances: every part keeps at least its
share at 16 keys, with and without a CPU budget.

### Splitting under load

- **The signal:** each instance's block time inside its worker, its p99 over the last second
  against its allowance (step 2's counts and the round trips; step 11 adds it to the report).
- **The action:** start a second instance of the same plugin in a new worker, prepare the part's
  Sound in it (RFC 0021's prepare beside, off the audio thread), then move the part: new notes go
  to the new instance while the old one plays out the notes it holds (the existing ring-out of a
  retiring sound). No gap: nothing is cut, and the part's parameter values, channel, bus, zones,
  note limit and meter live on its node, not in the instance (`core/engine/rust/src/context.rs`). What does not
  move: the old instance's voices (they ring out), and any state the plugin keeps per instance
  rather than per sound context (which the plugin's snapshot of the Sound carries).
- **Which part moves:** the part with the most voice time (the voice report's per-note cost,
  RFC 0018) that is not the only part on its instance.
- **Merging back** under low load is the same move in reverse, done only when the moving part is
  silent.
- **The profile's bias:** `compute.sharing`: `memory` (share until the instance is past its
  allowance, the default on 1 GB devices), `balanced` (split at 60% of the allowance), `cpu` (an
  instance per part when memory allows, the desktop's default). Proposed values; to be measured.
- **Memory:** a split is an instance's shared bytes again (`oscairn.memory`'s `shared_bytes`, the
  samples or wavetables) plus the part's context bytes. It is refused, and reported, when that
  does not fit the committed share (RFC 0025's memory classes); the part then stays shared and the
  instance sheds voices.
- **Voice limits follow the parts:** each part's share (above) is its own; the instance's limit
  becomes the sum of its parts' shares, capped by the host's voice budget, which stays the real
  limiter. A split moves the part's share with it, and the part gets a whole pool.
- **The hooks:** `Session::sharingSource` (adding a part), `Session::read` (forming sharing on
  load) and `SoundContext::room` (the room the bias narrows); a part pinned to an instance of its
  own is a per-part flag in the Performance read there.
- **Memory, indicative:** about 144 MiB for four Sampler parts sharing one instance against about
  339 MiB for four instances (measured in a container, not on the device).

### Can two Sampler instances share loaded samples?

Not today, as far as the repository shows (the Sampler's source is in its own repository and was
not read for this RFC: **unverified** beyond these documents): each instance is its own worker
process, and sfizz preloads the start of every sample into its own heap and streams the rest on
its own threads; RFC 0025 counts the sample files as the kernel's page cache, which processes do
share, but the decoded, preloaded floats are private to each. Sharing them would need the plugin to
map read-only sample data that the kernel can share (files already in the playback format, mapped
with `mmap`), or a host service handing out shared, read-only sample memory (an `oscairn.assets`
extension). Either is a plugin change; this RFC records the question for the Sampler's own work
and does not design it.

## Start-up and first-use stalls

What the host can require or do (step 10):

- **A Sound is playable only when prepared:** `oscairn.sound-contexts`' prepare runs on the main
  thread and "may read files" (`sound-contexts.h`), so loading is already off the audio thread for
  plugins that use it. What is missing is a way for a plugin to say it is still loading in the
  background (sfizz's streaming threads, a wavetable cache). Proposed: an `oscairn.ready` draft:
  `is_ready(context)` and a callback when it becomes ready; until then the part is shown as
  loading, its notes are not sent (or are sent and the part muted), and a Performance change waits
  for it like any prepare. A plugin without the extension is ready when prepare returns.
- **Warm-up blocks:** before a new instance goes live, the worker renders a few seconds' worth of
  silent blocks and, if the plugin allows, a silent chord at zero gain, on its audio thread, so
  first-touch page faults, lazy tables and allocations happen there. The engine already keeps the
  first 512 blocks out of the steady timing (`BlockTiming`); this moves them before the first note.
- **Memory locked and touched:** at `instrument` level the engine and workers lock their memory
  (RFC 0025); locking does not fault in pages a plugin allocates later, so warm-up matters even
  then.
- **What belongs to plugins:** allocating, loading files or building tables on the audio thread at
  the first note is the plugin's to fix; the porting guide should say so with the measurement.
  Analog's 7–16 ms stalls at one note are far past any allowance or extra block; their cause in
  the Surge code is **unverified** (allocation, wavetable loading and denormals are the usual
  ones) and needs a profile on the device. The Sampler's first-chord stall is consistent with
  sfizz waiting on its streaming threads for samples whose start was not preloaded; also
  **unverified**.

## What the timing tools must report

Steps 2 and 11; built marked as such.

- Each worker's allowance (built) and, with step 6, the allowance it got per block (a histogram).
- Blocks past the allowance by cause: played late (built), silenced after waiting (built, as
  silent), silenced because the worker was busy (built: `busy`, within silent), the
  plugin's own block longer than the period (in `deadlineMisses`).
- Panics and note cuts caused by misses (built, `missPanics`, the panics sent right after a block
  the worker did not render; since step 4 none follows a late or busy block, only one whose events
  were lost: a control silence in the worker, or a carry that had to drop a release).
- Each part's latency state: normal or one block late, since when, and how often it entered and
  left (step 8).
- Each instance's parts and its share of their voice time, for sharing (step 9). Built, the
  layout only: `engine.timing`'s `instances` give each instance in use the open Performance's
  nodes and parts on it and its worker, in an order the same Performance keeps from one load to
  the next, and `cores`, the cores the audio threads keep to; `oscairn-engine-timing` prints
  them. The voice time share is not built.
- The wake-up cost of each worker: its round trip less its block time inside the worker, which
  shows a worker waiting for a core (step 7's measurement). Built: the round trip taken apart,
  `collect` (until the engine's thread came for the block), `wake` (until the worker's audio
  thread ran) and `run` (the worker's whole block, the panic's reset included), each a histogram
  in `engine.timing`; with each worker's audio-thread page faults (`minorFaults`, `majorFaults`).
  The audio thread's own CPU time per block (`cpu`, a histogram beside `run`, whose largest value
  carries the cpu of the same block as `maxCpu`) and its involuntary context switches
  (`involuntarySwitches`) tell a run that was computing from one that was not scheduled.
  Tested by `control-worker-timing`: one block stalled in the plugin, every part apart, the cpu far
  below the run for a stall that sleeps and close to it for one that spins.
- The callback's duration and lateness, and the device's underruns, as now.
- The same cpu histogram keeps a stall out of the admission estimates ([RFC 0025](0025-resource-budgets.md#status)):
  a plugin's cost is a running mean of its blocks' wall time held to the CPU time its audio thread
  used, so a block the kernel did not schedule counts for the work done and no more, and notes
  held do not count as cost at rest. The first estimator took the largest block seen, so on the
  FANTOM-07 the stalls and held notes of one night's test runs made Analog cost 211% of the audio
  time at rest and refused nearly every Performance; `budget.forget` lets go of such figures.
  Tested by `control-estimates`.

## Decisions for the owner

Each with a recommendation, and the owner's decision of 2026-11-13. The build order after step 4
is set separately.

1. **The miss policy (step 4): stop ending a part's notes on a missed block.** Recommended: yes,
   first, before any other change; it is a behavior fix more than a policy. **Decided: yes, and
   first** (built: [step 4 status](#step-4-status)). With it, "probably yes" to the allowance
   following the running block length rather than the most a block can be, to go in after it
   (built: [the allowance today](#the-allowance-today)).
2. **"Too slow" (step 5): restart only a worker that has stopped making progress;** shed voices,
   then use the extra block, for one that is merely slow. Recommended: yes. **Decided: yes** (built:
   [when a restart is right](#when-a-restart-is-right); the extra block on its own is step 8).
3. **The allowance from the block's deadline and the graph's waves (step 6),** behind a setting
   until measured, then the default. Recommended: yes. **Decided: yes.**
4. **Adaptive latency: the per-instance extra block, entered and left under measured load
   (step 8),** with a profile list of plugins that start in it as the stopgap. Not switching the
   device buffer. Recommended: yes, after the device has tried step 3 on Analog and the Sampler.
   **Decided: yes,** with the hysteresis, leaving only while the part is silent.
5. **Part taps in a recording shifted back for a delayed part; the main mix recorded as heard.**
   Recommended: yes. **Decided: yes.**
6. **One profile field for the audio cores:** `realtimeCores` as a list, `audioThreadCores`
   removed; the FANTOM-07's profile sets cores 1–3 and its session keeps the display stack on
   core 0. Recommended: yes, after one measurement with `audioThreadCores: [1, 2, 3]` and the
   display drawing. **Held, not decided:** runs on the device showed no difference idle or with
   the engine alone, but no run had the screen changing views, the load that stalled the engine
   ([problem](#problem)); that measurement comes first.
7. **The sharing bias names:** `compute.sharing` as `memory`, `balanced`, `cpu`, with `memory`
   on 1 GB devices. Recommended: yes, the thresholds to be measured. **Decided: yes.**
8. **`oscairn.ready` and warm-up blocks** as the start-up answer. Recommended: yes; the draft
   header goes to the plugin SDK with a fixture before any real plugin adopts it. **Decided:
   yes.**
9. **Fair voices between shared parts (step 9a), as a correctness fix before any split:** each
   part a share of the plugin's pool even with no CPU budget, its reserve first. Recommended:
   yes, first among the sharing work. **Decided: yes,** as a correctness fix.
10. **Sample sharing between Sampler instances:** left to the Sampler's own work (a plugin
   change), not designed here. Recommended: yes. **Decided: yes,** left to the Sampler.

## How each step is tested

- Steps 1–4: as their status sections say (built). Step 4's block is chosen through the
  environment (`KICK_FIXTURE_STALL`, or the stalling worker build for a plugin without one), not a
  parameter; `worker-failures` still names a crash, a hang and memory.
- Step 5: a worker that renders every block past its allowance is never restarted; one that stops is, after a quarter
  second (`worker-failures`, `plugin-hosts`). That its voices give way is the guard's (`load-guard`).
- Step 6: with an injected callback start and step costs, each worker's wait in a chain and in
  parallel parts; on the device, `engine.timing` before and after with the Sampler at 32 and 48
  notes: fewer silent blocks and no new `audioUnderruns`.
- Step 7: in the Linux container, the threads' allowed CPUs read from `/proc` (as for
  `audioThreadCores`); on the device, the drawing measurement repeated with the display on core 0.
- Step 8: with an injected clock and block times, entering at the threshold, staying through the
  hysteresis, leaving only when silent, and the sample-exact shift of step 3's test across an
  entry and an exit.
- Step 9a: as [fair voices](#fair-voices-between-the-parts-of-one-instance) says.
- Step 9: a session test with a fixture whose block time the test sets: the split, the part's new
  notes on the new instance while the old rings out, no gap in the mix, the refusal when memory
  does not fit, voice limits moving with the part.
- Step 10: a fixture that reports not ready for a while: its part shows loading and gets no
  notes, then plays; warm-up blocks before the first note in the worker's timing.
- Step 11: the report's fields in `control-session` and over the socket, as step 2.

## Ruled out

- **Switching the device's block size automatically:** a device reopen, a gap, and every part
  pays ([above](#against-switching-the-device-buffer-and-against-a-fixed-setting)).
- **Repeating the last block, with decay, on a miss:** a buzz at the block rate on pitched sounds.
- **A core per worker, pinned by the profile:** wastes cores as load moves between parts.
- **A smaller fixed share per plugin for long chains** (RFC 0010 step 3's note): the deadline
  rule replaces it.
- **Restarting a slow but working plugin:** loses its voices and does not make it faster.

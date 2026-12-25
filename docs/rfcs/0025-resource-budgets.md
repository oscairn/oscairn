# RFC 0025: Resource budgets: knowing before loading whether it fits

Status: in progress, 2026-12-22: steps 1–8 built, 9 to 11 in part ([status](#status));
the memory classes' design is [below](#memory-reserved-committed-and-opportunistic). Required for
every product Oscairn runs on. Builds on the
voice budget ([RFC 0018](0018-voice-budget-and-stealing.md)), device profiles
([RFC 0024](0024-device-profiles.md)), packages' resource estimates
([RFC 0006](0006-packages-and-portability.md#platform-builds-and-hardware)) and hardware
reservations ([RFC 0004](0004-hardware-services.md#select-and-reserve-before-activation)).

## Progress

Checked when built and tested; the sections below say how.

- [x] 1. Measuring: each plugin's CPU per block (at rest and per voice) and memory, recorded on the device
- [x] 2. Estimating a Performance from those measurements and the device's budget
- [x] 3. Admission: loading, switching and editing check the estimate; refuse or warn with the reason
      (loading a Performance and adding a plugin are checked and refused with the reason; a warning instead of a refusal is not offered yet)
- [x] 4. Seamless changes counted: the outgoing Performance's plugins until they ring out
- [x] 5. Estimates in packages and Sounds, checked at install and in the library
      (`control-archives`, `control-plugin-check-*`; installing warns, it does not refuse; exports do not carry estimates)
- [x] 6. Memory classes: reserved (OS, engine, shell, app reservations), committed and
      opportunistic; admission against what reservations leave ([design](#memory-reserved-committed-and-opportunistic))
      (an audition's set-aside Performance is not counted as committed yet)
- [x] 7. Plugins declare memory before activating (`oscairn.memory`), checked against measurement
      (a plugin holding more than it declared is counted at what it holds; its declaration is not yet distrusted at the next activation)
- [x] 8. Apps declare reservations in their manifests; running apps and the always-available set
      reserved; the shell admitting or refusing a launch, making room first
      (`desktop-apps`; Oscairn's apps still inside the desktop app have no manifests and keep their placeholders; first-party apps are not yet measured per profile before release)
- [ ] 9. Opportunistic memory and its eviction order: the sample file cache, recently used items,
      entries prepared further ahead; on demand and on pressure (PSI; macOS memory pressure)
      (built: instances kept warm, a next entry prepared to cut, let go on demand and on Linux PSI, then a committed one under pressure, and macOS's pressure notifications read, not exercised by a test; not: entries further ahead) (#176)
- [ ] 10. Linux: cgroups for the engine, workers and apps, locked memory, the out-of-memory order
      (built: a cgroup per worker, for the engine with `memory.min` at what it holds, per app and for the shell; locking; the
      out-of-memory order, workers of opportunistic plugins first; the image's session makes the subtrees.
      Since 2026-12-24 also zram for the apps, `memory.events` polled and a score of its own for the app in front.
      Not: an image with these built and boot-tested, nor run on a device) (#178)
- [ ] 11. Tested: memory filled, apps launched up to the floor and a committed Performance
      loaded, with no out-of-memory kill, no running app starved and a launch past the floor
      refused with the reason (QEMU at 4 GiB, then the target) (#180)
      (passed with real cgroups on Linux and in the QEMU image at 4 GiB, 2026-12-22; not yet run on the target)

## Problem

A Performance that needs more than the device has fails while it plays: the audio misses its
deadline, or memory runs out while a sampler loads. On a desktop that is an annoyance; on a
pedal or a stage keyboard it is the failure that matters most. Today nothing knows, before a
Performance loads, whether it fits. RFC 0018 handles too many notes, once playing, by stealing
voices; it does not stop a Performance whose plugins alone are too heavy, and seamless changes
([RFC 0021](0021-sounds-performances-and-library.md#seamless-switching)) now hold two
Performances' plugins at once for a few seconds.

## Outcome

Before anything loads, Oscairn estimates what it needs (CPU per audio block, memory, voices,
reserved hardware) against the device's budget, and refuses, or warns and asks, saying what does
not fit. Estimates come from measurements on the device, not from the plugin's word alone.

## Measuring

- **CPU:** the plugin hosts already time each process call (CLAP and LV2, in the engine and in
  workers: the last and the largest block's time). Kept per plugin and build, on this device: the
  time per block at rest and the added time per sounding voice, as a high percentile (not the
  mean), at the device's block size.
- **Memory:** what a plugin instance holds after activation and after loading its state (samples
  included), from the worker process's accounting where it runs isolated (RFC 0010), else from
  the plugin's declaration.
- **Unmeasured plugins** get the package's declared estimate (RFC 0006), else a conservative
  default, and are marked unmeasured until they have played.
- Measurements are the device's own, in the user data, never published (RFC 0006 keeps private
  inventories private).

## The budget

The device profile gives the ceiling: the cores reserved for audio, the block size's deadline,
memory. The budget keeps a margin (by reliability level, RFC 0027: more on `pass-through` than on
`desktop`) and counts:

- every plugin's rest cost, plus its voices at the part's note limit (RFC 0018), or its declared
  maximum;
- the graph's own work (routing, mixing, meters);
- during a seamless change, the outgoing Performance's plugins until they ring out;
- memory for every plugin and its samples, plus what a seamless change holds twice.

### The CPU model per core

Built 2026-11-13 (RFC 0045's measurements on the FANTOM-07). Before, every plugin's cost was
summed and the sum held against the budget's share of one block, as though every plugin ran on
one core one after another; and the estimates themselves were overstated three to five times
(the Sampler measured 0.29 to 0.33 of a block at rest and 0.09 a voice, against about 0.11 and
0.02 measured standalone): each sample was a single block's time bounded by the top of a power-of-two
histogram bucket, and before the rest was known every voiced sample was charged wholly to its
voices. Now:

- **The figure** (2026-11-14, measurements version 5): the plugin's own CPU time per block, the
  mean over each service tick's blocks (`statistics().cpuMicroseconds`: its worker's audio thread's
  CPU time, a shared instance's on its lead context; the wall time of `process` for a plugin in the
  engine's process), skipping a node's first 32 blocks. Before, it was one block's wall time a
  tick bounded by a bucket's top of the worker's CPU histogram, and not bounded at all for a sound
  context, which has no worker timing of its own: on the FANTOM-07 a Sampler recorded about 0.25 of
  the period at rest where its worker uses 0.012 ([RFC 0045](0045-audio-scheduling-on-small-devices.md#a-sounds-cost-not-an-instances)).
  (2026-11-13 an exact mean was tried and let a stall that sleeps while touching new memory move the
  rest. The rest is now taken only from blocks with no key held and the output silent for half a
  second, so a release tail is not rest; with it control-estimates passed 10 runs of 10 on the Mac
  and 10 of 10 in a quiet Linux container once its sleeping stall is judged one way (the rest drifted
  down past the bound in one run of ten, which a stall, counted, could not do). With other work
  loading the machine it still failed now and then in the container, once with the rest rising over
  ordinary blocks after the computing stall.) **A cost is a share of the block period** (frames / sample rate), whatever the
  plugin's lane: a worker's allowance or a block late changes when a block is missed, not what it costs.
- **Voices** are fitted from samples with voices sounding, less the rest once it is known; until
  then the whole sample is the voices' (unchanged: not taking such samples left the cost per voice
  unknown for the first seconds of playing, which other tests rely on; with the exact figure above
  the overstatement this leaves is the rest's share, not a bucket's top).
- **A shared instance** (sound contexts) is counted once, on its lead context, live and in a saved
  Performance (a node whose `engine` is another node's key counts nothing).
- **A further part of a shared instance in a Performance not open** (2026-11-16) counts what a sound
  context was measured to add: an instance holding n > 1 sounds, less its memory measured with one,
  over n - 1, the most seen (`perContext` in `measurements.json`). Until that is measured, its
  `oscairn.memory` total times 2.5: plugins under-declare (the Sampler declared 331,656 bytes a
  context where one measured 443,664, and 771,344 for one kind of sound, 2.3 times), and a part
  priced at the plugin's word alone came in up to 3.5 MB low over 8 parts. Never more than an
  instance of its own as measured, never less than the declaration (`control-multi-sampler-load`,
  with a fixture that under-declares).
- **A saved shared instance split as it opens** (#12): each further part counts its own instance
  and, beside it, what its sound adds to the first one, which holds every sound until the others
  have theirs (`control-multi-sampler-load`). It is counted for the whole Performance, though the
  second copy goes once it is open. Where that does not fit, it opens shared, as for any
  Performance too large apart.
- **An instance whose parts only ever loaded together** (2026-11-16) is measured as it held them: a
  shared instance's memory is kept with the fewest sounds it was seen holding (`sounds` in
  `measurements.json`; 1 for a plugin playing alone, which it replaces), so a Performance whose
  sampler parts always open in one instance is estimated from measurement, not guesses (on the
  unit, five Sampler parts were charged 53.6 MB guessed while their instance held 42.9 MB). Its
  further parts count nothing up to that many sounds (they are in the instance's figure), then
  `perContext` each; `perContext` is learned from an instance holding more sounds than that figure,
  at least a byte when they added nothing within a reading's noise (so its further parts count their
  declaration, not a whole instance each, as they did when the noise went the other way).
  The instance's sounds are asked of its worker once a memory reading (every 200 ticks), by its
  first node, not every tick for each part (RFC 0045's one ask per shared instance).
- **The same for an open Performance** (2026-11-16, evening): a further part of a shared instance
  that is open (`budget.estimate` without a folder, a plugin added, the memory committed beside a
  load, the room a loading plugin is given) counts as in a Performance not open (`Session::furtherPart`),
  ranked by its MIDI channel past the instance's first (the lowest, whose node counts the instance).
  Before, it took the effect-context rule, its context's declaration plus the instance's declared
  assets (the Sampler 0.9.2's 331,656 + 9,581,064): on the unit, TSO Carol Bells' four further
  Sampler parts counted 9,912,720 bytes each on top of the instance's 44,134,400 (record: `sounds` 5,
  `perContext` 0), 170.9 MB estimated where its workers held 128.4 MB. The open estimate now prices
  them at nothing (`control-multi-sampler-load`, with that record). Open question: a Performance not
  open is priced from all of the build's records merged (no declaration to pick one by: the most
  memory, the fewest sounds and the largest `perContext` of any), which on the unit's records gives
  each further part 25,141,248 bytes, one record's `perContext`; measured per sound and declaration,
  not merged, is the likely fix.
- **The test for "fits"** is per core. Plugins in workers render in parallel on the audio cores,
  all but one (`usableCores() - 1`, at least one: one is left to the system and the display); a
  part's chain renders one plugin after another within a block. A Performance fits when its total
  is at most the budget's share of every audio core (budget × cores) and its costliest chain at
  most the budget's share of one block. A seamless change holds both Performances' totals against
  the same.
- **Uncertain figures:** each figure counts the blocks it was measured from (`samples` in
  `measurements.json`, the file now version 5; versions 2 to 4's CPU figures are discarded and
  measured again, being overstated, their memory kept). A Performance that is refused by figures
  from fewer than 8,000 blocks (about 21 s at 128 frames and 48 kHz), and would fit with each of
  those at a quarter, opens, with a notice saying so; adding a plugin past the budget is refused all
  the same. So a Performance that opened unmeasured is not refused on its next load by its own first
  seconds of figures.
- **CPU refuses only past the rest** (2026-11-17): a Performance whose CPU does not fit, but whose
  plugins' measured costs at rest do (the total and the costliest chain, each plugin at its rest, or
  at its whole figure where no rest was measured or a package's estimate stands for it), opens, with
  the same notice. Its busiest figures and its voices' are estimates of a load not played yet, which
  the load guard (RFC 0045) meets by shedding voices as it comes; the guard cannot take away a
  plugin's cost at rest. A false refusal on stage costs more than voices shed. Memory keeps erring
  high and refusing: what does not fit there ends in killed workers. Found on the FANTOM-07: after
  the owner had played a while on 87a49934, `measurements.json` held the FM plugin's `cpu` at 0.339
  (0.053 to 0.069 in other copies), and Sick tines, five parts of it with
  no note limit, was refused ("needs 232%"). The uncertain rule did not apply: a refusal means the figure came from
  many blocks; it was the busiest load (a maximum) of a stretch played before, not a figure from too
  few blocks. The impossible-figure check did not apply either: 0.339 is a possible share. Whether a
  heavy passage or a spike made it is not known (that file was not kept).

Tested: control-admission (three parts at 40 % each fit on the cores where the sum refused them; a
chain of two at 40 % is refused for its 80 %; from figures of five samples it opens with a notice);
control-estimates updated for the file's version. Memory admission is as it was.

#### One sound's extreme figure (2026-11-17)

Found on the FANTOM-07 (3e022c57): ten Performances opened with "may not fit". `measurements.json`
held two Sampler 0.9.5 sounds (`#6215288`, `#6108036`) at `cpu` 0.51 and 0.50, each at 24 voices,
measured while a test stacked every piano part. A Performance not open has no declarations, so each
of its Sampler parts (no note limit) counted at the most of every Sampler declaration's figures:
51 %, five parts 255 % of ST Final's 287 %; open, its own keys estimated 0.614 in all. The figure
wore off only while an instance with that exact key played; `budget.forget` cleared it.

Now (`Session::estimate`, `measurementFor`, `costOf` in `core/control/rust/src/session/budget.rs`):

- **Its own sound where known.** A node's saved state (its folder's files, `Session::stateDigest`)
  is tied to the key its figures are kept under as it plays (`measure`, with its memory, every 200
  ticks; `states` in `measurements.json`, kept while that key's figures are). A Performance not open
  counts such a part at its own sound's figures, memory and CPU: never below what that sound was
  measured to cost. A state edited and saved since it last opened is not known until it opens again.
- **Else a typical figure.** A part whose state is not known counts its build's CPU at the median
  of its sounds' figures (`cpu`, `rest`, `voice`, `voices`, each the median of the sounds measured;
  the lower of the two middle ones), not their most; its memory stays the most (memory keeps erring
  high: a saved state declaring more than the room left is still refused before it activates).
- **An unused extreme wears off.** Each figure records the day its CPU was last sampled (`day`); a
  busiest figure not sampled for more than a week counts at half for each week since, never below
  what its voices were measured to cost (`rest + voice x voices`). It is not rewritten: playing the
  sound measures it again.
- **A plugin update keeps what was learned (2026-11-26).** Figures are kept per plugin id, version and
  build, so a newly installed version had none and counted at its package's estimate or the default,
  and an open part's further sounds at 2.5 times the declared size. `measurementFor` now falls back
  to the newest older version's records of the same plugin (merged as one version's are: memory the
  most, CPU the median), and a saved sound's `states` link to an older version's key is followed
  while the new version has no record; `budget.estimate` marks such a plugin `earlier`, `measured`
  false. The new version's own record replaces them as soon as it exists; an older version never
  borrows from a newer one. The aging and median rules are unchanged.

Tested: control-parts (`outlierSound`: the memory fixture's modes as sounds, three ordinary at 2 to
3 % and one at 51 %; a Performance of the default mode never opened here opens without the notice,
2.5 %, which it got before the change; one of the loud mode, opened once, still gets it, 51 %;
with the outlier unused four weeks it opens without, 3.2 %). control-estimates and
control-multi-sampler-load pass unchanged.

## Admission

- **Loading a Performance or a Sound, adding a plugin, importing:** checked first. Over budget:
  refused with what does not fit ("needs 140% of the audio CPU: the Strings part's reverb and
  three samplers"), or, where the profile allows, offered with a warning.
- **A seamless change that would not fit with both Performances:** offered as a cut instead
  (the old Performance stops at once), saying so, before it happens. This is the "a change that
  cannot be seamless says so first" left open in RFC 0021.
- **While playing:** voices over budget are stolen (RFC 0018); a plugin that runs over its
  measurement is noted and its estimate raised.
- **Library and packages:** a Sound or Performance shows whether it fits this device, from its
  plugins' estimates, before it is opened.

## Status

**Audit of the open steps, 2026-11-09**, each against its line in Progress, on main at 3461f86:

| Step | Built | Missing for the gate |
| --- | --- | --- |
| 5. Estimates in packages and Sounds | Measurements per plugin build on the device (step 1); `estimate` for a Performance in a folder from them | Packages carry no estimate (`Package::Build` has none) and `oscairn-plugin-check` measures nothing, so a plugin not measured here counts at the flat 2% and a memory guess (32 MiB until 2026-11-14); a Sound's folder cannot be estimated (only `performance.json` is read); installing checks nothing; library items say nothing about fitting |
| 8. App reservations in manifests | The engine's reservations and launch admission (step 6); the shell asking `launchApp` before Home, the Apps menu and `--app` open an app; the Setlist's manifest declares `memory.reserve` 60 and `max` 400, read by `AppProcesses`, which stops it past its maximum (`desktop-apps`) | The shell asks with `Profile::appMemory`'s placeholders, not the manifest; an app started by an action (`AppProcesses::start`) is not asked at all; a process that exits, is stopped or gives up keeps its reservation; nothing measures an app's peak or raises its reservation |
| 9. Opportunistic memory and eviction | Instances kept warm (order 2), a next entry prepared to cut (order 4), the committed next entry last (order 5); let go on demand (a launch, a reservation, committed growth) and on Linux PSI (`control-parts`, `control-performance-switch`) | Entries further ahead (order 3): the session prepares one entry only; macOS memory pressure is not read; the sample file cache (order 1) is the kernel's page cache by design |
| 10. Linux cgroups, locking, OOM order | A cgroup per worker under `OSCAIRN_CGROUP` with `memory.max` from its declarations and no swap, the engine in `engine/`, `mlockall` and `oom_score_adj` (engine -999, workers 300), the PSI trigger; the session raises `RLIMIT_MEMLOCK`; since 3461f86 the engine and workers run in the `oscairn-audio` cpuset partition | The image does not set `OSCAIRN_CGROUP`, and the engine's move into `oscairn-audio` (`OSCAIRN_AUDIO_CGROUP`) and into `$OSCAIRN_CGROUP/engine` would have to be one tree; apps' cgroups and scores (apps are processes now, RFC 0022 step 2); the engine's `memory.min`; +1000 for workers holding only opportunistic plugins; zram |
| 11. Tested: filled, launched to the floor | The simulated test in one process (`control-parts`, "memory classes" below) | Everything on the QEMU image at 4 GiB and on the target |

What was built after the audit is in the step paragraphs below: steps 5 and 8 (gates met), and
macOS pressure for step 9. Steps 10 and 11 were not touched on 2026-11-09: the image's wiring
needs `OSCAIRN_CGROUP` and the audio partition made one tree in `oscairn-session` and apps'
cgroups under the shell, and both need the QEMU image to check, which another change was
building in the shared `oscairn-os` volume at the time; step 11 needs that and then the target.

Built 2026-11-01 (`core/control/rust/src/session/budget.rs`; `setBudget`, `estimate`; `budget.set`,
`budget.estimate`). The app sets the engine's budget from its device profile: one audio thread's
time less the reliability level's margin (desktop 90%, instrument 75%, pass-through 60%) and 80%
of the profile's memory. Until a budget is set nothing is measured or checked, so tests and tools
never write the user's data folder.

- **Measured** (as first built; the figure and the rest's test are now as in "The CPU model per
  core" above): at each service tick, every plugin's last block as a share of the block's time
  (at most 1), per plugin build (ID, version and the digest of its files, so a rebuild without a
  new version is measured again), skipping its first 32 blocks and a tick in which it ran no block;
  memory every second, a worker's share of its process's own memory or, in the engine's
  process, what the process grew by while the plugin loaded. A worker's own memory (2026-11-16)
  is on Linux its resident memory less the file pages it held when it started, before any plugin:
  its binary and the libraries the binary links, which a locked worker holds whole and every
  worker shares (one copy in RAM). Those pages are counted once instead: the libraries are the
  engine's too, in the system's share, and the binary's loadable segments are reserved beside it
  (in the flat budget, taken off it). Counting them in each worker charged the same megabytes once
  per worker: the Rust CLAP host's 1 MB larger binary refused a 14-worker Performance on the
  FANTOM-07 that the C++ host opened, with the same private memory and PSS. Its anonymous memory,
  its shared blocks and the plugin's own file pages stay its own, so with the engine's own resident
  memory the sum is at least the engine's and its workers' PSS (Linux container, 10 workers:
  42.6 MB counted, 37.6 MB PSS on the C++ host; 44.6 and 39.6 on the Rust host). On macOS it is the physical footprint, which leaves clean code out
  already.
  Kept in `measurements.json` in the
  data folder (`{"version":6,"plugins":{...}}`; a file of version 5 or before keeps its CPU figures
  where they stand, never its memory), saved every 30 seconds when changed and when the
  session ends. One sample a tick can miss a rare spike between ticks. The figures are means, not
  high-water marks, so one stall or burst cannot set them for good:
  - A sample of a plugin in a worker is held to the CPU time the worker's audio thread used for the
    blocks around it (the largest bucket of the per-block CPU histogram of `engine.timing`, whose top
    is at most twice the time), so a block the thread was not scheduled for (a kernel stall: the
    wall time of `process` includes it) counts for no more than the work, and a block that computed
    counts in full. Wall time beyond the CPU time never counts, whether or not the engine silenced the block; a tick in which no block ran is no sample.
  - Each sample is split by the notes sounding through the plugin in that block (held, or
    sustained by the pedal; the graph counts them for every plugin that takes notes). A block counts
    **at rest** only with no note sounding for half a second (a release tail is not rest); a plugin
    that takes no notes (an effect) is all at rest. The rest is a running mean of those samples,
    each weighing its blocks over 4000 (about 10 s at 128 frames and 48 kHz), and at least 1/n
    while n is small. With notes sounding, a block updates the cost **per voice** the same way, the
    time above rest divided by the notes, taking the rest off once 100 samples at rest are known (before
    that the whole sample is the voices', an upper bound), and the most notes seen at once.
  - `cpu`, the cost with no note limit, is the busiest sustained load: the largest of a one-second
    mean of the median of the last five ticks' samples (since 2026-11-17: a spike shorter than three
    ticks, 60 ms at a device's 20 ms service, moves it not at all; one of k ticks by at most their
    blocks over 400), falling with a time constant of 60000 blocks (a few minutes at 128 frames), so
    one bad session wears off. Not sampled at all: a tick whose blocks averaged more than the block
    period (the audio missed, or the time was not the plugin's: no block on time costs more than
    itself; before, such a tick entered as a share of 1), a tick spanning more than a quarter of a
    second (the control thread held by a load, so its blocks are the load's), a node's first 32
    blocks and the first two seconds after its worker restarted.
  - A figure read from the file counts as 4 samples, so what is played now outweighs it quickly. A
    figure that is impossible (a share above 1, negative, not a number) is dropped when the file is
    read and measured again, its memory kept; a file without `"version":2`, written by the first
    estimator (a high-water mark of wall times, which kernel stalls of a worker's audio thread of 5 to 23 ms every 10 s and notes
    held during the measurement spoiled on the FANTOM-07, [RFC 0045](0045-audio-scheduling-on-small-devices.md#what-the-timing-tools-must-report)),
    is discarded whole. `budget.forget` lets go of every CPU figure at once.
  A block's time is the wall time of the plugin's `process` call on its audio thread (the worker's,
  for a plugin in one), held as above, so threads a plugin starts itself (an EQ's coefficient
  matching) are not counted, unless they slow that call; a worker's whole CPU time, every thread's, is
  reported in `session.status` but not budgeted.
- **Estimated:** the open Performance, or one in a folder from its document's plugin identities;
  a plugin never measured here counts at 2% of the audio time and a memory guess, marked
  unmeasured (the guess below, since 2026-11-14; 32 MiB before). A
  measured plugin in a part with a note limit (RFC 0018) counts at rest plus its cost per voice
  for that many notes, so the estimate is the part's worst case; with no limit, or before a
  voice was measured, it counts at its busiest block seen.
- **Admitted:** a Performance over the budget is refused, and so is a plugin that would take the
  open one over it (it is unloaded again), each saying what is needed, what is allowed and the
  three heaviest plugins. The app shows a refused Performance's reason over the screen until OK,
  whatever asked for it (the last one reopened at the start, the Library, the Setlist, a file):
  "The Performance did not open" and the engine's words (`desktop-gaps`). Beside the one playing (and any
  still ringing out), a change rings out when the two fit as one Performance does: their total within the
  budget on every audio core and each chain within one block's, the outgoing one priced by what still sounds
  (its rest and its cost per voice for the notes held or pedaled; RFC 0021, 2026-11-19; it was both totals
  within one block's budget, at full cost). Past that in CPU with the memory there, the outgoing tail fades
  out in 150 ms (`Estimate::fades`, `budget.estimate`'s `fades`). Past the memory, the change is a cut; the
  desktop says so after opening it. When a fade or a cut ended a note held, pedaled or heard in the last tenth
  of a second, `session.status`'s notices say "the last Performance's notes could not ring out" and why, so it
  is never silent.
  **Given up in steps** (issue 330, the owner's rule of 2026-11-27: the new Performance loads; the last one's
  held notes ring on, but never at the price of the new one not loading). An incoming node whose saved state an
  open instance holds as it is (opened from it, or from a state of the same bytes, and changed by nothing since)
  keeps that instance while it sounds (a silent one is taken over as before, its state compared with the file), so it counts once: the same Performance loaded again with a pedaled
  chord needs one copy in memory, not two (TSO Carol Bells at about 230 MB, twice past the FANTOM's 420 MB).
  Its effects too (issue 340, 2026-11-28): an engine offering effect contexts alone in its group, opened from that very
  file, is kept with its tail going on, sounding or silent (TSO's 11 effects behind silent parts and buses loaded anew at
  every reload until then), where it loaded afresh beside the old one ringing out (eight new effect workers
  and a second set of tails at every pedaled TSO reload, the callback near its deadline).
  A sound picked, a property set or a scene recalled since it opened counts as a change (issue 333), and a fresh load
  (`performance.load`/`library.load` with `fresh`) keeps nothing at all: every node loads anew, memory for both copies or
  the steps below as at any change.
  When the two still do not fit together, the load (`Session::estimate` with `Steps`) lets go of the outgoing
  plugins in order until the incoming one fits beside what is left: first, short of memory, those making no
  sound (silent three seconds or asleep, nothing sounding feeding them), the largest first and only as many as
  it needs, so the rest are kept warm for a return (short of CPU alone none of them goes); then those sounding,
  least missed first (an earlier
  change's tail, then the fewest notes held or pedaled through them, then the most memory), with what they
  alone keep busy; each faded out over 150 ms on a live gain of its own, from the control thread, before the
  incoming plugins load, so their instances are taken over as a cut's are and need no more memory than a cut
  did, and said in a notice. Only when it fits beside none of it does the whole go, faded the same way (the
  cut was about 1 ms from full level to digital silence on the FANTOM). A Performance is refused only when it
  does not fit by itself. `session.status`'s `ringOut` counts `kept`, `releasedSilent` and `releasedFaded` by
  plugin beside `cut`. A Performance past the memory beside the open one is not prepared
  ahead (RFC 0021): `preparePerformance` returns false, and the Setlist app says it will open
  when cued.

**Estimates in packages** (step 5, built 2026-11-09): a plugin package's build may carry
`estimate` `{cpu, memory}` ([archive format](../library-archive.md)): its busiest block's share
of the block's time and the bytes it holds, as `oscairn-plugin-check` measures it on that
platform (it now sets a budget, so the plugin is measured while it plays, and prints the line
for `oscairn-sign plugin-package --estimate <platform> <cpu> <memory-bytes>`; the figure is at
its own 256 frames and 48 kHz, not the device's block). Installing keeps it beside the build as
`estimate.json`; a plugin this device has never measured counts at it instead of the 2% and
the memory guess, still marked unmeasured, and its own measurement replaces it once it plays.

**The memory guess** (2026-11-14). A guess still counts toward admission (the owner's ruling: what
does not fit in memory ends in killed workers on stage), so it must be a good one; the flat 32 MiB
estimated a 13-plugin Performance on the FANTOM-07 at 370 MB where its measured workers were 7 to
16 MB each, and refused it. A plugin's memory before it is measured here is, in order: what it
declared through `oscairn.memory` at its last activation here (kept in `measurements.json` as
`declared`, from its own instance, an effect context's not counted), which a Performance not open
can then use (before, only an open instance's declaration counted, so Oscairn VA, which declares
its memory, was estimated at the default until it was measured); its package's `estimate`; else a
worker's floor and its build's code: 8 MiB (a fixture plugin's worker holds 8.0 to 9.1 MB
resident in the Linux container, the figure a measurement takes; the smallest workers measured on
the FANTOM-07 7 MB) plus the size of its binary (a file, or a bundle's `Contents/MacOS` and shared
objects), which a locked worker holds resident whole. A plugin whose CPU was measured but not its
memory (memory is read only from an instance playing one sound) counts the same guess, where it
counted 0. For an instance several parts share, the declaration is the whole instance's, counted
for each part: on the high side. `control-parts` checks the floor and code and the declaration.
Measurements stay private: an export carries no estimate. A Sound in a folder is estimated
from its `sound.json` as a Performance is. With a budget set, installing says, for each item
it placed, that it does not fit and why ("Set does not fit this device: it needs 95% of the
audio time where this device allows 90%; ..."), and installs it anyway, since opening refuses
it; `library.query` items carry `unfit` with the same reason, and the desktop Library's row
says "Does not fit this device". The library reads each listed item's document on every query
(a shortcut, noted in the code). `control-archives` packs a package declaring 95% and 96 MiB,
refuses one declaring 99 blocks, installs it under a 90% budget, and checks the notes, the
library's `unfit`, the estimate at the package's figures, opening refused, and nothing shown
under a 200% budget; `control-plugin-check-*` check the measurement is made and printed.

**Memory classes** (step 6, built 2026-11-01; `budget.rs`): `Budget` takes the device's
memory, the system's share (the OS, the engine's base and the shell), the floor and the margin;
`setAlwaysAvailable`, `launchApp`, `appClosed` and `memoryState` (`memory.*` in the control
protocol) keep the apps' reservations. With them the memory ceiling for opening, adding and
preparing is the committed share, as "Admission's arithmetic" says: device less the system, the
running and always-available apps' reservations (an app counted once) and the margin. Committed
in use is the open Performance, what rings out and a next entry prepared beside it, each plugin
at the larger of its declaration and its measurement. A launch is admitted when
`reserved + its reservation + max(committed, floor) + margin` fits the device; otherwise it is
refused with what is free for apps and which running apps' closing would free enough, or, when
only the committed next entry stands in the way, offered with letting it go. An always-available
app is always admitted. Changing the always-available set is checked as a launch of the apps
added. A Performance over the share names the running apps whose closing would free enough. A
next entry that fits alone but not beside the open one is prepared anyway, as opportunistic data,
when memory not reserved by a running app nor committed allows (decided; before, it was not
prepared); the change to it is still a cut. Opportunistic data is let go when a launch, a
reservation or committed growth needs its room. The only opportunistic item built is that next
entry (order 4): the sample file cache is the kernel's page cache, and recently used items and
entries further ahead are not kept loaded yet. A refused Performance no longer lets the prepared
next entry go.

The desktop app sets the classes from a profile that gives `osMemory` and `performanceMemory`:
the system's share is `osMemory` plus the app's own resident memory when it starts (the shell,
and the engine when in-process; an engine in its own process is not counted yet), the margin 5%
of memory (the RFC's illustrative figure; the margins per level are open), the always-available
apps at its own apps' figures (illustrative, not measured, until manifests, step 8). No built-in
profile gives them yet, so nothing changes on the desktop or the built-in devices. **What is
enforced:** opening, adding and preparing Performances against the committed share, and an app
launch asked through `launchApp`.

**Since 2026-12-22 (#12)** an app reserves memory only where it can run as a process of its own, at
its manifest's figure. The UI's own apps (Performance, Library, Setlist, Recordings, Settings) run
inside the UI, which says its memory itself (`memory.shell`), so they reserve nothing, always
available or not; the Groovebox is gone (#358). Before, each held a placeholder
(`Profile::appMemory`, removed):

| App | ID | Reservation |
| --- | --- | --- |
| Performance | `oscairn.performance` | 150 MiB |
| Library | `oscairn.library` | 120 MiB |
| Setlist | `oscairn.setlist` | 60 MiB |
| Groovebox | `oscairn.groovebox` | 200 MiB |
| Recordings | `oscairn.recordings` | 100 MiB |

**The shell asks:** Home's tiles, the Apps menu and `--app`
ask `launchApp` with the app's placeholder reservation before opening it, and closing one on a
device's screen (the switcher's Close, another layout) or going Home from the desktop's
Performance app tells `appClosed`. Refused, a notice over the screen gives the engine's reason,
with what closing would free; when only the prepared next setlist entry is in the way, **Let
the next song go** asks again with `dropNext` and opens the app (`desktop-gaps` tests the
asking, the notice and letting the next entry go against a session with memory classes; the
shell's own calls are not driven by a test). An app's own
window closed on the desktop keeps its state, so its reservation stays. **Bookkeeping:** apps
run inside the desktop app (RFC 0022 step 1), so a reservation is counted, not enforced or
measured; per-app limits wait for apps as processes (RFC 0022 step 2).

**Manifests** (step 8, built 2026-11-09; `AppProcesses`): an app that is a process reserves its
manifest's `memory.reserve` (the Setlist's 60 MiB), or the most it was measured using on this
device where that is more, up to its `max`. The supervisor reads each app's footprint every
100 ms and counts what it has used throughout the last 3 seconds (the least of those readings),
once it has run that long; that one figure stops it past its maximum and is what it is
measured using. A spike shorter than that is not an app's use: on macOS a window takes
hundreds of MB of graphics memory for about a second when much of it is drawn afresh
(measured 2026-11-11 on the Settings app at 900 × 640 points on a Retina display: 357 MB
showing a page, 390 to 402 MB changing to MIDI controllers, about 55 MB a second later; at
2900 × 1600, 535 MB for under a second, then 125 MB), and the shell cannot read another
process's graphics memory apart (`task_for_pid` is refused), so it waits for memory to last. A
real overage is stopped 3 seconds later than at once; on Linux the app's cgroup, when built,
stops it at its maximum at once. Past its reservation it says so on stderr and keeps the
highest such figure in `app-memory.json` in the data folder, saved when it grows by a MiB, so
its next start reserves that. Every start, whether Home, the Apps menu or an action
another app asked for, is admitted by the engine (`launchApp`) first; refused, the supervisor's
notice gives the engine's reason ("Setlist did not open: it needs 60 MiB, 34 free for apps")
and nothing starts. The reservation is let go (`appClosed`) when the app is stopped, closes its
window, gives up after repeated crashes or crashes behind; one crashing in front is started
again at once and keeps it. The engine lets it go itself when every connection of the app's
has closed and none is back within 3 s (2026-11-14): an app that died, or whose shell went,
without `memory.closed` reaching the engine no longer holds its reservation (on the FANTOM-07 a
Setlist that had died still held 60 MiB); one its host starts again at once, which asks for the
new connection before the process starts, keeps it (`control-local-stream`). The shell's own asking (Home, the Apps menu) uses the same figure,
and the always-available set takes a process app's manifest reservation at start (not its
measurement: the supervisor is made later). Oscairn's apps that still run inside the desktop
app kept `Profile::appMemory`'s placeholders until 2026-12-22 (above). `desktop-apps` runs the Setlist as a process
against a session with memory classes: refused on a 1 GiB device with the reason and nothing
reserved; admitted on 2 GiB holding exactly 60 MiB; leaking 100 MB, measured at 118 MiB and
kept in the data folder; closed, nothing reserved; started again, reserving the 118 MiB.

The Rust UI's apps host does the same since 2026-12-22 (#818, `ui/src/apps/host.rs`): the reservation, the measuring and
`app-memory.json` as above, and **Let the next song go** as a question the dial reaches, put when no other question, menu or
keyboard is over the screen. Not letting it go cancels what was asked of the app.

**Linux** (step 10 in part, 2026-11-01; Linux only, guarded): with `OSCAIRN_CGROUP` naming a
delegated cgroup v2 subtree, the engine moves itself into `engine/` at its first worker and puts
each worker in `workers/<pid>` before it loads anything: `memory.max` the worker's limit,
`memory.swap.max` 0, removed when the worker is reaped. A worker whose plugins all declare their
memory is limited to the declarations (shared bytes once, each context's own) plus half again
and 64 MiB, by the supervisor on every platform and by its cgroup on Linux, replacing RFC 0010's
flat 4 GiB; one declaring nothing keeps the policy's limit. The limit, `memory.max` included, is
checked before each activation: the worker sends the engine the plugin's new declaration in band
(as it asks for a sound asset) and the plugin activates only once the engine has answered, so a
mode change through a restart the plugin asked for is never stopped at its old limit, however
long its allocation takes. Before an activation the limit is only raised; it is lowered after
the operation (a state or snapshot load, a new effect context), and then no further than what
the worker holds at that moment plus 64 MiB, so a move to a smaller mode is not stopped for
pages its allocator has not returned yet. A new or restarted worker is held to its
declarations at once; a restart the plugin asked for into a smaller mode keeps the higher limit
until the next such operation. A declaration no worker could hold (over four times the policy's
limit, which is the worker's address space on Linux, or over 1 TiB without one, or one whose
sum overflows) is not taken as the limit: the engine answers "Plugin's memory declaration is
not credible" and the plugin is not activated. **Sounds prepared after activating** (built
2026-11-07): a native sound context costs the declared `context_bytes` (`memory.h`), so each
one prepared on a running instance adds them to its declaration until the next activation's
estimate, which covers every sound the state holds; a discarded one takes them off. The engine
raises the worker's limit for a prepare before sending it, for one sound, or for every free
context for a snapshot's sounds prepared beside (the plugin alone reads how many it holds),
then refits to the sounds made; the same credibility cap applies with them counted. Before
this, the limit stayed at what activation set, and a shared Oscairn Analog instance filling
with sounds (RFC 0021 slice 3) was stopped at its 9th. Admission: with a memory budget, the
session gives a shared instance the room the budget leaves when a part joins it (sharing a part,
a Performance or Sound whose parts join a playing or forming instance, sounds prepared beside for
the cue), as it does at activation; the budget counts the instance's first part at its
declaration and each other part at its context bytes. The CLAP host refuses a prepare whose
context bytes do not fit before calling the plugin, and a snapshot whose prepared sounds' bytes
do not, discarding them, with activation's reason ("Plugin needs 96 MiB of memory where 40 MiB
is left"); the worker plays on, and a part refused while a Performance loads gets an instance
of its own, admitted as any other. Not built: a snapshot's sounds are checked against the room
only once prepared, since only the plugin can count them. `control-worker-sound-memory` checks
it with a test build of the Basic Synth holding and declaring 16 MiB a sound, in workers: seven
sounds and a six-sound snapshot prepared where activation set the limit for one (both stopped
at 89 MB without the change), a sound and a snapshot past the room refused and the worker
alive, a plugin holding 100 MiB more per sound than it declares still stopped, eight parts
sharing one instance, and under an 80 MiB budget a part refused once its sound no longer fits
(all seven shared without the change). The Performance paths are run by the shared-parts tests
without a budget only. With `OSCAIRN_RELIABILITY`
`instrument` or `pass-through` (the app sets it from its profile; workers inherit it), the engine
and every worker call `mlockall(MCL_CURRENT | MCL_FUTURE)` at start (`MCL_FUTURE` only under
an unlimited `RLIMIT_MEMLOCK`; see "Locking") and set `oom_score_adj`:
the engine -999, a worker 300; what cannot be done (no `CAP_SYS_RESOURCE` to lower a score, too
low an `RLIMIT_MEMLOCK`) is printed, not fatal. With memory classes, the session arms a PSI
trigger ("some 100 ms in 1 s", or 2 s windows when refused) on `/proc/pressure/memory` (until
2026-12-22 the subtree's `memory.pressure`, which on an image does not hold the apps), polled at each service; each firing lets go of one more item
(`memoryPressure`). **macOS** (step 9, 2026-11-09): with memory classes, a dispatch source on
the system's warning and critical memory pressure (`DISPATCH_SOURCE_TYPE_MEMORYPRESSURE`) counts
firings on a dispatch queue, never the audio thread; the next service lets go of one item a
firing. It builds and arms, but no test fires it: `memory_pressure -S` needs root
(`kern.memorypressure_manual_trigger`: not permitted), and filling a 64 GB Mac to reach a real
warning was not done, so whether the engine receives it is unverified. 

**The rest of Linux** (step 10, 2026-12-22):
- **The engine** moves into `engine/` as it starts, not at its first worker (memory stays charged where it was first
  touched), with no swap. Once a second its `memory.min` follows its resident memory: its base and the committed memory in
  its own process. Committed memory in workers is in their cgroups, not the engine's: counting it here would protect the
  sample files the engine read by as much.
- **The out-of-memory order,** at `instrument` and above: once a second, and at the first service after a Performance
  opened, each worker holding only opportunistic plugins (kept warm, a further entry prepared, a next entry that will cut) gets
  +1000, and 300 again once one of its plugins is committed. A voice pool's workers past its first stay at 300. An app's process
  starts at 800 and what it starts inherits it; the shell stays at 0.
- **The shell** (`oscairn-ui`) moves into `shell/` as it starts and sets `memory.low` to what it reports in `memory.shell`;
  the apps' cgroups are [RFC 0022](0022-apps-and-requests.md)'s.
- **A parent's protection:** `memory.min` holds only as far as every parent's does. An app's cgroup under parents left at 0
  lost 48 of its 64 MiB to a reclaim, and none with the parents at `max`. So whoever makes the subtree sets its root's
  `memory.min` (and `memory.low`) to `max`, and the UI sets `apps/`'s.
- **The app in front** (2026-12-24): an app's group of processes goes from 800 to 600 while its window is in front, and
  back when another's or the UI is. The device's compositor says which process has the window. An app shown another way (a
  desktop's window manager) stays at 800.
- **`memory.events`** (2026-12-24): an app's `memory.high` starts at its reservation. The kernel counts its first growth past
  that as `high`; the engine reads the count of the apps' subtree once a second (`OSCAIRN_APPS_CGROUP`, or its own subtree)
  and lets one opportunistic item go when it rose. The UI then lifts that `memory.high`: left there, the kernel would
  stall the app for as long as it used what it declared as its maximum, and the stalls would read as memory pressure. So
  it is counted once a run; later growth shows as pressure (PSI) alone. An app that reserves nothing has none.
- **zram** (2026-12-24): `oscairn-session` turns on compressed swap (lz4) of half the RAM's size, only once `memory.swap.max`
  is 0 for the engine's subtree, the shell and the session's own cgroup (the compositor, the log readers). The system's few
  other processes (init, eudev) may swap. An app may swap up to its `memory.max`, and what it has there counts with its resident
  memory, against its maximum and in what it is measured to use. Its reservation is its `memory.min`, which the kernel
  does not reclaim when the system is short, so what goes to zram then is what an app holds past its reservation.
  Not yet run on an image: `os/build.sh test` has the checks (`boot-test.py`), and `session-compressed-swap` runs the session's
  part of it against a stand-in system.
- **On an image** `oscairn-session` makes two subtrees, not one, since a cpuset partition holds everything under it:
  `oscairn-audio`, the audio cores' partition, for the engine and its workers, and `oscairn` for the shell and the apps. Each
  process gets its own in `OSCAIRN_CGROUP`.

**Filled, launched to the floor** (step 11, 2026-12-22): `engine-memory-floor` (`hosts/engine/tests/memory_floor.py`) runs the
engine with a 768 MiB budget: setlist entries prepared until no more fit, apps launched that each take their whole
reservation until the next is refused with the reason, an always-available app opened past that, and a Performance of about
the floor's size loaded beside them all. With `OSCAIRN_CGROUP` a cgroup of the device's size, without swap, holds it
all and a flood of file pages; no process may be killed, and `memory.min` and the scores are read back. Without
one (macOS, an unprivileged run) the kernel's part is skipped and says so. `os/scripts/memory-floor-qemu.py` runs
it in the QEMU image at 4 GiB with five times the sizes: five apps of 320 MiB admitted, the sixth refused, nothing killed.

Checked in the `oscairn-ports-linux:local` container (Debian 13, arm64, Docker Desktop's Linux
VM, kernel 6.10, `--privileged`), not on the QEMU image or hardware: `control-plugin-failures`
finds a worker at instrument level at 300 with all its resident memory locked and the engine at
-999 and locked, and with a delegated subtree its worker's `memory.max` at the declaration plus
the margin; `control-parts` with a subtree raises `memory.high` pressure on itself and the PSI
trigger lets the prepared entry go (it fails with the polling taken out). On macOS the same
tests check the worker limit from the declaration: a plugin declaring 9 MiB and holding 200 more
is stopped at 77 MB while one holding what it declared plays on (RFC test 4; it fails with the
limit left at 4 GiB). In that container `worker-failures` fails on main as on this branch (block
timing in the VM), and others fail now and then under `-j 6` (`control-archives` on main;
`effect-contexts-workers` and `control-performance-workers` once on this branch, passing alone and
on the next run).

**Declared memory** (step 7, built 2026-11-01): `core/clap-ext/include/oscairn-clap/memory.h`.
The CLAP host asks `estimate` at every activation, after the state is loaded and before
`activate` (a load, a state load, a new effect context, a change of rate), in the engine or in a
worker. With a memory budget, the session gives each plugin the room the budget leaves beside
the others (adding to the open Performance: beside its plugins; a Performance being opened:
beside those of it loaded before, as its estimate is checked alone; a context: beside the open
ones), and a plugin declaring more is refused before it activates: "needs 13 MiB of memory where
12 MiB is left". An instance counts its shared, context and asset bytes, an effect context its
context and asset bytes. The room holds for the operation it was given for: a context keeps none
after it is made, so a restart it asks for later is not refused at the room left then, as an
instance's is not. Admission counts the larger of the declaration and the measurement, or
the declaration alone until the plugin has been measured. Measurements are kept per plugin build
and declared size (`id@version digest#bytes`), so a plugin whose modes differ (Reverb 1 at 2.2 MB, an
EQ at 1 KB a context) is not counted at the largest seen; a Performance not open, which cannot
ask its plugins, counts each part at its own sound's figures where its saved state was measured
here, else each build's memory at the most of its measured declarations and its CPU at their
median ([below](#one-sounds-extreme-figure-2026-11-17)). Without
`oscairn.memory`, an effect engine counts the shared and context bytes its effect contexts'
`resources` report and each further context its context bytes, instead of an instance each.
The first activation of a fresh instance, at its default state, is asked too; the Performance
document does not record declarations, so an unopened item still uses measurements (step 5).

`control-parts` checks a plugin measured while it plays and known to the next session, a plugin
and a Performance refused, a change that becomes a cut when both would not fit and rings out
when they would, and a Performance prepared ahead only when both would fit. `desktop-profile` checks the profile's budget figures. `kick-clap-host` checks the fixture's declaration
per state and rate, that it agrees with `current`, and a load and a state load refused before
activating; `control-parts` checks the default mode counted at its own measurement beside a big
mode's, a third plugin refused before activating, a saved state refused at loading when only
another mode's measurement made it look like it fits, effect contexts counted from their
resources, and a context made while memory was tight restarting into a bigger mode once it is
freed; `control-plugin-failures` checks the declaration and the refusal through a worker.
`control-parts` also runs the memory classes test below in small (simulated, in one process: the
fixture's memory effect declares and allocates set sizes): opportunistic memory filled with a
next entry prepared to cut and let go when an always-available app opens, every app admitted up
to the floor and the one past it refused with the reason, a committed next entry kept through
the refusal, a Performance past the share refused naming the apps to close, a committed
Performance loaded with the last ringing out, and a launch refused only for the committed next
entry offered and admitted by letting it go. `control-local-stream` checks the memory calls
through the protocol; `desktop-profile` the profile fields and their refusals.

## Memory: reserved, committed and opportunistic

Proposed 2026-11-01; steps 6 and 7 built and 8 to 10 in part ([status](#status)).

The goal: use all the memory a device has, never make an app unusable, and never run out. The
budget above is one figure, 80% of the profile's memory (`Profile::memoryBudget`), with the rest
left to whatever else runs. That wastes memory when little else runs and does not protect apps
when much does. Yamaha's hardware avoids the question with a fixed number of effect blocks, each
with its worst case provisioned. Oscairn is open-ended, so it splits memory into three classes
instead.

### The classes

- **Reserved:** the operating system, the engine's own base (its process, graph and control
  thread, without plugins), the shell, and app reservations
  ([RFC 0022](0022-apps-and-requests.md#how-it-works)) for:
  - **every running app**, in front or in the background. A sequencer left running while the
    musician edits a sound keeps its reservation, so the sound editor can never starve it;
  - **the always-available apps**, running or not: by default the Performance app
    (`oscairn.performance`) and the Library (`oscairn.library`), a setting the musician can
    change (the profile gives the default, RFC 0024). These
    always open.

  Installed apps that are not running and not in that set reserve nothing. A reservation is a
  promise, not an allocation. An always-available app that is closed has its share filled with
  opportunistic data, evicted when it opens. A running app's unused share holds only the sample
  file cache, which the kernel reclaims by itself the moment the app needs it (below).
- **Committed:** what must not go while it sounds. The open Performance (its plugins, their
  voices, decoded samples and effect contexts); the outgoing one while its tails ring out
  (step 4: until idle, usually seconds, longer while a note is held across the change, [RFC 0021](0021-sounds-performances-and-library.md#seamless-switching));
  the Performance an audition set aside
  ([RFC 0021](0021-sounds-performances-and-library.md#audition)); recording's rings and a take
  played back ([RFC 0020](0020-recording.md#step-3-status), `Recorder::committedBytes()`, counted
  since 2026-11-01); and the **prepared next entry when it fits beside the open one**. Admission checks committed memory against what the
  reservations leave.
- **Opportunistic:** everything else that fills the rest: a cache of sample files, recently used
  Performances and Sounds kept loaded, entries further ahead in the setlist, and a next entry
  that will open as a cut. Evicting it costs a slower switch, never a failure.

**Where this differs from the shape first discussed:** the prepared next entry is committed, not
opportunistic, when it fits beside the open one. Step 4 already refuses to prepare it unless both
fit, so the room it needs is inside the committed share by construction; evicting it would turn a
seamless change into a slower one for no gain. It is still evicted, last, if the estimates were
wrong and memory runs short (below). A next entry that does *not* fit beside the open one is
prepared anyway as opportunistic (decided; today it is not prepared at all), so the cut at the
cue is fast: 0.6 ms instead of 39 ms on the RFC 0021 bench.

**Decided 2026-11-01** (Jacob): reservations for running apps and an always-available set, not
for every installed app; a launch that does not fit is refused, never made room for by closing a
running app or touching committed memory; a next entry that will cut is still prepared, as
opportunistic; compressed swap (zram) for apps, never for the engine; plugins declare memory in an
extension of their own (`oscairn.memory`), not in effect contexts' `resources`; a launch refused
only because of the committed next entry offers to let that entry go; the Performance app's ID is
`oscairn.performance`. The margins per
reliability level are still open.

### Admission's arithmetic

```
reserved        = OS + engine base + shell
                  + reservations of the running apps and the always-available apps
committed share = device memory − reserved − margin
floor           = the profile's memory for Performances (performanceMemory, RFC 0024)
```

The committed share moves as apps start and stop; the floor does not.

- **The margin** keeps the kernel off its low watermark and covers measurement error: a share of
  device memory by reliability level (RFC 0027), as the CPU margin is. Its values are open, to be
  set from measurements on real hardware.
- **Open a Performance:** it alone must fit the committed share (as step 3, with a new ceiling).
  When it fits the floor but not the share, the reason names the running apps that hold the
  difference ("close the sound editor to free 250 MiB").
- **Seamless change, prepare the next entry ahead:** the open one, what still rings out and the
  next must fit together (as step 4). Otherwise the next is prepared as opportunistic, if free
  memory allows, and the change is a cut, said first.
- **Launch an app** that is not always-available: admitted only if, after evicting
  opportunistic data,

  ```
  reserved + its reservation + max(committed in use, floor) + margin ≤ device memory
  ```

  Otherwise the shell refuses the launch with the reason and what closing would free. It never
  closes a running app or touches committed memory to make room. So any Performance up to the
  floor always opens, whatever runs, and every running app keeps its reservation. When the
  launch is refused only because of the prepared next entry, the shell offers to let that entry
  go: the app then opens, and the next change loads at the cue, slower but still seamless.
- **Change the always-available set:** checked as a launch of the apps added.
- **The profile** is refused when the OS, the always-available apps' declared reservations and
  the floor do not fit its memory.
- **Opportunistic data** may fill everything not committed or in use, up to the margin: the
  reservations of always-available apps that are closed included. In the unused part of a
  running app's reservation it is only the sample file cache, which the kernel reclaims at once.

**Worked example** (figures illustrative, not measured): a device with 4 GiB (4,096 MiB).

| | MiB |
| --- | --- |
| Operating system (`osMemory`) | 600 |
| Engine base and shell | 250 |
| Always-available: the Performance app 150, the Library 120 | 270 |
| **Reserved at start** | **1,120** |
| Margin (5%; the real figure is open) | 205 |
| **Committed share at start** (4,096 − 1,120 − 205) | **2,771** |
| Floor for Performances (`performanceMemory`) | 2,000 |
| Performance A, playing: a 600 MiB piano and a 250 MiB string sampler, two synths, three Reverb 2 contexts at 14.5 MB each, delays, eight workers | 1,050 |
| Performance B, the next entry, prepared ahead | 900 |
| A and B together, against 2,771 | 1,950: fits, so B is prepared and committed |

Memory in use is then 600 + 250 + 1,950, plus what the two apps use, say 100: 2,900 MiB. The
1,196 MiB left, less the margin, is 991 MiB of opportunistic data.

The musician launches apps. Each is checked as reserved + its reservation + max(1,950, 2,000) +
205 ≤ 4,096, evicting opportunistic data as needed:

| Launch | Check | Result | Committed share after |
| --- | --- | --- | --- |
| Setlist, 60 | 1,120 + 60 + 2,000 + 205 = 3,385 | opens | 2,711 |
| Groovebox, 200 | 1,180 + 200 + 2,000 + 205 = 3,585 | opens | 2,511 |
| Sound editor, 250 | 1,380 + 250 + 2,000 + 205 = 3,835 | opens | 2,261 |
| A third-party app, 400 | 1,630 + 400 + 2,000 + 205 = 4,235 | refused: "needs 400 MiB, 261 free for apps; close the Groovebox (200) or the sound editor (250)" | 2,261 |

With every running app using its whole reservation, the total is 600 + 250 + 270 + 60 + 200 +
250 + 1,950 = 3,580 MiB, 311 below the margin. Nothing was killed and nothing committed went.
The Groovebox, in the background, still has its 200 MiB while the sound editor works.

A third entry C of 1,500 MiB fits alone (1,500 ≤ 2,261) but not beside A (2,550): it is
prepared as opportunistic, if the free memory allows it, and its change is a cut, as today.
An entry of 2,600 MiB does not fit the share while those apps run: it is refused when opened,
saying that closing the Groovebox and the sound editor would free enough (2,711). With only the
always-available apps running it would open (2,600 ≤ 2,771).

### The order of eviction

When an app launches, a committed load needs room, or memory runs short, the engine frees
opportunistic data, least likely needed first:

1. **The sample file cache.** Kept in the kernel's page cache (files read, not copied into the
   heap), so the kernel reclaims it by itself and nothing has to ask.
2. **Recently used Performances and Sounds** kept loaded, least recently used first. This is the
   roadmap's "keeping plugins loaded". Proposed 2026-11-05 as plugin instances kept warm once
   the outgoing Performance has rung out, out of the graph, for the next change to take over
   ([RFC 0021](0021-sounds-performances-and-library.md#free-instances-across-a-change-and-instances-kept-warm)):
   counted as opportunistic, let go least recently used first when a load or a launch needs the
   room, and first of all on memory pressure. A change that cuts for want of room keeps none. A
   seamless change keeps the outgoing Performance's free instances rather than taking them over
   while they fit the room this class leaves once the change has happened, the incoming
   Performance counted at its estimate (RFC 0021's middle rule; since 2026-11-13 such a kept
   instance is still taken over before a new one is loaded, [RFC 0045](0045-audio-scheduling-on-small-devices.md#resident-instances-the-agreed-resident-engines)).
   With memory classes they are bounded by this room alone; the 32-instance bound applies only
   without them. Before a Performance is read at the cue, the instances kept warm of plugins it
   does not use go, the largest first (least recently used until issue 9), until its new instances
   (its estimate less what it may take over) fit beside what is committed;
   those it may take over stay until after the change. A worker let go ends on a thread of its
   own, so the control thread does not wait for its process to exit (2026-11-13: 11 ms for one
   fixture worker on the control thread before, 0.13 ms after, `control-performance-switch-workers`).
3. **Setlist entries prepared beyond the next one**, furthest ahead first.
4. **A next entry prepared only as opportunistic** (it will cut anyway).
5. Only under pressure, when the estimates were wrong: **the committed next entry.** The Setlist
   shows it as no longer ready and prepares it again when room returns.

Never evicted: the open Performance, tails still ringing, and an audition's set-aside
Performance. These are committed and admission made room for them. A tail is not cut to make
room.

Launching an app does not wait on the kernel. The shell asks the engine to admit the app's
reservation before it starts the app (a proposed control API call). The engine checks the launch
(above), frees whole opportunistic items until the room is there, and answers yes, or no with the
reason, which the shell shows. Freeing a prepared Performance destroys its
plugins, or stops their worker processes, on the control thread; that is not timed here.
Instances kept warm in workers are stopped on a thread of their own (above).

### Apps kept in memory (issue 360)

A running app is let go to make room only when nothing keeps it. Two things keep one: the app's
own **reservation**, made while it does work that must not stop (a reason the engine shows:
`playing`, `recording`), which it ends or which ends with the app; and the **player's lock**, set
and cleared from the switcher. Both count as committed memory (an app's reservation already does);
the always-available apps stay as ever. A device profile's `compute.reservedAppMemory` caps what
apps' own reservations may hold in all; a reservation past it is refused with the reason. The
player's override lets a kept app go all the same (`memory.letGo` with `force`).

At a Performance switch that does not fit beside the outgoing one, the order is (the owner,
2026-11-29): the outgoing Performance's silent plugins first (the first stage of the steps of
[#330](https://github.com/oscairn/oscairn/issues/330)); then unreserved, unlocked apps, the
the least recently used first (by when each was last in front, which the shell says with
`apps.front`, or started), only
as many as the room needs; then the steps that cut sounding notes, held notes last. A reserved or
locked app never goes. If the incoming Performance cannot fit even with the outgoing one gone
because kept apps hold the memory, the switch is refused, naming them, and the old Performance
stays (2026-11-28: the one exception to "the new Performance always loads"). The whole sequence is
planned first, memory and CPU, so a switch refused for the CPU or for the kept apps lets nothing
go. An app let go is asked to save (`app.save`, 2 seconds), then its host to close it (3 seconds)
and, if it has not ended, to kill it (2 more), all in the background: the switch does not wait
and admits as if the app were gone. What keeps that safe is the device's real memory: with an
app still ending and the system's available memory known, a load that would take it below the
`available` floor waits for that alone, at most 7 seconds, and the notice says so.

### Locking

At `instrument` and above (RFC 0027 already asks for locked memory), the engine and every worker
call `mlockall(MCL_CURRENT | MCL_FUTURE)` at start. Each allocation is then resident and
faulted in when made, during preparation off the audio thread, never during a block. Code pages
stay resident too, so a sampler or a reverb never takes a page fault from disk while playing.

- Everything an Oscairn process allocates is locked, opportunistic data included. That is
  deliberate: opportunistic data is evicted by freeing it, never by paging. That is why the
  engine evicts it before the kernel needs to.
- `MCL_FUTURE` is set only when `RLIMIT_MEMLOCK` is unlimited. Under a finite limit it does
  not fail at `mlockall`; every later mapping past the limit fails, so a plugin load or a
  recorder ring would throw `std::bad_alloc` instead of printing a warning. With a finite
  limit the process locks what it has and reports "future memory not locked: RLIMIT_MEMLOCK
  is N".
- Thread stacks (2026-11-14). Locked, a thread's stack is resident whole from its start, so
  each thread class has its size: a thread made without a size of its own (the audio threads
  among them: the device callback's, the graph's helpers', each worker's; JUCE's, libcurl's and
  plugins' own threads) gets 512 KiB (`threadStack`), what macOS gives a secondary thread, which
  that code runs with there; the deepest stack seen on any thread under the test suite (an
  `LD_PRELOAD` probe reading each stack's resident pages at the thread's exit, nothing locked)
  was 96 KiB, on the engine's and workers' threads 16 KiB. Oscairn's own threads off the audio
  path (each worker's supervisor in the engine, one per worker process, and the releaser of
  instances let go) are `ServiceThread`s: as one starts it unlocks and gives back its stack
  below its frame, so it costs the pages it touches (12 KiB in `control-memory-lock`) and faults
  in as it grows. Measured in the Linux container (an engine and five workers on the null device,
  one Performance and two instances kept warm): the engine 60 to 62 MB PSS before, 47 to 49 after;
  each fixture worker 0.5 MB less. `control-memory-lock` checks that no page fault reaches the
  thread rendering or a worker's audio thread across 2,000 blocks with notes, a held note struck
  again among them, counted from the first block.
- Thread stacks in Rust (2026-12-25, #912). Rust gives a thread 2 MiB unless it is told otherwise and never asks for the
  process's default, so after the port the FANTOM-07's engine held 13 live stacks of 2 MiB, each using 6 to 27 KiB, and
  the workers' supervisors no longer let go of theirs. Now `process::unlock_stack` does what `ServiceThread` did, on the
  supervisors, the log readers, the library extractor and the control socket's two threads. The threads that carry notes
  (MIDI in and out, a device's panel and keys) stay locked at 512 KiB, and so do the two that look for devices. A thread that becomes real-time locks
  256 KiB of its stack itself, in case glibc handed it an ended thread's that was let go. Jobs that end (an install, an
  export) keep Rust's 2 MiB while they run.
- Ended threads' stacks (2026-12-25, #912): glibc keeps up to 40 MiB of them for the next thread and gives their pages back
  with `MADV_DONTNEED`, which the kernel refuses for locked memory. The FANTOM-07's engine held about 33 MiB so.
  The engine is started with `GLIBC_TUNABLES=glibc.pthread.stack_cache_size=0`, and its workers inherit it.
- Locked is not yet written (2026-11-14). Locking maps a shared page (a worker's block, its
  doorbell) on a read, clean, and the first write to it faults to mark it dirty where the CPU does
  not track dirty pages itself (ARMv8.0, the FANTOM-07's Cortex-A53, has no hardware dirty bits).
  In the Linux container, counted from the first block, the workers' audio threads took 31 faults
  and the thread rendering 1 or 2: in the first blocks, and two the first time a held note was
  struck again on an instrument two parts share (the pages then first written, the ring-out
  channels by what the synth writes then; not traced to the address). Both sides now write every page of the block and the doorbell once
  as they map them (an atomic add of 0, keeping what is there): 2 left. Those were the vDSO's clock
  page, which cannot be locked and is mapped at the process's first clock read, in a worker its
  audio thread's first wait; `applyMemoryPolicy` now reads the clock at the start: 0. A worker's
  faults are counted from its audio thread's start, not its creation.
- What the engine's memory is made of (2026-11-14, the Linux container: the engine on the null
  device, five workers, one Performance and two instances kept warm; PSS about 41 MB). Anonymous:
  one glibc arena (132 KiB), seven 512 KiB stacks locked (the device callback's and the three graph
  helpers' audio threads, and three others, JUCE's timer and MIDI-out threads expected among them,
  not each identified) and nine service
  threads' stacks unlocked, 4 MB resident in all; the main heap 8 to 10 MB; the workers' shared
  blocks 3.3 MB (shared with them). File-backed: the engine's own binary 7.8 MB, libstdc++ 2.5,
  libc 1.7, ALSA 1.1, and libcurl's TLS, crypto and network libraries (libcrypto 4.6, GnuTLS 2.1,
  p11-kit 1.8, libunistring 1.7, Kerberos and the rest): about 15.7 MB locked for package downloads
  on the control thread, which no audio thread calls. Now unlocked after `mlockall` (by name, as
  the process maps them); the kernel may reclaim them and they fault back when a download needs
  them: the engine's Locked went from 40.5 to 25.2 MB, its resident memory unchanged until memory is
  short. The library extractor's and the control socket's watcher threads are `ServiceThread`s too.
  `control-memory-lock` maps a crypto library before the lock and checks it is not locked.
- glibc's allocator arenas: each is a 64 MiB reservation with no memory behind it until used
  (the seven on the FANTOM-07 cost no resident memory), but what other threads freed stays in its
  arena, locked. At `instrument` and above a process has at most two (`M_ARENA_MAX`); the audio
  threads do not allocate, so the control threads share them.
- glibc's heap (2026-12-25, #912). Since 2.43 (the bundle has 2.44) glibc grows each heap to the next 2 MiB on AArch64,
  for huge pages that Oscairn turns off: locked, up to 2 MiB unused in each of a process's two heaps (an effect's worker: 855 KiB
  used of 2,240). `glibc.malloc.hugetlb=0`, in the same variable, ends that. And glibc raises the size from which a block is
  mapped apart with each large block freed, so later ones went into the heap: 21 of the engine's 60 MiB were holes, which
  a locked process cannot give back. `apply_memory_policy` now fixes that size at 128 KiB, glibc's own first value.
- Locking does not keep memory out of the kernel's CMA reserve (2026-12-25, #912, read on the FANTOM-07, Linux 4.19). Locked
  anonymous pages are movable, and 18.9 MB of them were in the reserve. The kernel takes a movable page from the reserve only
  once no other movable page is free (`__rmqueue`), while a kernel allocation can never use it. So the memory outside runs
  out first, and at each out-of-memory kill the reserve still had about 180 MB free. Unlocking more would not
  change that order; using less memory does help, since what is saved is nearly all outside the reserve. Linux 5.8
  and later take from the reserve once it holds half of what is free (not tried here).
- The sample file cache is page cache, not mapped by a locked process, so it stays reclaimable.
- The image raises `RLIMIT_MEMLOCK` to unlimited for the engine and workers: `oscairn-session`
  sets it before starting the app, and they inherit it (RFC 0028). Desktop Linux usually
  has a small default, and the `desktop` level does not lock.
- A future streaming sampler (RFC 0008 step 3) locks its stream buffers and leaves the rest of a
  library in the page cache, opportunistic.

### Linux

The image uses BusyBox init (os/README.md), not systemd, so the session (`oscairn-session`)
creates one cgroup v2 subtree, delegates it to the engine, and the engine manages it:

| Cgroup | Settings |
| --- | --- |
| `engine` | `memory.min` = engine base + committed, so the kernel never reclaims it; no swap (`memory.swap.max` 0) |
| `workers/<plugin>` | `memory.max` from the plugin's estimate plus a margin, replacing RFC 0010's flat 4 GiB; no swap |
| `apps/<app>` | `memory.min` = its reservation while it runs; `memory.high` = the same until it is first passed; `memory.max` = its declared maximum, or 512 MiB (its reservation, where more) when it declares none; `pids.max` = 256; swap to zram allowed, up to that maximum |
| `shell` | `memory.low` = its share |

(On an image, two subtrees: the audio cores' partition for the first two, another for the rest; see [Status](#status).)

- **Out-of-memory order** (`oom_score_adj`): if it ever comes to the kernel's killer, the order
  matches the eviction order. First workers that hold only opportunistic plugins (+1000: a
  slower switch), then background apps, the app in front, workers of committed plugins (RFC 0010
  restarts them), the shell (the watchdog restarts it, sound goes on), and the engine last
  (-999, not -1000). The engine stays killable in case it is the leak; the watchdog then
  restarts it (RFC 0027).
- **Pressure:** the engine sets PSI triggers on the system's memory pressure (for example
  "some 100 ms in 1 s") and polls `memory.events` for `high`. Either evicts one more
  opportunistic item. They catch an app growing past its reservation into free memory.
- **Apps run in-process today** (RFC 0022 step 1: the Library, Setlist and Groovebox are inside
  the desktop app). Until they are separate processes (RFC 0022 step 2), their reservations
  are counted but not enforced per app.
- **Compressed swap (zram) for apps only** (decided): an app's cold pages may be compressed, so a
  background app costs less than its reservation in practice. Admission still counts every
  reservation in full, since the ratio is not known. The engine and workers never swap: their
  cgroups allow none, and their memory is locked anyway.
- **Overcommit stays heuristic.** Strict overcommit (`vm.overcommit_memory=2`) would count
  address space that workers reserve far beyond what they use: RFC 0010 step 6 saw 1.1 GB
  reserved with 6 MB resident. Locking gives committed memory the same guarantee: it is touched
  when allocated.

### macOS and the desktop

- On the desktop, the computer's other programs are the operating system's share. There are no
  app reservations beyond Oscairn's own apps, and the committed share stays a fraction of
  physical memory, as today.
- macOS lets an unprivileged process set no memory limit of its own (RFC 0010 step 6: `RLIMIT_AS`
  and `RLIMIT_DATA` are refused), so worker limits stay the supervisor's (RFC 0010).
- macOS compresses and swaps instead of killing, so running short means slowness, not an
  out-of-memory kill. The engine evicts opportunistic data on the system's memory pressure
  notifications (`DISPATCH_SOURCE_TYPE_MEMORYPRESSURE`, warning and critical) and fills it only
  up to the memory the system reports as available. Not checked here: whether the engine sees
  these notifications as a background process.
- No locking at the `desktop` level. `mlock` on macOS is limited by the system's wired-memory
  limits, and `mlockall` is reported missing (both not checked). Oscairn on a Mac is
  `desktop`, so this costs nothing the level promised.

### Declarations

**Apps** declare memory in their manifest (RFC 0022, read at install): `reserve`, what the app
needs to open and do its job, and `max`, beyond which it is closed. As with plugins, the device
measures each app's peak. An app that goes past its reservation is noted, and its reservation
raised to the measurement at the next start. First-party apps are measured on each profile
before release.

**Plugins** declare what they will allocate before they allocate it. Measurement (step 1)
learns a plugin's memory only after it has loaded. That is too late on a device near its limit:
one Reverb 2 context takes 14.5 MB when prepared, and the figure depends on the sample rate and
mode. A new draft extension in `core/clap-ext`, `oscairn.memory`, beside
`oscairn.effect-contexts`:

```c
static const char OSCAIRN_EXT_MEMORY[] = "oscairn.memory/draft";
typedef struct oscairn_memory {
    uint64_t shared_bytes;  /* once per instance: tables, engine-wide buffers */
    uint64_t context_bytes; /* each context; the instance itself is one */
    uint64_t asset_bytes;   /* decoded assets (samples) for the current state */
} oscairn_memory_t;
typedef struct oscairn_plugin_memory {
    /* Main thread, after init and state load, before activate: what activating at this
     * rate and maximum block size would allocate. No allocation of that size. */
    bool (CLAP_ABI *estimate)(const clap_plugin_t*, double sample_rate,
                              uint32_t max_frames, oscairn_memory_t*);
    /* Main thread, after activate: what it holds now. */
    bool (CLAP_ABI *current)(const clap_plugin_t*, oscairn_memory_t*);
} oscairn_plugin_memory_t;
```

- **Why its own extension:** samplers and synths need it as much as effects do. The
  effect-contexts `resources` call (`shared_bytes`, `context_bytes`, capacity, prepared, tail)
  reports only after preparing and only for effects. It stays as it is, for capacity and tails.
  An engine offering both reports the same bytes through both.
- **Used at preparation:** the host creates the instance, loads its state, asks `estimate`, and
  activates only if the result fits. A plugin that does not fit is refused before its large
  allocation, not after. For a new effect context on a playing engine, the cost is
  `context_bytes`. The sst-effects fork can report this once its buffers are sized by sample
  rate and mode (work in progress elsewhere, not checked here).
- **Checked against measurement:** admission uses the larger of the declaration and the
  measurement (step 1 and "Ruled out" below). A plugin that holds more than it declared is noted,
  and its declaration is no longer trusted on this device.
- **Unopened items** (the library's "fits this device", step 5) cannot ask the plugin, so they use
  measurements and package estimates as now.

### Interactions

- **Seamless changes:** two Performances at once are committed, open and ringing, until the old
  one is idle. At the cue, the prepared next one becomes the open one, and preparing the entry
  after it waits until the room is there: in practice, until the old one has rung out, unless
  free memory allows it as opportunistic. The peak stays two committed Performances.
- **The voice budget (RFC 0018)** is CPU. A plugin allocates its voices when it activates, so
  memory does not grow with notes, and stealing frees none. A part's note limit lowers memory
  only where a plugin sizes its voice pool from it, which no plugin reports today. Memory is not
  checked at note-on.
- **Worker limits (RFC 0010):** a worker's limit becomes its plugins' estimate plus a margin,
  not 4 GiB. On Linux it is also the worker cgroup's `memory.max`. A worker over its limit is
  failed as today, and its measurement raised. Workers holding opportunistic plugins are the
  first the kernel would kill.
- **Effect contexts (RFC 0007):** a context reused across a change (RFC 0021 slice 1) costs
  `context_bytes`, not a new instance. Admission counts the context alone, from its declaration
  or, without one, from its effect contexts' `resources` (built, step 7).
- **Samplers (RFC 0008, 0009, 0013):** decoded samples are committed while their Performance is
  open. The Legacy Sampler's 256 MiB budget per instance (RFC 0008) stays as a bound of its own. Audio
  shared between a Legacy Sampler's contexts is counted once, in `shared_bytes`.

### What the musician sees

- **The next entry cannot be prepared beside the open one:** the Setlist shows it as "opens with
  a cut", with the reason ("needs 1,500 MiB beside the 1,050 playing; 2,411 allowed"). Today
  it says only that the entry will open when cued. It is still prepared as opportunistic when there is room.
- **A prepared entry was evicted:** its ready mark goes. Going to it loads it at the cue (39 ms on
  the bench), and it is still seamless if it fits beside the open one.
- **A Performance that does not fit at all:** refused, as now.
- **An always-available app** always opens, and a running app is never closed or starved to make
  room for another.
- **A launch that does not fit** is refused, with the reason and what closing would free ("needs
  400 MiB, 261 free for apps; close the Groovebox (200) or the sound editor (250)").
- **An app past its declared maximum** is closed by its cgroup, and the shell says "Groovebox used
  too much memory and was closed". Sound goes on.

### Tests that would prove it

On the QEMU image at 4 GiB, then on each product's hardware:

1. **Fill, then claim:** fill every free byte with opportunistic data (recent Performances, extra
   prepared entries, a fixture plugin that allocates a set size), then launch fixture apps that
   allocate their whole reservation until the next would pass the floor, and open a committed
   Performance at the committed share. Pass: no out-of-memory kill (`memory.events` `oom_kill` 0
   in every cgroup, nothing in the kernel log), every admitted launch opens, the one past the
   floor is refused with the reason, the always-available apps open, no missed audio block,
   eviction in the stated order.
2. **A background app not starved:** a fixture sequencer app in the background allocates up to
   its reservation while the app in front allocates up to its own. Pass: the sequencer's
   allocations all succeed and its cgroup shows no `high` or `oom` events. With zram on, the
   engine's and workers' swap use (`VmSwap`) stays 0.
3. **Seamless at the limit:** A and B that fit together: B stays prepared through test 1's
   claims, and the change rings out. A and C that do not: C is prepared as opportunistic, it is
   evicted first, and the change is a cut, said first.
4. **A wrong declaration:** a plugin declaring 10 MB and allocating 200 MB. Its worker is failed
   at its limit, its measurement raised, and nothing else is killed or evicted beyond
   opportunistic data.
5. **An app past its reservation** into free memory: PSI or `memory.high` evicts opportunistic
   data before any kill. Past its maximum, only that app is closed.
6. **Locking:** the engine's and workers' locked memory (`VmLck`) equals their resident memory,
   and no major page fault occurs in them while the page cache is flooded (a large file read in a
   loop) during playback.
7. **Declarations:** activating Reverb 2 at 96 kHz where only the 48 kHz figure fits is refused
   before it allocates (the process grows by less than the context), and `estimate` agrees with
   `current` after activation within a stated tolerance.
8. **macOS:** a simulated memory pressure warning evicts opportunistic data (`memory_pressure
   -S -l warn`; whether this reaches the engine is not checked).

## Open questions

- How shared accelerators and DSP backends (RFC 0004) count against the budget.
- Whether a Performance may opt into "load what fits" (parts beyond the budget left off) for
  rehearsal.
- How long measurements stay valid across plugin and Oscairn updates.
- Memory: the margin per reliability level, to be set from measurements on real hardware.

## Ruled out

- **Trusting declared estimates alone:** plugins do not know the device, and some would claim less.
- **Silently degrading quality to fit** (fewer voices, lower oversampling) without the user's
  choice (RFC 0006: resource or quality reductions need an explicit policy).
- **A fixed number of effect blocks, each with its worst case provisioned** (Yamaha's way):
  Oscairn is open-ended, and the worst case of every possible plugin would leave little memory.
- **Paging committed memory, or relying on swap for it:** a page fault from storage in an audio
  block misses its deadline.
- **Cutting a ringing tail to make room:** tails are committed; admission made room for them.

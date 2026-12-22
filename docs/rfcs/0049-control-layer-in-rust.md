# RFC 0049: The control layer in Rust

Status: accepted by the owner on 2026-12-06; he decided all of its questions on 2026-12-04 and 2026-12-06
([Decided](#decided)). Step 2 (files, readers and signing) is built together with RFC 0050's package format. Tracker: #23 (stage 4, with stage 3 folded in as
step 1).

## Progress

Checked when built and tested; the sections below say how.

- [x] 1. Graph planning in Rust (#23 stage 3: the rest of `graph.cpp`)
- [ ] 2. Files, readers and signing in Rust
- [ ] 3. Transcript recorder, replay harness, and the C++ tests moved onto it (no port)
- [ ] 4. The Session core in Rust, grown behind `OSCAIRN_CONTROL` and made the default

  Inventory before the flip (2026-12-17, after the integration of the Rust json_protocol, recorder, host plumbing,
  LocalServer, audition and Performance, and plugins and input branches):
  - `OSCAIRN_CONTROL` picks only what `control-replay` replays. No host runs the Rust `Session`: `hosts/engine`,
    `hosts/audio`, `hosts/common` and the DAW plugin core call the C++ (about 48 `Session` calls, 4 host callbacks,
    `LocalServer` and `LocalClient`). The crate builds a staticlib, cross builds included, but nothing links it.
  - Not answered in Rust (-32601): `parts.level`, `pan`, `solo`, `name`, `input`, `midiOut`, `addLane`,
    `removeLane`, `lane`, `meters`, `fromSound`, `loadSound`, `saveSound` and `useVersion`; `wires.connect`,
    `disconnect`, `mix`, `zones` and `meters`; `instruments.share`. All but `parts.useVersion`, `wires.connect`
    and `instruments.share` are sent by the UI.
  - Answered in part: `notes.controller` with `input`, `transport.set` with `clockOutputs` (-32601); `engine.timing`
    (zeros); `audition.start` of a Sound or with `versions` (refused); `performance.import` of parts with splits,
    buses, sends, MIDI out, a Sound, LV2 plugins, shared engines or audio inputs (refused); exports of waveform
    content; `properties.*` (none: CLAP has no properties).
  - Answered without a transcript: `apps.*` and `engine.attach`/`release` (need a socket with descriptors),
    `memory.reserve` for a running app, and the successful `budget.estimate` and `record.storage` (machine numbers).
    Every other method has a transcript, and all 50 transcripts replay 0-diff through the Rust.
  - `LocalServer`: no per-app rate limit (`overBudget`); the load window exists but no load calls it.
  - `process()` and `service()`: no shared instances (`OSCAIRN_SHARING=memory`); no OS memory-pressure trigger. (Audio
    inputs, external events, MIDI clock in and out, MIDI outputs and the held-key ledger came with slice 2.)
  - Plugins in workers came with slice 2b. Still without: answers to a worker's asset requests (the Rust `Session` gives
    plugins no asset resolver yet), `engine.timing`'s load guard figures (the Rust graph keeps no note costs) and its
    last open's times, and an instance kept warm's idle time.
  - The engine host on rust (slice 2): no session setup from a device profile (budget, memory classes, repositories,
    capture policy), no preinstalled packages, no Mackie surfaces.
  - Tests: about 140 ctest entries still drive only the C++ `Session`.

  Slices left, one PR each, each with its transcripts 0-diff:
  1. A C seam over the Rust `Session` and `LocalServer` (the calls above), and `oscairn-engine` built with
     `OSCAIRN_CONTROL=rust` on desktop and device, still defaulting to cpp.
  2. `process()` and `service()` complete: audio inputs, external events, MIDI clock, MIDI outputs, the held-key
     ledger, then `notes.controller`'s `input` and `transport.set`'s `clockOutputs`.
     Done (#23): the Rust `SessionAudio::process_with`, `tests/transcripts/process_io.txt` 0-diff against the C++, and
     `AudioEngine` built on the Rust `Session` (`hosts/engine/RustSession.h`) for the device, MIDI, keyboard, panel and
     lamps, with `engine-midi-rust`.
  2b. Plugins in worker processes, as the C++ `Session` runs them: the placement policy (per plugin, `chain` groups,
     the pool's hosts, own hosts) and each document's placement groups at its loads, workers started ahead of an open,
     the load guard, restarts and a worker given up (`session.status` `failures` and `workers`, and an open that reads
     again when a worker failed during it), and `engine.timing` with the callback's and each worker's times.
     Done (#23): `plugin::Plugin` (an instance here or a `WorkerPlugin`, the Rust worker host's face), the graph's
     worker calls (start and finish, groups, rest, deadlines), and `engine-timing` and `engine-worker-given-up` on rust.
  3. Parts and lanes: the nine `parts.*` mix, input and lane methods, `parts.meters` and `wires.meters`.
  4. Wires: `wires.connect`, `disconnect`, `mix` and `zones`, and splits, sends and static faders in scenes,
     controls, controller input and undo.
  5. Sounds: `parts.saveSound`, `loadSound`, `fromSound` and `useVersion`, then the audition of a Sound and of
     versions.
  6. `performance.import` whole: splits, buses, sends, MIDI out, Sounds, LV2, shared engines, audio inputs.
  7. Shared instances (`instruments.share`, `OSCAIRN_SHARING`) and the memory-pressure trigger.
  8. `LocalServer`: the per-app rate limit, the load window wired into loads, `engine.timing`'s load guard figures and last open, and socket
     transcripts for `apps.*` and `engine.*`.
  9. The C++-only tests moved onto transcripts or the harness.
  10. The DAW plugin core in Rust, the FANTOM timing gate, and the flip.
- [ ] 5. The C++ control layer deleted; its behavior kept as recorded vectors

## Problem

`core/control` is the last large C++ layer between the Rust engine core and CLAP host below it and
the Rust UI above it: 26,186 lines of C++ (`src`, `include`) and 22,374 lines of tests
(`tests`, 71 files, 108 ctest entries), not counting `third_party` (SQLite, the sheredom JSON
parser, miniz and Monocypher). #23 asks for it in Rust, one toolchain and less code, with Rust
parts calling each other directly and C seams only as temporary staging.

The hard part is not the language. `Session` is one class implementing `Control` (236 virtual functions in `control.h`) spread over
`session.cpp`, `performance.cpp`, `parts.cpp`, `budget.cpp`, `undo.cpp`, `versions.cpp` and
`packages.cpp`, and 89 of the 164 learnings in `.trail/learnings` touch `core/control`: held notes
at a Performance switch (#330, #331, #340), admission priced per core, `measure()` never throwing
out of `service()`, the quiet worker back-off, `keptBy` counting the undo history. A port that
loses one of those is a regression on stage. The plan below is built around proving the Rust
does what the C++ does before it replaces it, as the engine core and the CLAP host were.

## What is there

### Sections of `core/control`

| Section | Files | Lines |
| --- | --- | --- |
| Session core: nodes, parameters, parts, wires, scenes, macros, undo, Performance load, save and switch, audition | `session.cpp`, `performance.cpp`, `parts.cpp`, `undo.cpp`, `audition.cpp`, `session.h`, `control.h`, `parts.h` | 10,807 |
| Protocol: JSON-RPC adapter, local socket server and client, transport, `RemoteControl` | `json_rpc.cpp`, `local_socket.cpp`, `local_transport.*`, `remote_control.cpp`, their headers, `JsonInput.h`, `PropertyWire.h`, `CurveJson.h` | 6,347 |
| Files and readers: item types, packages and archives, library and its index, setlists, layout, repository index, signing | `package.cpp`, `libraries.cpp`, `repository.cpp`, `item_types.cpp`, `setlist.cpp`, `signing.cpp`, `layout.cpp`, `library.cpp`, their headers | 3,887 |
| Controls: physical controls, controller input and mapping, control surfaces (Mackie, knob feedback), pads | `physical_controls.cpp`, `controller_input.cpp`, `controller_mapping.cpp`, `control_surface.cpp`, `pads.cpp`, their headers | 2,080 |
| Packages, versions and trust: installs, repositories, preinstalled sets, version moves | `packages.cpp`, `preinstall.cpp`, `versions.cpp`, `trust.cpp` | 1,784 |
| Budget and admission: estimates, measurements, apps memory, residents | `budget.cpp`, `busiest_load.h` | 1,281 |

Three libraries are built: `oscairn_control` (everything but the protocol, with SQLite, miniz and
Monocypher compiled in), `oscairn_control_json` (`JsonRpc`) and `oscairn_control_socket`
(`LocalServer`, `LocalClient`, `RemoteControl`).

Only `ControllerMapping`, `MackieControl`, `KnobFeedback`, `ControllerInput` and the file readers
are classes of their own. Budget, undo, versions, packages, physical controls and the rest are
`Session` members in separate files (`budget.cpp` alone defines 46 `Session::` functions). That is
why the Session core cannot be split across languages section by section without seams through
the middle of one class (see step 4).

### Below it

`oscairn_control` links `oscairn_engine`: the C++ `Graph` (`core/engine/src/graph.cpp`, 1,288
lines, which calls the Rust engine core through `engine_core.h`), sound contexts, the transport,
the recorder, MIDI input and harmony. Through the graph it reaches every plugin host through
`PluginHost` (`core/plugin-host/include/oscairn/plugin_host.h`, 92 virtual functions): the Rust
CLAP host behind a C++ face (`kick_clap.cpp`, since #467), the C++ `WorkerHost` (#23 stage 2), the
LV2 host and `PreparedInstrument` (#23 stage 9).

### Above it: who calls it

- **The engine shell** (#23 stage 7): `hosts/audio` (`AudioEngine` owns the `Session`; 15 files
  include control headers), `hosts/engine` (the `oscairn-engine` executable and its `Pump`),
  `hosts/common` (`SessionSetup`, `Profile`, `AppManifest`) and `devices/roland-fantom0`
  (the panel reader and `InputKeys`, through `physical_controls.h` and `control_surface.h`).
  A rough count of the `Session` calls they make is about 50 distinct methods (a grep, not an
  exact list; step 4's first PR makes the exact one).
- **The Rust UI**, out of process, over JSON-RPC on the local socket (`ui/src/client.rs`). It shares
  no code with `core/control`, only the protocol (`docs/developing/host/control-protocol.md`, about 330 distinct dotted
  names in `json_rpc.cpp`, methods and notifications). If the responses are equal the UI cannot tell.
- **The desktop supervisor**: `hosts/process/EngineProcess.cpp` uses `LocalClient` to probe and
  lease the engine's socket.
- **The DAW plugin**: `hosts/plugin-core` (474 lines) owns a `Session` in process (RFC 0047). It is
  C++ only because `Session` is (learning "DAW plugin core: C++ over Session").
- **Tools**: `tools/oscairn-sign` (signing), `tools/graph-bench`.
- **Tests elsewhere**: six `core/engine/tests`, `core/lv2-host/tests`, the FANTOM-0 panel tests,
  `hosts/plugin-core/tests`, `hosts/plugin-clap/tests`, `hosts/engine/tests`.
- **`RemoteControl`** (1,858 lines with its header), a `Control` over the socket, was the JUCE
  app's client. Since the JUCE screens were deleted (#285) its only users are
  `local_socket.cpp` and one case in `controller_input.cpp`. It is not ported (step 3).

## How earlier stages proved equality

- **The engine core** (learnings "The engine thread's core moves to Rust", "The graph's audio
  plane moves", "The graph's block moves"): the C++ was moved verbatim into a reference
  (`audio_cpp.cpp`, `run_cpp.cpp`) selected by a build option (`OSCAIRN_ENGINE_CORE`); differential
  tests (`engine-audio-diff`, `engine-run-diff`) feed both the same random plans and blocks and
  compare bit for bit after every call; one-token mutations of the Rust must all be caught; then
  the reference goes.
- **#23 stage 1, the CLAP host** (#467): before the C++ host was deleted, what it does with the
  test fixtures was recorded as vectors per platform (`core/clap-host/tests/vectors/<target>.vectors`
  for Darwin-arm64, Linux-x86_64 and Linux-aarch64, the Linux ones by a one-off CI job on
  ubuntu-24.04 and ubuntu-24.04-arm). The vectors keep the old behavior as a regression baseline
  after the old code is gone. Each implementation ran in its own process, because a CLAP binary's
  entry is initialized once per process, and a recording plugin hashing every byte it is given
  found differences the ordinary fixtures hid (learning "Comparing the Rust CLAP host...").
- **#23 stage 5, devices off JUCE** (#282): no bit equality was possible; a spike measured cpal
  against JUCE on the FANTOM-0 (callback sizes, jitter, xruns, allocation), and the owner played
  it before the switch counted.

This plan uses all three: bit-for-bit differential where the input can be made deterministic,
vectors kept after deletion, and measurement plus a keyboard check where only timing tells.

## The steps

Each step ports a whole connected section, is merged on its own, and leaves main working. C seams
appear only where a ported section is still called from, or still calls, C++ that a later step
removes; each step lists its seams and the step that deletes them.

### Step 1: graph planning (#23 stage 3), first

What is left of `graph.cpp` after the engine core stages: staging edits (add, share, replace,
remove, connect, disconnect, taps, harmonies), their validation, the plan compiler
(`Graph::compile`, lines 712 to 1048), commit, replacement with ring-out and fades, the parameter
queue, live gains, the beat and the plugin callback table. It moves into `core/engine/rust`, next
to the core it plans for.

Why first: `Session` owns the `Graph` and calls it everywhere. A Rust `Session` over a C++ graph
would need a seam over `graph.h` (659 lines of API) that step 5 would throw away. Ported first, the
graph is Rust when the Session core arrives and is called directly.

Seams: `graph.h` stays as a thin C++ face over `rust_graph_*`, as `kick_clap.cpp` is over the Rust
host, so the C++ `Session` and the C++ tests keep compiling unchanged. Deleted in step 5. The plugin
callback table (`oscairn_plugins`) stays; it is how the Rust core already calls C++ hosts, and it
shrinks as #23 stages 2 and 9 port them.

Differential: as the engine core stages. A reference keeps the C++ (`graph_cpp.cpp`, the old code
moved, its arithmetic and fp-contract unchanged) behind the existing `OSCAIRN_ENGINE_CORE` choice.
A new `engine-graph-diff` applies the same random edit sequences to both (including failed commits,
which must leave audio unchanged and staging intact, replacements mid ring-out and edits during
fades), compares the compiled plan (`describe()`, `mappings()`) after every commit and the rendered
blocks bit for bit, and is checked by one-token mutations of the Rust. The control tests run
unchanged over the face. Then the reference is deleted and vectors are recorded for the CI
targets (Darwin-arm64, Linux-x86_64, Linux-aarch64, and Windows-x86_64 now that it has a CI job).

Open boundary: the rest of `core/engine`'s C++ that only the graph and `Session` use (transport,
recorder, sound contexts, MIDI input, harmony, WAV file; about 1,900 lines) goes with step 1 or
step 4 by who calls it. The step's first PR names the split.

Size: 3 to 4 PRs.

### Step 2: files, readers and signing

The sections that read and write files and keep no `Session` state: item types, packages and
archives (read and write), the library listing and its index, setlist and layout files, the
repository index, signing and trust checks, the preinstalled list. About 3,900 lines plus the file
halves of `packages.cpp`, `versions.cpp` and `preinstall.cpp`. Readers of untrusted files were
already decided as Rust (learning "Rust for the UI path and readers", 2026-11-14); a Rust
`readPackage` there used 2 to 3 times less memory and refused five malformed archives the C++
accepted and only failed on at extraction.

`tools/oscairn-sign` becomes a Rust binary over the same crate.

The library index moves here too, still in SQLite, now through `rusqlite` with its bundled
feature; the vendored `core/control/third_party/sqlite` leaves the repo in this step (see
"Replacements").

Seams: the C++ `Session` calls the Rust readers through a narrow C seam (paths and JSON text in,
JSON text or an error out). Deleted in step 4, when the Rust `Session` calls the crate directly.

Differential: a corpus replay. Every fixture the tests build, every archive on
packages.oscairn.org, a generated set of malformed archives and files, and a fuzz corpus are read
by both; each gives a canonical dump of what it read, or its error, and the files it writes. Equal
byte for byte. The one allowed difference is the Rust refusing at read time an input the C++
accepted and failed on later; each such case is listed in its PR. Ed25519 signatures are
deterministic, so the same key over the same bytes must give the same signature, and every
signature on the live repository must verify.

Size: 5 to 7 PRs.

### Step 3: the transcript recorder and the replay harness (no port)

Everything the Session core's port is checked against, built and proven against the C++ first.

1. **Recorder.** The C++ `JsonRpc` writes a transcript when `OSCAIRN_TRANSCRIPT` names a file:
   every request, response and notification in order, with the control ticks and audio blocks
   between them, the data folder's starting contents and the Performance and library fixtures used.
2. **Determinism.** `core/control/src` reads a clock in about 30 places (`steady_clock`,
   `system_clock`) and iterates `unordered_map`/`unordered_set` in about 10; the C++ gets an
   injectable clock, and any output that depends on hash order is found and made ordered. This is
   the only C++ behavior change in the plan, and it is checked by the existing tests.
3. **Harness.** `oscairn-replay` drives one implementation in process: messages through the
   JSON-RPC handler, `service()` and `process()` where the transcript marks them, a virtual clock,
   the load guard off where audio is compared (learning "control-source failed on a slow
   machine"). One process per implementation, for the CLAP once-per-process rule. It compares:
   responses and notifications as parsed JSON, with a short list of masked fields (measured CPU,
   times, process IDs, temporary paths); error codes and messages exactly, since the UI shows them;
   the files left in the data folder, byte for byte; and a hash of every audio block when no
   worker is in the transcript.
4. **Transcript sources.** The protocol tests (`json_rpc`, `local_socket`, `control_flow`); the
   Session tests as they move (below); sessions recorded on a desktop and on the FANTOM playing
   real Performances, switching, editing and installing; and generated walks over
   `docs/developing/host/control-protocol.schema.json` for coverage.
5. **The tests move onto it** while the C++ is still the implementation, so each moved test is
   green against the C++ before it is asked of the Rust (see "How the tests move").
6. **`RemoteControl` is deleted** (no caller outside tests); its test cases go with it.

Size: 4 to 6 PRs.

### Step 4: the Session core, grown behind `OSCAIRN_CONTROL`

The Session core, the protocol, budget and admission, controls, packages and versions: what
`Session` is, plus `JsonRpc`, `LocalServer` and `LocalClient`. It cannot be split across languages
without seams through the middle of one class, so it is one step, built on main in sections behind
a build option `OSCAIRN_CONTROL=cpp|rust` (default `cpp`), the way the engine core grew behind
`OSCAIRN_ENGINE_CORE`. Each PR adds a section and the transcripts and moved tests covering it must
pass in the `rust` build. Methods not yet ported answer "method not found" in the `rust` build
only. Nothing changes for a user until the flip.

Sections, in order:

1. Skeleton: `Session` over the Rust graph, `process()`, the transport, the control tick, nodes and
   parameters, gestures, the change sequence and notifications; the JSON-RPC dispatcher and the
   local transport (framing, private socket files, two clients, backpressure, the load window).
2. Parts, wires, mix, zones, scenes, macros, undo and redo.
3. Performance load, save, reload, switch and audition (`performance.cpp`, 3,562 lines): slots,
   retiring, fades, held notes, stand-ins. The hardest section; the switch learnings are its
   checklist.
4. Budget, admission, measurements, apps memory and residents.
5. Physical controls, controller input and mapping, control surfaces, pads and lamps.
6. Library, packages, repositories, versions and moves, trust, over step 2's crate.
7. Recording and capture.

The flip: `OSCAIRN_CONTROL` defaults to `rust` when the whole transcript corpus and every moved test
pass on macOS arm64, Linux x86_64, Linux aarch64 and Windows x86_64; the FANTOM device bundle builds;
the timing below holds on the FANTOM; and the owner has played it.

Seams while the `rust` build exists: the engine shell (C++ until #23 stage 7) calls the Rust
`Session` through a C seam of about 50 calls. There is no C seam over `PluginHost` to the worker
host: step 4 starts after #23 stage 2 has landed it in Rust (decided). The C++ LV2 host and
`PreparedInstrument` stay behind the existing plugin callback table until #23 stage 9. The DAW plugin core is ported to Rust in this step (474
lines; its reason to be C++ goes away) rather than given a seam.

Size: 10 to 14 PRs for the sections, 2 to 3 for the flip, the shell seam and the DAW core.

### Step 5: delete the C++

`core/control/src` and `include`, the `graph.h` face, `oscairn_control_json` and
`oscairn_control_socket`, the step 2 seam, the `OSCAIRN_CONTROL` option and the cpp CI jobs go.
Before deletion the C++'s outputs for the transcript corpus are recorded per platform and kept as
vectors, as #467 kept the CLAP host's. `third_party` leaves with whatever no longer uses it.

Size: 1 to 2 PRs.

Total: about 25 to 36 PRs.

## Order against the rest of #23

- Steps 1 to 3 depend on nothing else and go first, beside #23 stage 2 (decided).
- Step 4 starts only after #23 stage 2 (the worker host in Rust, being ported now) has landed
  (decided). Otherwise the Rust `Session` would reach `WorkerHost` through `PluginHost`'s 92 virtual
  functions, the largest seam in the plan and the one `Session` uses most (service, measure, sound
  contexts, restarts).
- #23 stage 7 (the engine shell, about 5,700 lines) right after the flip removes the shell seam;
  folding it into step 4 is the alternative.
- #23 stage 10 (C++ tests of Rust code through C seams) gets the `core/engine/tests` that use
  `Session` in step 4.

## How the tests move

22,374 lines in 71 files, by what they drive:

| Group | Lines | Where it goes |
| --- | --- | --- |
| Protocol: `json_rpc`, `local_socket`, `local_transport`, `control_flow`, `value_reports` | 2,050 | Transcripts (step 3); transport cases (framing, permissions, Windows endpoints, two clients, backpressure) become Rust tests in step 4.1; `RemoteControl` cases dropped with it |
| Files and readers: `package`, `archives`, `signing`, `item_types`, `setlists`, `libraries`, `library_scale`, `extractors`, `sample_packs`, `import`, `installed_types`, `preinstalled_list`, `pack_holder`, `install_memory`, `sounds`, `sound_presets`, `sound_management`, `setlist_change` | 4,126 | Reader checks become Rust tests in step 2 over the same fixtures; checks made through `Session` become transcripts in step 3. `library_scale`'s gate (50,000 items, a search within 50 ms) stays a gate |
| Session, parts and controls: `parts`, `shared_parts`, `session`, `undo`, `edit_steps`, `pads`, `control_surface`, `physical_controls`, `controller_input`, `layout_check`, `capture`, `recording`, `control_source` | 8,255 | Transcripts in step 3; checks on samples (`control_source`, `recording`, `capture`) become Rust tests on the harness with audio |
| Performance and switching: `performance_switch`, `performance_switch_stress`, `performance`, `scene_save`, `apps_kept` | 2,992 | Transcripts for the outcomes; the live-thread sample checks of `performance_switch` and the random worker kills of the stress test run live on the harness, asserted, not compared |
| Budget: `estimates`, `admission`, `shared_costs`, `measured_costs`, `growing_synth`, `multi_sampler_load`, `chain_placement`, `group_guard` | 1,178 | Transcripts with fixed measurements files |
| Versions: `version_moves`, `moves_review`, `plugin_check`, `plugin_check_content`, `installed_play` | 1,561 | Transcripts; `plugin_check`'s render comparison becomes a harness test with audio |
| Workers and timing: `worker_timing`, `worker_deadline`, `worker_count`, `worker_prestart`, `measure_lost_worker`, `memory_lock`, `service_cost`, `worker_sound_memory`, `reload_recovery`, `refused_state`, `refused_state_restart`, `plugin_failures`, `hostile_notes`, `tick_signal`, `worker_bench` | 2,210 | These test the worker host through `Session` and need real time: they move with #23 stage 2; `service_cost` and `worker_bench` become harness modes used for the timing check; `tick_signal` tests `plugin_host` and moves with it |

`control_fixture.cpp` is a CLAP plugin used as a fixture; plugins stay C++, so it stays. The
Windows shim `tests/win32/unistd.h` goes with the C++ tests. A test is dropped only when what it
checks is gone (`RemoteControl`); each drop is named in its PR.

## Replacements for the third-party C

- **JSON (sheredom):** the JSON-RPC envelope reads requests with its own small parser
  (`core/control/rust/src/json.rs`), not `serde_json` (decided in step 4's first PR, #566). It
  accepts exactly what `jsonPreflight` and sheredom's strict parser accept, keeps every member of
  an object in order so a key given twice is seen and refused, and keeps a number's text, so an ID
  is echoed as written. `serde_json`'s `Value` keeps only the last of two keys and rewrites numbers.
  The owner's rules of 2026-12-11 hold in both layers: a key twice anywhere in a request, and an ID
  that is not a string or an integer in signed 64 bits (`-0` included), are Invalid Requests. A fuzz differential
  sends both layers hostile messages. Files the control layer reads may still use `serde_json`.
  The writer must give the C++'s
  bytes: keys in the C++'s order, and numbers as `std::to_chars` writes them, which is not what
  `serde_json` does (`to_chars` writes 1.0 as `1` and 1e21 as `1e+21`), and `%.6g` where the C++
  uses it (`measurements.json`, `estimate.json`). A small number writer, checked by the step 2
  corpus.
- **SQLite stays (decided), through `rusqlite` with its `bundled` feature**, which builds SQLite
  inside the crate, so the vendored `core/control/third_party/sqlite` leaves the repo (step 2).
  It holds `index.sqlite`, the library item index: the `items` table (path, kind, modified, ID,
  name, description, tags, color, revision, hash, origin, fields) over Performances, sounds and
  the asset types, rebuilt from the files when damaged or out of date. Today a rescan reads it and
  search runs over the items in memory; the Library app's search, tags and filters may query it
  directly later, FTS5 included (whether the bundled build has FTS5 on is checked when the crate is
  vendored). `library_scale` stays the gate: a rescan with nothing changed reads no file, a search
  answers within 50 ms, a damaged index is rebuilt. The schema and `user_version` stay as they are,
  so the C++ and the Rust read each other's index during the port.
- **miniz:** the `zip` crate with `miniz_oxide` (pure Rust deflate).
- **Monocypher (Ed25519):** `ed25519-dalek`. Signatures must be byte-identical and keys must read
  from the files that exist.
- New crates are vendored into the core workspace and built offline like the rest, with their
  licenses checked against AGPL-3.0-or-later.

## Real-time and threading rules

These are the C++ rules (README "Threads and failures"), written down for the Rust:

- **Audio thread** (`process()`, block times, `panicInput`, clock and MIDI out): no allocation, no
  locks, no system calls, no panics. Checked by the existing allocation guard; Rust allocations
  bypass `operator new`, so it counts `malloc` (learning from the CLAP host comparison). Clippy
  denies `unwrap`, `expect`, indexing and `panic!` in audio-thread modules. Telemetry stays
  per-field atomics, as now.
- **Control thread**: one owner. `Session` is `Send`, not `Sync`. It is the CLAP main thread for
  in-process plugins, which bind to the first thread that controls them. The release profile is
  `panic = "abort"`, so a panic on the control thread ends the engine and its audio: the control
  crate gets the same lints, and every failure is a `Result` that becomes the same JSON-RPC error
  as today. Nothing a tick asks a worker may escape `service()` (learning "switch stress: hosts
  connection lost").
- **Job threads** (installs, repository lists, version moves): own their data, report through
  channels read at the tick, never touch `Session`.
- **The load window**: a request may lend the control lock to the transport's helper so safe
  requests are served during a load. Kept as is, as an explicit type in the transport; its cases
  become two-client transcripts.
- CI's ThreadSanitizer job keeps covering the mixed C++ and Rust build while one exists.

## Builds

- **FANTOM (aarch64 Buildroot):** the core Rust workspace already cross-builds for it (engine core,
  CLAP host). The control crate joins that workspace. Every step that changes the engine builds the
  device bundle before merging, at the optimization level the device uses (learning: `-O2` against
  `-O3` once made the same C++ 2.4 times slower), and the Linux-aarch64 CI runner replays the
  vectors.
- **Windows (MSVC):** the Rust CLAP host already compiles for `x86_64-pc-windows-msvc`. The control
  library's Windows exclusions in `core/control/CMakeLists.txt` (`OSCAIRN_POSIX_HOST`, the
  `DISABLED` list with causes) carry over: each moved test passes on Windows or keeps its stated
  cause. The Windows lessons in learning "Windows: the control library and local transport"
  (socket files and `symlink_status`, backslashes in JSON, file owners under an elevated session)
  are test cases, not notes.

## Timing

Not bit-comparable, so measured on the FANTOM with the tools that exist (or a harness mode where none does), C++ against Rust on the
same unit and build level. The flip waits if the Rust is worse by more than 10 percent on any of:

- the control tick at rest (`service_cost`),
- Performance open and switch time, and time to the first note after a switch,
- library rescan and search at 50,000 items (`library_scale`),
- the engine's resident memory and binary size.

## On-disk formats

The port changes no format. Every file the control layer writes is compared byte for byte by
steps 2 to 4: `performance.json` (version 13), `sound.json`, `setlist.json`, `library.json` and
`library.sig`, `repository.json` and `repository.sig`, `repositories.json`, `packages.json`,
`plugin.json`, `trust.json`, `user.json`, `move.json`, `take.json`, `estimate.json`,
`measurements.json`, `preinstalled.json`, `.revocations.json`, `last.json`, the archives.
Pre-release formats may break, but a break goes in its own PR before or after a step, never inside
one, so the differential stays clean.

Where a break is proposed or would be tempting:

- `index.sqlite` keeps its schema through the port. It is rebuilt from the files, so a later
  schema change (an FTS5 table, say) costs one rescan, not data.
- Signed files cannot change their bytes without re-signing what packages.oscairn.org publishes;
  the reader must keep verifying the live repository.
- `measurements.json` is rebuilt by measuring, so a format change there costs measurements, not
  sounds.

## Risks and what could make a step slip

- **A moving target.** `Session` is the most edited code in the repo (#493 is open on it now).
  Feature work on the control layer slows down until the switch (decided; see
  [Feature work until the switch](#feature-work-until-the-switch)). From step 3 on, every change to
  the C++ control layer brings its transcript, and during step 4 the same change lands in the Rust
  in the same PR or before the flip.
- **Partial failure.** What is left after a failed load, a refused Performance or a worker lost
  mid-switch is the hardest behavior to match and the most visible on stage. The C++ throws and
  catches across many layers; the Rust must leave the same state.
- **Ordering.** `std::sort` is not stable and Rust's `sort` is; `unordered_map` order is not
  `HashMap` order. Any output that depends on either differs until found (step 3 looks for them).
- **Numbers.** `to_chars` against Rust formatting, `%.6g`, and where clang fused multiply-adds
  (the engine core needed `f64::mul_add` in exactly those places).
- **Time.** Fades, deadlines, the quiet back-off and the busiest figure depend on real time; only the
  virtual clock makes them replayable, and the live tests must not be turned into flaky ones
  (learnings on CI load and lost blocks).
- **Seams that stay longer than planned**: the shell seam if stage 7 waits. Step 4 slips if #23
  stage 2 does, since it waits for it.
- **Effort**: step 4's sections are about 18,000 lines of C++ to rewrite. Porting effort is not
  counted as a cost here, but it sets the calendar.
- **Device**: binary size and memory on the FANTOM with new crates; the offline vendored build.

## Decided

Owner, 2026-12-06: the engine shell (hosts/audio, hosts/common) is ported right after the switch, not inside step 4; error codes and which call fails must match, the message wording may differ (replays compare codes); the FANTOM gate before the Rust control layer becomes the default is equal within run-to-run noise on every measure and zero lost blocks. Step 2's package reader is written directly for RFC 0050's multi-part format (old .olib files stop installing), not ported from the old C++ reader.


The owner, 2026-12-04 (#23):

1. **The worker host first.** #23 stage 2 (being ported now) lands before step 4: no temporary C
   seam over `PluginHost`. Graph planning (step 1), files and readers (step 2) and the replay
   harness (step 3) may go first meanwhile.
2. **On main behind the build option.** The Rust control layer grows on main behind
   `OSCAIRN_CONTROL`, C++ the default until the switch.
3. **Feature work slows down until the switch** (below).
4. **SQLite stays**, through `rusqlite` with its bundled feature; the vendored
   `core/control/third_party/sqlite` leaves the repo.

### Feature work until the switch

Until `OSCAIRN_CONTROL` defaults to `rust`, big changes to the control layer wait. Big means any
of:

- a new JSON-RPC method or notification, or a change to what an existing one takes or answers;
- a change to an on-disk format the control layer writes (above);
- new `Session` state or a new section of behavior (a new kind of part, wire, assignment, job or
  admission rule), or a change to Performance load, save or switch beyond a fix;
- a change spanning several sections, or more than a few hundred lines of control-layer C++.

Fixes still land: bugs, crashes, regressions, stage faults, and test or CI repairs, with the
transcript that shows the fix, ported to the Rust in the same PR or before the switch. Small
changes that are not fixes (a message's text, a default value) land the same way. A change the
owner wants anyway lands with its transcript and its Rust half together.

## Open questions

1. The engine shell (#23 stage 7) right after the flip, or inside step 4?
2. Error messages: must the Rust match the C++'s text exactly (proposed, since the UI shows them)?
3. The 10 percent timing bound on the FANTOM: right figure?

## Ruled out

- **Porting the protocol first** (JSON-RPC and transport over a C seam into the C++ `Session`): the
  seam would be the whole `Control` interface, about 330 methods, thrown away at the end.
- **Porting `Session` section by section with each section's C++ deleted as it goes**: budget,
  undo, versions and the rest are members of one class; each cut needs a seam both ways through
  its state.
- **A C++ face over the Rust `Session` so the C++ tests run unchanged**: the whole `Control`
  interface again as throwaway seam. The tests move to transcripts first instead, proven against the C++.
- **Porting `RemoteControl`**: nothing but tests uses it.

# Control and session

The control layer ([RFC 0003](../../docs/rfcs/0003-control-api.md),
[RFC 0049](../../docs/rfcs/0049-control-layer-in-rust.md)): the `oscairn-control` crate in `rust/`, which opens no audio or
MIDI device of its own. It replaced a C++ library of the same behavior, deleted in RFC 0049 step 5; comments that name a
`.cpp` file mean that one, in the repository's history.

`Session` owns a graph, transport, bounded UI note queue and transport telemetry. A host constructs and connects its graph,
takes its audio half (`Session::take_audio`) and renders configured input/output channels with `SessionAudio::process_with`
(or the stereo `process`). The caller supplies buffers, block-relative CLAP events and, when following MIDI clock, absolute
sample timestamps for clock messages from the preceding interval. It owns the device, timestamp conversion, block splitting
and mono-output adaptation (`hosts/audio/rust`).

`Session` exposes node-name lookup, parameter metadata/values/text, graph editing, gestures, change history, transport
commands/status, host status, prepared sounds, state export, preset enumeration, typed patch properties and UI notes;
`JsonRpc` serves them to clients. Physical MIDI bypasses the control interface. Node IDs and parameter IDs are numeric; an
optional unique UI-facing name finds a node, and unnamed nodes use numeric IDs.

## Threads and failures

- Construct, configure, control, service and drop on one main/control thread. Graph operations stage
  add/remove/connect/disconnect/map/unmap edits; commit publishes the plan. Failed commits leave audio unchanged and retain staging for correction.
- One audio thread renders. It does not read the control thread's node map or call
  a wall clock. Scratch and event storage are allocated before rendering.
- UI notes use a single-producer/single-consumer queue. Each block drains a bounded
  snapshot, followed by direct input events. Both are ordered by sample time in the graph;
  UI notes precede direct input at equal timestamps. UI velocities are plain 0..1 values,
  without an intermediate MIDI 7-bit conversion.
- Invalid control addresses/values are refused with an error. Tempo accepts 1..1000 BPM.
  Parameter values follow the plugin host's range clamping and stepped-value conversion.
  Accepted consecutive values coalesce until `service()`; refused plugin enqueues are
  retained and retried. Gesture boundaries preserve ordering and their final values.
- UI note overflow is refused and counted. On the next block the
  queued burst is discarded and graph-input destinations are panicked and their note ledgers cleared.
  This emergency release can affect other sources sharing those destinations. The graph tracks route ownership and handles normal disconnects separately;
  device-output failure policy remains a host responsibility.
- `transport_state()` is last-rendered-block telemetry; its fields are individually atomic,
  not a coherent transaction. The host publishes device names, rate, buffer size and
  callback load; `session_status()` also sums plugin deadline misses.

## Validation

`rust/tests/` holds the tests, one program a subject, most of them carried over from the C++ library's: `control-rust` runs them,
`control-rust-timing` those timed against the clock alone on the machine, and `control-rust-in-workers`, `-in-hosts` and
`-in-chain` a set of them with every plugin in a worker process. `session.rs` renders a graph through the Session and
through the engine core's own graph and transport and compares the samples; `common/mod.rs` counts allocations in the audio half.
CI's rust-sanitizer jobs run them under ThreadSanitizer and AddressSanitizer (`OSCAIRN_RUST_SANITIZER`).

`JsonRpc` is a transport-independent JSON-RPC adapter for the controls and graph edits, with batches, subscriptions and
explicit backpressure errors. Its [wire contract and schema](../../docs/control-protocol.md) describe the implemented
subset. JSON is never parsed on the audio thread.

Transcripts are what holds the protocol to its recorded behavior. With `OSCAIRN_TRANSCRIPT` set, `JsonRpc` writes what
its clients send and get; `oscairn-replay-rust` drives the control layer from a transcript's requests and
host lines (session, startup node, render, poll, environment, repeat), and `tests/replay.py` compares responses
and notifications as parsed JSON, error codes but not messages, fixture paths and clock-taken values
normalized. `control-replay` replays `tests/transcripts/` twice, the second run against the first
with audio hashes; `control-replay-self-test` checks what the comparison catches. A change to what
the protocol answers brings its transcript: write the requests, then `replay.py bless` fills in the
answers, and the diff is what to review.

`control-replay-rust` also holds the answers to `tests/vectors/answers.txt`, the error messages and hashes a transcript leaves
out, recorded from the C++ library (`replay.py record`, then `record --merge` on each other system); `control-replay-socket`
does the same with each client on a connection of its own to the server (`--socket`), and `control-envelope-fuzz` sends
20,000 random messages, held to `envelope_fuzz.txt.xz`. A new transcript needs its answers recorded.

`local_transport.rs` and `local_socket.rs` are the local transport: private endpoints, framing, client and per-tick limits,
backpressure, the apps relay, `LocalServer` and `LocalClient`. Their tests cover framing, slow peers, notifications,
reconnects and killing a controller process while audio continues. Pathname-listener tests require socket-binding
permission; CI requires them. `oscairn-engine` owns device I/O and serves the socket; see [host
instructions](../../hosts/README.md). Graph staging is shared across clients.

## Plugin data

`state.save` writes one plugin snapshot to a new directory on the engine's
filesystem. For pooled instruments this is the channel-0 selected instance. Session first
services pending edits and refuses export if target commands remain backlogged. Raw
format adapters provide their own snapshot/Worker exclusion; this can briefly silence an
LV2 instance. Use `sounds.prepare`/`sounds.select` to load eligible instruments into spare contexts.
`presets.list` enumerates LV2 bundle presets, while the `properties.*` methods expose typed patch data. Acceptance means queued; reads return only the
last plugin-confirmed value. See the [wire contract](../../docs/control-protocol.md#state-export-presets-and-patch-properties)
for type encoding, error codes, limits and timeout semantics. All belong on the control thread.

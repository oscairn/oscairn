# Core

The platform core, built as a library: realtime graph, transport and clock sync, sample-accurate
event routing, plugin hosting, stable parameter addressing, prepared instrument instances, and native sound-context controls. It must not
assume it owns the audio device, its threads or the process.
Nothing under `core/` uses JUCE; [`tools/check-no-juce.sh`](../tools/check-no-juce.sh) checks the whole build in CI.

`control/` contains the JUCE-free `Session` and the typed `Control` interface, with optional JSON-RPC and Unix socket adapters.
The host supplies output buffers and sample-timed events; the session owns graph execution,
transport and the UI note queue. See [control](control/README.md) for the current scope and
thread contract. The complete control API is not implemented (what remains is in the
[roadmap](../docs/roadmap.md)).

`engine/` holds the graph and transport. The engine thread's core (note routing and the voice
budget), the graph's audio (buffers, mixing, output guard, meters) and its run loop are in
`engine/rust`, held to their deleted C++ reference's recorded outputs (`engine/tests/vectors`). All of `core/` is Rust
but the test plugins and the C entry of the plugin worker (`plugin-host/src/rust_worker_main.c`).

The CLAP host is `clap-host/`; the plugin workers and what the graph asks of any plugin are in `engine/rust`; optional
`lv2-host/` uses Lilv. Event and metadata structures are CLAP-shaped, translated at the LV2 boundary. See
[LV2 hosting](lv2-host/README.md) for the supported subset and build option.

The graph wraps eligible ordinary instruments in an eight-instance sound pool; native-context plugins bypass the pool.
The [developer guide](../docs/developer-guide.md) explains the distinction and links
plugin, host, controller and hardware integration contracts.

# oscairn-plugin: Oscairn plugins in Rust

The Rust SDK of [RFC 0048](../../docs/rfcs/0048-plugin-sdk.md#4-the-sdk) (step 12, issue 403), MIT. A crate that
lets you write a CLAP instrument or effect in safe Rust, with the Oscairn extensions a plugin needs to behave well
on the instrument ([the porting guide](../../docs/developing/plugins/plugin-porting.md#the-rust-sdk)). This is its first slice: what an
effect or a plain instrument needs. What it does not do yet is listed [below](#not-yet).

```text
sdk/rust/
  oscairn-plugin/     the crate (src/lib.rs: the API; src/ffi.rs: the CLAP side; src/testing.rs: a test host)
  examples/gain/      a stereo gain effect, with a layout file in Layouts/
  examples/sine/      a sixteen-voice sine instrument with the voice budget
```

## A plugin

```rust
use oscairn_plugin::{AudioPort, Block, Descriptor, Host, Param, Plugin, Status};

const GAIN: u32 = 1;

pub struct Gain;

impl Plugin for Gain {
    const DESCRIPTOR: Descriptor = Descriptor {
        id: c"com.example.gain",
        name: c"Gain",
        features: &[c"audio-effect", c"stereo"],
        ..Descriptor::DEFAULT
    };
    const PARAMS: &'static [Param] = &[Param::new(GAIN, "Gain", -60.0, 12.0, 0.0).module("Output").unit("dB")];
    const AUDIO_INPUTS: &'static [AudioPort] = &[AudioPort::STEREO];
    const AUDIO_OUTPUTS: &'static [AudioPort] = &[AudioPort::STEREO];

    fn new(_host: Host) -> Self {
        Gain
    }
    fn render(&mut self, block: &mut Block) {
        let gain = 10f32.powf(block.param(GAIN) as f32 / 20.0);
        let Some([left, right]) = block.outputs::<2>(0) else { return };
        for (l, r) in left.iter_mut().zip(right) {
            *l *= gain;
            *r *= gain;
        }
    }
    fn status(&self, input_silent: bool) -> Status {
        if input_silent { Status::Sleep } else { Status::Continue }
    }
}

oscairn_plugin::entry!(Gain);
```

The crate is a `cdylib` (`crate-type = ["cdylib", "rlib"]`, the `rlib` for its tests); copy the built
`libgain.dylib` or `libgain.so` to `Gain.clap`. A plugin in its own repository takes the crate from this one by git
(`oscairn-plugin = { git = "https://github.com/oscairn/oscairn", rev = "..." }`); its only dependencies are the CLAP
bindings vendored in `core/clap-host/rust/vendor` (clap-sys 0.5.0 and oscairn-clap-sys), so it builds offline.

## What the crate does

- **Entry, factory, descriptors:** `entry!(A, B, ...)` exports `clap_entry` with one factory for every plugin named;
  each has its own `DESCRIPTOR` (id, name, vendor, version, features).
- **Parameters, declared once:** `PARAMS` is a table of `Param`s (id, name, module path, range, default, unit,
  stepped or named values, hidden, CLAP flags, and the `oscairn.ui` hint: widget, priority, group, role, rich view
  field and index). From it the crate makes `clap.params` (info, values, value texts both ways, flush) and
  `oscairn.ui`'s `param_hint`. Values are atomics (`Params`): set by the host's events and read anywhere without a
  lock. Duplicate ids are refused at creation. `Params::set` rounds a stepped value before clamping it (as the C++
  Split and Join's events do); `Params::set_exact` stores a checked state value without rounding or clamping.
  `Plugin::value_to_text` and `Plugin::text_to_value` replace the table's text and parse for a parameter and return
  `Err(())` to refuse a value; `Param::text` and `Param::parse` are the defaults. `Plugin::param_default` overrides a
  parameter's default at runtime, and `Plugin::param_hidden` overrides `CLAP_PARAM_IS_HIDDEN` at runtime; call
  `Host::rescan_params(CLAP_PARAM_RESCAN_INFO)` when either changes.
- **Ports:** `AUDIO_INPUTS`, `AUDIO_OUTPUTS` (the first of each is the main port), `NOTE_INPUTS`, `NOTE_OUTPUTS`.
  `Block::input_channels`, `Block::input_has_channel` and `Block::output_has_channel` report the host's channel
  counts and non-null channel pointers.
- **Processing, sample-accurate:** the crate splits each block at every event: `event` gets the event at its own
  sample (even when it follows a later-timed event), `render` the run of samples up to the next one. Events in
  another event space are ignored without splitting the render, and `render` is called once at the end of every
  block for the remaining run, possibly with zero frames. Each input port is copied into the output port of the same
  index first (and outputs without an input are zeroed), so an effect works in place on `block.outputs`. MIDI note
  on and off arrive as `Event::NoteOn` and `Event::NoteOff` (note id -1), so a plugin handles notes once in both
  dialects. `block.note_end` sends a CLAP_EVENT_NOTE_END at `start + at`, capped at the block's frames. `status` returns `Status::Sleep` when nothing sounds:
  Oscairn then stops calling the plugin until something comes for it. `CLAMP_BEFORE_ROUND` makes a parameter event clamp a stepped value before rounding it (`Params::set_clamped`), not after. `Plugin::accepts_rate` refuses an activation
  rate before `activate`; `Plugin::buffers_ok` refuses a block whose audio buffers lack the channels the plugin
  needs (CLAP_PROCESS_ERROR, outputs untouched); and `EVENTS_BEFORE_RENDER` delivers every event first, with an
  empty run, then calls `render` once for the whole block (the C++ Split and Join apply a mid-block change to the
  whole block).
- **No allocation or lock on the audio thread:** events are read where the host keeps them, parameters are
  atomics and the audio is the host's buffers; `tests/sdk.rs` counts the allocations of a block of 64 events (none).
  Your `render` and `event` must keep it so.
- **State with a version:** the crate saves every parameter by id and your `save` body, with your
  `STATE_VERSION` (`src/state.rs` has the format). `load` gets the version that wrote the body, with every
  parameter already loaded (one the state did not name at its default); a newer version than the build's is
  refused, and a refused state leaves the parameters as they were. `load_foreign` gets a state the crate did not
  write: an earlier, non-SDK build's, so a port keeps its saved sounds. `Plugin::save_state` can instead write the
  whole state in a plugin's own format (return true; the crate writes those bytes unchanged). This is what RFC
  0043's claim needs: raise `STATE_VERSION` when the body changes, keep `load` reading every older one, and check
  it with `oscairn-plugin-check --state-from` before publishing with `--opens-state-from`.
- **Latency, tail and render mode:** `clap.latency` (`Plugin::latency`, default 0) and `clap.tail` (`Plugin::tail`,
  default 0; non-blocking because it may be called on the audio thread) are always offered, with
  `Host::latency_changed`, `Host::tail_changed` and `Host::request_restart`. Set `RENDER_MODE` to offer `clap.render`
  (`Plugin::has_hard_realtime_requirement` and `Plugin::set_render_mode` with `RenderMode::Realtime` or `Offline`).
- **Oscairn extensions**, each offered when its constant is set:
  - `DECLARES_MEMORY`: `oscairn.memory` from `memory(rate, max_frames)`;
  - `EFFECT_CONTEXTS`: `oscairn.effect-contexts` from `create_effect_context(host)` (returns a sibling sharing the
    plugin's engine state, e.g. via `Arc`, with independent params, host and lifecycle) and `effect_resources()`;
  - `LISTS_ASSETS`: `oscairn.asset-dependencies` draft 2 from `assets()` (each `Asset` a library, path and
    SHA-256, or a `sample:<id>`, and whether it is optional); `Host::resolve` asks the host's `oscairn.assets` for a
    local, verified path;
  - `VOICE_BUDGET`: `oscairn.voice-budget` draft 1 (`set_voice_limits`, `active_voices`, `voice_notes`, and
    `HONORS_VOLUME`), and with `VOICE_IMPORTANCE` draft 2's `voice_importance` too.
- **Layout files** (docs/developing/plugins/layout-file.md) are data shipped beside the build in `Layouts/`; they bind parameters by
  module path, `oscairn.ui` field and index, which the table sets. The gain example has one; `oscairn-plugin-check`
  validates it.
- **Threads:** `&mut self` is safe: the crate never runs two of your methods at once. A main-thread call (state
  save or load, memory, assets) that comes during a block waits for it to end; a block that would start during one
  is output as silence instead of waiting. Oscairn's host does neither (it keeps control calls and blocks apart),
  but a DAW may.
- **Panics:** with `panic = "unwind"` a panic in your code is caught at the CLAP boundary; the instance then
  outputs silence and returns CLAP_PROCESS_ERROR. With `panic = "abort"` it ends the process (in Oscairn, the
  plugin's worker, which is restarted).

## Testing

`oscairn_plugin::testing::Harness` loads a plugin through its own `clap_entry` in-process, renders blocks with
events, and saves and loads state (the examples' `tests/` use it). The real check is Oscairn's:
`oscairn-plugin-check Gain.clap com.example.gain effect` (docs/developing/plugins/plugin-porting.md, "Testing"). In this repository
`cmake --build` builds both examples (`build/sdk/rust/`), and ctest runs `rust-sdk-cargo` (the crate's and the
examples' tests), `control-plugin-check-rust-effect` and `control-plugin-check-rust-instrument`, through the Rust
CLAP host.

## Not yet

Listed on issue 403 for the next slices:

- native sound contexts and sound snapshots (`oscairn.sound-contexts`, `oscairn.sound-snapshots`: multitimbral
  parts sharing one instance and instant switching, what `sound-contexts-plugin.hpp` gives a C++ plugin) and a
  voice-importance helper with RFC 0046's order (`voice-budget-plugin.hpp`'s);
- CLAP preset discovery;
- `oscairn.ui`'s tabs, value icons, envelope seconds and FM algorithms (only `param_hint` now);
- parameter-target lanes, beat and harmony events, sysex, output parameter events and gestures;
- the parameter table as a derive macro (RFC 0048 names one; the table here is a `const` array, which needs no
  proc-macro crates in an offline build), and a template repository with CI and signing.

The CLAP binding is clap-sys 0.5.0 directly, the one the host vendors, rather than clack (which the RFC
proposed to verify): it adds no dependency to an offline build. clack was not evaluated.

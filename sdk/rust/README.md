# oscairn-plugin: Oscairn plugins in Rust

The Rust SDK of [RFC 0048](../../docs/rfcs/0048-plugin-sdk.md#4-the-sdk) (step 12, issue 403), MIT. A crate that
lets you write a CLAP instrument or effect in safe Rust, with the Oscairn extensions a plugin needs to behave well
on the instrument ([the porting guide](../../docs/plugin-porting.md#the-rust-sdk)). What it does not do yet is listed
[below](#not-yet).

```text
sdk/rust/
  oscairn-plugin-derive/  `#[derive(Params)]`, the parameter table as an enum (optional)
  oscairn-plugin/     the crate (src/lib.rs: the API; src/notes.rs, contexts.rs, voices.rs, presets.rs: note handling,
                      sound contexts, voice order, preset discovery; src/ffi.rs: the CLAP side; src/testing.rs: a test host)
  examples/gain/      a stereo gain effect, with a layout file in Layouts/
  examples/sine/      a sixteen-voice sine instrument on `notes`, with the voice budget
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
  `Host::rescan_params(CLAP_PARAM_RESCAN_INFO)` when either changes; a parameter hidden so has no `oscairn.ui` hint.
  Asking either waits for a block in progress; a plugin that overrides neither sets `DYNAMIC_PARAM_INFO = false`,
  and its parameter info and hints come from the table alone, without waiting.
- **The table as an enum (optional):** the `oscairn-plugin-derive` crate (MIT, no dependencies; add it beside
  `oscairn-plugin`) derives `PARAMS` from a `#[repr(u32)]` enum, one variant per parameter, its discriminant the id:

  ```rust
  #[derive(oscairn_plugin_derive::Params)]
  #[repr(u32)]
  enum P {
      #[param(name = "Gain", min = -60.0, max = 12.0, default = -6.0, module = "Output", unit = "dB")]
      Gain = 1,
      #[param(min = 0.0, max = 2.0, default = 0.0, labels = &["Sine", "Saw", "Square"], view = (3, 4, 5))]
      Wave = 2,
  }
  // in the Plugin: const PARAMS: &'static [Param] = P::PARAMS;  in render: block.param(P::Gain as u32)
  ```

  `min`, `max` and `default` are required and `name` defaults to the variant's name; every other key is the `Param`
  builder method of that name (`key = v` is `.key(v)`, `key = (a, b)` is `.key(a, b)`, a bare `key` is `.key()`).
  The compiler refuses two equal ids and a variant without one; `check_params`, run in a `const`, refuses an empty
  name, a bound or default that is not finite, a default out of the range, a stepped one that is not whole, and
  labels that do not name every step. A hand-written table gets the same check with
  `const _: () = oscairn_plugin::check_params(PARAMS);`.
- **The rest of `oscairn.ui`:** `TABS` with `Param::tab` for the editor's own pages and tabs, `Param::icons` for a
  stepped parameter's value icons, `Plugin::seconds` for an envelope time and `Plugin::algorithm` for FM routings.
- **Ports:** `AUDIO_INPUTS`, `AUDIO_OUTPUTS` (the first of each is the main port), `NOTE_INPUTS`, `NOTE_OUTPUTS`.
  `Block::input_channels`, `Block::input_has_channel` and `Block::output_has_channel` report the host's channel
  counts and non-null channel pointers.
- **Processing, sample-accurate:** the crate splits each block at every event: `event` gets the event at its own
  sample (even when it follows a later-timed event), `render` the run of samples up to the next one. Events in
  an event space the plugin did not ask for are ignored without splitting the render, and `render` is called once at the end of every
  block for the remaining run, possibly with zero frames. Each input port is copied into the output port of the same
  index first (and outputs without an input are zeroed), so an effect works in place on `block.outputs`. MIDI note
  on and off arrive as `Event::NoteOn` and `Event::NoteOff` (note id -1, and `midi` set on a note off), so a plugin
  handles notes once in both dialects. A note's velocity is clamped to 0 to 1, and a parameter value, modulation amount, note expression or beat
  tempo that is not finite is dropped (a beat's tempo is also dropped at 0 or below, and held to 1 to 1000 BPM).
  `block.note_end` sends a CLAP_EVENT_NOTE_END at `start + at`, capped at the block's frames. `status` returns `Status::Sleep` when nothing sounds:
  Oscairn then stops calling the plugin until something comes for it. `CLAMP_BEFORE_ROUND` makes a parameter event clamp a stepped value before rounding it (`Params::set_clamped`), not after. `Plugin::accepts_rate` refuses an activation
  rate before `activate` (by default any outside 1 Hz to 768 kHz); a saved state longer than 16 MiB is refused unread; `Plugin::buffers_ok` refuses a block whose audio buffers lack the channels the plugin
  needs (CLAP_PROCESS_ERROR, outputs untouched); and `EVENTS_BEFORE_RENDER` delivers every event first, with an
  empty run, then calls `render` once for the whole block (the C++ Split and Join apply a mid-block change to the
  whole block).
- **More in and out of a block:** `begin_block` comes before a block's first event. `sysex` gets a System Exclusive
  message; `BEAT_EVENTS` and `HARMONY_EVENTS` ask for `Event::Beat` and `Event::Harmony` (`Host::harmony` reads the
  last one). `block.transport()` follows a transport event inside the block. Out go notes, expressions, MIDI and
  parameter changes (`block.send`), sysex (`send_sysex`), gestures (`gesture`), and the output lanes of `LANES`
  (`param_target`). With `PORT_ACTIVATION`, `block.input_active` and `block.output_active` say which ports the host
  uses, and `block.output_routed` which outputs it has named active (a port it never named is not, so a plugin
  plays what it would route there into main).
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
    `HONORS_VOLUME`), and with `VOICE_IMPORTANCE` draft 2's `voice_importance` too. The `voices` module does the
    work over the plugin's own pool, in the order of `voice-budget-plugin.hpp`: `Limits`, `victim`, `Importance` and
    `Report`;
  - `ITEM_CHOICE`: `oscairn.item-choice`, answered by the object `main_thread()` returns; `Host::items` lists the
    installed library items;
  - `FEEDS`: `oscairn.widget-data`'s feeds for layout widgets, read by the object `main_thread()` returns
    (`MainThread::feed_read`); `Host::feed_changed` tells the host a feed that follows the state changed, from any
    thread;
  - `SOUND_CONTEXTS`: `oscairn.sound-contexts`, with `PRESET_CONTEXTS` for sounds prepared from presets, and with
    `SOUND_SNAPSHOTS` `oscairn.sound-snapshots` (`RING_OUT` and `SAVES_SOUNDS` for its optional parts). The
    `contexts` module has the slots, the queue of selections and the pins that keep a sound while a voice of it
    sounds: `Contexts::new` gives a half for each thread, and the plugin implements `Sounds` (how a sound is built and
    read) and returns it from `sound_contexts()`. The voices stay the plugin's own. A parameter flush calls
    `begin_block` too, so selections queued while no block runs take effect. `tests/contexts.rs` has a small
    instrument that does all of it, and the Basic Synth (`plugins/basic-synth/rust`) a whole one.
- **Notes:** the `notes` module is the note side of the C++ Engine (`sound-contexts-plugin.hpp`) for a pool of the
  plugin's own voices, allocating nothing. `Notes::event` takes note on, note off, choke, the pressure and volume
  expressions, and MIDI's pressure, pitch bend, CC 1, CC 64, CC 120 and CC 123 on port 0 (false for anything else,
  which stays the plugin's); `Notes::advance` after each run ends the voices whose 3 ms choke fade finished, with a
  NOTE_END each at the sample it reached silence. A note on takes a free slot, else the one fading furthest, else
  the oldest (ended with a NOTE_END). A released key is held while its channel's sustain pedal is down; a MIDI note
  off releases only the oldest held voice of its key and channel, a CLAP one every voice it names. The plugin's
  `Voice` starts and releases its sound (`release` is called once per note), multiplies by `Slot::gain` (the volume
  expression and the fade), and calls `Notes::finish` when its release has died away; `Notes::fade_out` gives up a
  voice for the budget. The sine example and `tests/notes.rs` use it.
- **Presets:** `entry!(Synth; presets = Factory)` exports a preset provider (`Presets`: what it declares, and the
  presets at a location), and `PRESET_LOAD` offers `clap.preset-load` through `load_preset`; a refused preset leaves
  the parameters as they were.
- **An editor in a DAW's window** (`clap.gui`, RFC 0048 step 9): set `GUI` (`gui::Gui::ANY`, or embedded or floating
  alone) and return a `gui::Editor` from `MainThread::editor(floating, controls)`; it is the toolkit's side (size, resize hints,
  `attach` to the host's `gui::Parent`, show, title) and its drop closes every window and process it opened. The crate
  answers every `clap.gui` call and checks what the host sends, as [docs/plugin-porting.md](../../docs/plugin-porting.md#the-rust-sdk)
  describes. `Host::gui_request_resize` and `Host::gui_closed` are the host's side. `tests/gui.rs` walks the whole life
  with a hostile host's calls. The editor edits through `controls` (`gui::Controls`: `edit`, `gesture`, `text`), which
  the host hears as the plugin's own events. A UI module built from the Oscairn elements (`sdk/elements`) is an editor
  as it is: `gui::Module::new(<its program>, controls)` runs it with `--stdio` in a floating window of its own
  process (`tests/module.rs`).
- **Host:** besides the calls named here, `mark_dirty`, `request_flush` and `log`; `plugin_path()` is the binary's
  path; `Host::as_ptr` reaches an extension the crate has no method for.
- **Layout files** (docs/layout-file.md) are data shipped beside the build in `Layouts/`; they bind parameters by
  module path, `oscairn.ui` field and index, which the table sets. The gain example has one; `oscairn-plugin-check`
  validates it.
- **Threads:** `&mut self` is safe: the crate never runs two of your methods at once. A main-thread call (state
  save or load, memory, assets) that comes during a block waits for it to end; a block that would start during one
  is output as silence instead of waiting. Oscairn's host does neither (it keeps control calls and blocks apart),
  but a DAW may. What a host does ask while a block runs is answered without that lock, by objects the plugin gives
  out once and shares with its audio side by atomics or a queue: `main_thread()`'s (`MainThread`: the item choice, and
  value texts that depend on the instance) and `sound_contexts()`'s.
- **Panics:** with `panic = "unwind"` a panic in your code is caught at the CLAP boundary; the instance then
  outputs silence and returns CLAP_PROCESS_ERROR. With `panic = "abort"` it ends the process (in Oscairn, the
  plugin's worker, which is restarted).

## A standalone app

`../cmake/standalone.cmake`'s `oscairn_add_standalone` builds the plugin, as a static library, into clap-wrapper's
standalone app (MIT; RFC 0048 step 11a): its audio, MIDI and settings, and a window for the plugin's CLAP GUI, with no
Oscairn code beyond this crate, so the plugin's license stands. A license check stops the configure if the app would
carry anything not permissive. How to use it: [the porting guide](../../docs/plugin-porting.md#a-standalone-app-of-your-own-permissive).
The sine example is built so with `-DOSCAIRN_DAW_FORMATS=ON` (`oscairn_example_sine_standalone`), and played by
`sdk-standalone-smoke`.

## Testing

`oscairn_plugin::testing::Harness` loads a plugin through its own `clap_entry` in-process, renders blocks with
events, and saves and loads state (the examples' `tests/` use it). The real check is Oscairn's:
`oscairn-plugin-check Gain.clap com.example.gain effect` (docs/plugin-porting.md, "Testing"). In this repository
`cmake --build` builds both examples (`build/sdk/rust/`), and ctest runs `rust-sdk-cargo` (the crate's and the
examples' tests), `control-plugin-check-rust-effect` and `control-plugin-check-rust-instrument`, through the Rust
CLAP host.

## VST3 and AU

With `-DOSCAIRN_DAW_FORMATS=ON` the examples also build as VST3 and, on macOS, AU v2 through clap-wrapper: the crate
again as a static library, linked into each format's module by `sdk/cmake/daw-formats.cmake`'s `oscairn_add_vst3` and
`oscairn_add_auv2` (this folder's `CMakeLists.txt`). The configure checks the wrapper's and the SDKs' licenses first.
ctest's `sdk-vst3-*` (Steinberg's validator) and `sdk-vst3-host-*` and `sdk-auv2-host-*` (automation and state through
each format) check them; the porting guide has the details ("VST3 and AU").

## Quick start (`oscairn new`)

Scaffold a new Rust plugin using `#[derive(oscairn_plugin_derive::Params)]`, `Harness` tests, `Layouts/`, and
multi-platform CI + signing in `.github/workflows/ci.yml`:

```sh
python3 tools/oscairn-new.py my-synth --lang rust --kind instrument --vendor Example
cd my-synth && cargo test && cargo build --release
```

## Not yet

- methods for `oscairn.hardware` and for `oscairn.assets`' library folders, item creation and sample lookup (reach them
  through `Host::as_ptr` and `sys`).

The CLAP binding is clap-sys 0.5.0 directly, the one the host vendors, rather than clack (which the RFC
proposed to verify): it adds no dependency to an offline build. clack was not evaluated.

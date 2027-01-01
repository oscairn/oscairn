# RFC 0048: Plugin SDK: plugins with their own UI on every device, and export beyond Oscairn

Status: proposed, 2026-11-29, from the owner's request of that day; decided by the owner's answers the same day (see [Decisions](#decisions-and-recommendations)); not built. Tracker: #388.
Builds on the plugin windows of [RFC 0019](0019-adaptive-ui.md#plugin-windows) and the generated
editors of [RFC 0011](0011-performance-ui-and-editors.md), the apps of
[RFC 0022](0022-apps-and-requests.md), the workers of [RFC 0010](0010-plugin-worker-isolation.md),
the DAW plugin of [RFC 0047](0047-daw-plugin.md), the license boundary of
[RFC 0001](0001-license.md), the SDK of [RFC 0035](0035-system-base.md) (the OS toolchain, a
different thing) and the publisher's claim of [RFC 0043](0043-moving-sounds-to-newer-plugin-versions.md).

VST is a trademark of Steinberg Media Technologies, Audio Units of Apple and CLAP of u-he and
Bitwig. Oscairn is not affiliated with or endorsed by any of them.

## Progress

Checked when built and tested; the sections below say how. The device shell's Wayland compositor is #390, under #158.

- [x] 1. Rust UI: Open plugin window on the Part page and in Routing (desktop) (#391). A chain box's actions and its
  Routing panel offer it when `window.info` says the plugin has a window, and send `window.show` (`ui/src/chain.rs`,
  `ui/src/routing.rs`; tests in `ui/src/tests/chain.rs`, `pages.rs` and `routing.rs`); never on a device. Checked on
  macOS (2026-12-28): Odin2 (JUCE) opened, closed and opened again by `window.show` on a running engine playing to the
  built-in output, its worker not restarted and no underruns, deadline misses or late blocks.
- [x] 2. SDK template in C++: plugin class, parameters and hints declared once, state, presets, voice budget, generated editors, `oscairn new`, CI (#392)
  - Built: `sdk/cpp`, the header-only MIT library (`oscairn-sdk/plugin.hpp`): the parameter table with its `oscairn.ui`
    hints, pages and tabs, value texts, state in the Rust SDK's format with a version, preset discovery and loading, and
    the voice budget (draft 2) from a `VoicePool`; its example instrument, its tests (ctest's `sdk-cpp`) and
    `control-plugin-check-cpp-instrument`, on every desktop build; plus `tools/oscairn-new.py` (`--lang cpp` / `--lang rust`)
    scaffolding a plugin with `CMakeLists.txt`, `Layouts/`, and multi-platform CI + `oscairn-sign` release signing
    (tested by ctest's `sdk-oscairn-new`), matching the porting guide's quick start.
- [ ] 2a. Layout files: a plugin's screen as versioned data, validated at install, rendered by the Rust UI, no code (#427)
- [ ] 3. UI modes in the package manifest, and the host's choice between the plugin's UI and the generated one (#393)
  - Built: the manifest's `ui` block with its rules (read and written by `core/package/rust/src/ui.rs`), and the host's pick (`Ui::pick`); the install keeps the block as `ui.json` beside the plugin's `plugin.json`, read back as hostile, and `window.info` reports it (`ui`, `uiModule`); the plugin's page picks for the room below the top bar, says the calm line when no mode fits, and has the top bar's "Plugin's screen" toggle (tests: `core/control/rust/tests/archives.rs` `a_plugins_own_ui_is_kept_at_install_and_read_back_for_its_node`, `ui/src/tests/plugin_layout.rs` `the_plugins_own_screen_is_picked_for_the_room_and_toggled`). Left: remembering the toggle per plugin and part in the shell's settings (it lasts while the page is open). The picked mode's module is started and shown by the shell (step 7).
- [x] 4. The UI channel: parameter gestures and the message extension, never blocking audio (#394). `oscairn.ui-channel/draft-1`
  (`core/clap-ext/include/oscairn-clap/ui-channel.h`) in the CLAP host, the worker and the control protocol (`ui.channels`,
  `ui.read`, `ui.send`, `session.status`'s `uiChannels`) and the Rust SDK (`UI_CHANNELS`); gestures were already
  `params.gesture`. The gate is `core/control/rust/tests/ui_channel.rs` (ctest's `control-rust`): the stepped fixture floods
  a latest channel and a queue every block while a UI reads as fast as it can, in this process and in a worker, with no
  block late, silent or refused and the queue's drops counted; the audio thread allocates nothing for it.
- [ ] 5. Oscairn elements: the toolkit-neutral spec, the Slint implementation, theme tokens, a plugin UI as its own process on the desktop (#395)
  - Built: the spec ([`docs/elements.md`](../elements.md)), with tokens read from the theme file, the knob, fader, button, toggle, selector,
    meter, tab bar, section and label, and their focus and accessibility rules. The Slint implementation and the desktop runner
    (`sdk/elements`, ctest's `sdk-elements-rust`) are tested against a fake engine on a real socket: it edits with gestures, follows the
    engine's changes and a channel, applies a theme file again when it changes, and exits when the engine closes the socket. The knob is
    also drawn from the spec as SVG with no Slint (`sdk/elements/src/reference.rs`). Left: a run of `examples/gain-ui` against the real
    engine, and the envelope, key-map, scope and spectrum views.
- [ ] 6. Input contract: focus targets, encoder, dial and button events, the way out to the generated editor (#396)
  - Built: the focus map's format and limits and the shell's focus handling (`ui/src/focus.rs`: `FocusMap::parse`,
    `Focus::input`, the calls' messages), tested by a script of dial, button and encoder events that operates every
    target with no pointer, and Back held reaching the generated editor from every state, touch-only and after a
    refused map. The shell uses it for a running module (`ui/src/shell/own_glue.rs`): while the module's surface is in
    front, the panel's dial, arrows, page buttons, OK, Back, DEC and INC go to the focus handling and never to the
    module as keys. The top bar's pane move gives the bar the cursor, and Back held on the computer keyboard (600 ms),
    like the toggle, opens the generated editor (tests: `ui/src/tests/plugin_screen.rs`). In `sdk/elements`, every
    interactive element (`Knob`, `Fader`, `Toggle`, `Selector`, `Button`, `TabBar`) accepts `focus-id` and draws its
    `FocusRing` from the `Focus` global (`bind!(MyUi, Focus)`), with `oscairn_elements::focus` (`FocusMap`, `FocusCall`,
    `FocusAction`) and an end-to-end no-pointer test (`sdk/elements/tests/focus_contract.rs`) verifying focus-ring
    pixels, parameter edits with gestures, button/tab activation, blur, and Back held. Left: a transport for the map
    and the calls between module and shell (the engine relays UI channels only between a plugin and its UIs, so every
    module is touch-only until one is decided), and Back held from the hardware panel (the engine's totals say when a
    confirming control is let go, not Back).
- [ ] 7. The device-side host: the shell's small Wayland compositor, sandbox, supervision, budgets (#397)
  - Built: a UI module runs as a restricted app bound to its plugin's node (`ui/src/apps/plugin_ui.rs`, `apps.connect`'s
    `node`, which limits the connection to that node's parameters and UI channels), supervised by the apps' host (crash,
    hang, memory over its declared budget, too many processes), with no data folder, a Landlock ruleset on Linux that
    leaves only shared memory writable, nice 10 and, in its cgroup, `cpu.max` half a core and `cpu.weight` 50; closed
    by the shell it is no crash. The compositor (#390) already shows its surface below the top bar with Cancel back to
    the shell. Gates: `ui/src/tests/apps_host.rs` (`a_plugin_ui_*`), `ui/src/apps/plugin_ui.rs`'s tests and
    `core/control/rust/tests/local_stream.rs`'s `a_plugin_uis_connection_reaches_its_own_node_only`. The shell starts it
    while the plugin's page shows and picks it (the top bar's "Plugin's screen"), from the package folder its build is
    in, and stops it when the page goes or the pick changes. Under the compositor it puts the module's surface in front
    once the surface is there. A module that cannot start, crashes, hangs or goes over its memory gives the generated
    editor on the same page, with the host's report in the bar, and is started again when its page next opens or the
    toggle asks (`ui/src/shell/own_glue.rs`; tests: `ui/src/tests/plugin_screen.rs`,
    `ui/src/tests/apps_host.rs`'s `a_plugin_ui_killed_mid_play_reports_stop_and_reopens_cleanly`). Package install
    (`core/control/rust/src/session/packages_install.rs`) keeps `ui/<platform>/` beside the installed bundle with its
    executable bit set on Unix (tested by `core/control/rust/tests/archives.rs`). Left: running the reference UI on the
    FANTOM-0 with the module killed mid-play, and measuring the compositor's cost there.
- [x] 7a. Performance input for the UI: notes, pedals, wheels, assigned controls and transport, read-only on the message channel (#398)
  Built: the engine's lock-free/alloc-free RT ring (`core/control/rust/src/session/live_input.rs`) and `ui.performance`
  RPC, opt-in enforcement via `apps.connect`'s `inputs` (matching the manifest's `ui.inputs`) passed by the UI host
  (`ui/src/apps/plugin_ui.rs`, `host.rs`, `own_glue.rs`), Slint `Performance` global and runner polling in `sdk/elements`,
  and the lock-free `PerformanceTap` / `Controls::performance()` + `--stdio` wire in `sdk/rust/oscairn-plugin`. Gates:
  `core/control/rust/tests/ui_performance.rs`, `local_stream.rs`, `ui/src/tests/apps_host.rs`,
  `sdk/elements/tests/performance.rs`, and `sdk/rust/oscairn-plugin/tests/performance.rs`.
- [ ] 8. Packaging, signing and checks for a UI module (#399)
  - Built: `oscairn-sign package` and `plugin-package` take `--ui <id> <file>` and pack each module's `ui/<platform>/`
    folder into that platform's build part, refusing a module that is missing, a link, not a program, for a platform
    without a build, or loading libraries from outside the system and its folder; the reader refuses a module path
    outside `ui/`, a module for a platform without a build, and a build part lacking its module; `oscairn-plugin-check
    --install` checks this platform's module. The gates are `core/package/rust/tests/sign_tool.rs` and
    `core/control/rust/tests/plugin_check.rs`. Left: a build signature over the UI module (it is covered by the
    part's listing and the package signature only), checks that the module starts, reports its modes, draws at each
    `min`, answers `focus` and `adjust` and exits on request (they need step 7's host), keeping it at install, and
    the Catalog's mode and elements labels.
- [x] 9. The same UI inside the exported plugin (CLAP GUI) (#400)
  - Built: the Rust SDK's `clap.gui` over a toolkit-neutral `gui::Editor` (`sdk/rust/oscairn-plugin/src/gui.rs`):
    embedded into Cocoa, Win32 or X11, the floating fallback (Linux on Wayland alone, or a floating-only editor), resize
    hints, and every call checked against a hostile host (`tests/gui.rs`, in ctest's `rust-sdk-cargo`). A UI module
    built from the elements is an `Editor` through `gui::Module`: the plugin's editor runs the module's program with
    `--stdio` as a process of its own, in a floating window (the recorded fallback: a UI module is a separate process,
    so in-process host-window embedding is deferred), and they speak a line wire over its standard input and output
    (the table, values, texts, sets, gestures and `title` from `suggest_title`, with preferred size via
    `Module::with_size`; documented on `gui::Module`). The editor's edits reach the host as the plugin's own gesture
    and value events from the next block or flush, through one set of atomic flags a parameter (no lock or allocation
    on the audio thread), and the host's changes reach the module within 33 ms. Shown starts the module (again, after
    its window was closed or it exited), hidden or destroyed kills it, and a module that exits by itself is reported to
    the host as a closed window. A hostile module is bounded: unknown ids, numbers that are not finite and malformed
    lines are passed over, and a line over 4096 bytes ends it. Tests: `tests/module.rs` (in ctest's `rust-sdk-cargo`),
    `sdk/rust/examples/reactive-sine/tests/clap_gui.rs` (end-to-end `clap.gui` floating editor over
    `oscairn-example-reactive-sine`), and `sdk/elements`' `link.rs` (`the_sdks_lines_ask_and_answer`, ctest's
    `sdk-elements-rust`); the gain example's real module was run with `--stdio` on macOS against a scripted plugin side.
    Deferred beyond #400: embedding the out-of-process module's window into a host's parent window, UI channels and the
    theme over the `--stdio` wire, and manual DAW smoke runs on macOS and Linux.
- [x] 10. VST3 and AU through clap-wrapper in the template, CI for each format (#401). `sdk/cmake/daw-formats.cmake`
  (`oscairn_add_vst3`, `oscairn_add_auv2`, used by the DAW plugin and by the Rust SDK's examples) and its license check
  (`sdk/cmake/daw-format-licenses.cmake`, ctest's `sdk-daw-licenses-*`). The gate, in CI's `daw-formats` job: Steinberg's
  validator on each example's VST3 (`sdk-vst3-gain`, `sdk-vst3-sine`), the formats' test host through each format
  (`sdk-vst3-host-*`, `sdk-auv2-host-*`: a parameter automated, saved, loaded into another instance, torn states
  refused) and `auval -strict` on each Audio Unit. Not tried in a DAW by hand.
- [ ] 10a. Sound export and import between homes: Save/Open Sound, Export this Sound, preset discovery, the MIT Sound-file library (#406)
- [x] 11. Oscairn-shell standalone: one plugin, its UI, Sounds and the Library (#402)
  - Built: `oscairn-ui --standalone PLUGIN [--standalone-id ID]` (and `oscairn-engine --standalone`): the engine opens a
    new Performance of one part, named after the plugin, playing it from its init Sound (`Session::new_standalone`), instead
    of the last Performance; the window is the DAW editor's embedded shell (Performance and Library only). Save, Save as
    new, Open (a library Sound), Open a Sound file (one step: `library.contents`, `library.install` of its Sound,
    `parts.loadSound`) and Export this Sound are the part's Sound screen's. The shell opens on the plugin's own page (Part
    Edit on the instrument) and is pinned to it: no "+ Add", "+ Part", "+ Bus" or new part from a Sound, and the Library
    opens, imports and makes no Performance. Quick settings lead to Settings' Audio and MIDI controllers pages, its only
    ones. Tests: `new_performance.rs` (`a_standalone_plays_its_one_plugin_and_saves_and_opens_its_sounds`),
    `engine-shell-standalone`, and the UI's `a_standalone_opens_on_its_plugin_and_is_pinned_to_it`,
    `a_standalone_has_its_audio_and_midi_settings`, `sound_open_from_a_file` and
    `a_pinned_library_opens_and_makes_nothing_else`.
- [x] 11a. clap-wrapper standalone, the permissive one, later (#407)
  - Built: `sdk/cmake/standalone.cmake`'s `oscairn_add_standalone` (clap-wrapper 0.18.0's standalone with the plugin
    linked in), the license check that stops a configure carrying anything not permissive
    (`sdk/cmake/standalone-licenses.cmake`: wrapper, headers, RtAudio and RtMidi, the crate graph; tested by
    `sdk-standalone-licenses-*`), and the SDK's sine and reactive-sine examples built so with `OSCAIRN_DAW_FORMATS`,
    played with audio and MIDI by `sdk-standalone-smoke` and `sdk-standalone-smoke-reactive-sine` (which also verifies
    `clap.gui` API support on the standalone instance). The SDK's CLAP GUI (step 9) shows a UI module as a floating
    window (`gui::Module`).
- [x] 12. Rust SDK crate (#403)
  - Built: `sdk/rust/oscairn-plugin` on clap-sys with the const parameter table, every extension the C++ SDK offers, the
    voice-budget order, sound contexts, and the C++ Engine's note handling (`notes`: the sustain pedal, MIDI's oldest-first
    note off, chokes faded over 3 ms); the gain, sine and reactive-sine examples pass `oscairn-plugin-check`.
    `sdk/rust/oscairn-plugin-derive`'s `#[derive(Params)]` makes the table from an enum, checked at compile time.
    `tools/oscairn-new.py --lang rust` scaffolds a complete Rust plugin with `#[derive(Params)]`, `Harness` tests,
    `Layouts/`, and multi-platform CI + signing (tested by ctest's `sdk-oscairn-new`).
- [ ] 13. JUCE adapter (#404)
  - Built: `sdk/juce` (MIT), a header, README, example CMake integration (`sdk/juce/examples/basic/CMakeLists.txt`), and
    a CLAP entry for a plugin built with clap-juce-extensions. `oscairn_juce_clap(<target>)`
    (`sdk/juce/oscairn-juce.cmake`) renames the wrapper's `clap_entry` and wraps it, so every plugin it makes answers
    `oscairn.ui` (drafts 4 to 6) with no change to the plugin's code: switches for boolean parameters, lists for choices
    whose CLAP range is their indexes, envelope views and groups from stage names in one module, and `seconds()` from
    labels in seconds or milliseconds. It reads the JUCE parameters through each param info's cookie (the wrapper's
    `JUCEParameterVariant`); module paths, and so pages and tabs, stay the wrapper's. ctest's `oscairn-juce` tests it
    against stand-ins for JUCE's classes (`sdk/juce/tests/juce_stubs.h`), with hostile parameter lists. Left: an
    out-of-repo build verification against real JUCE and clap-juce-extensions (external dependencies; Oscairn's repo
    intentionally stays JUCE-free per `tools/check-no-juce.sh`).
- [ ] 14. A reference plugin with a fully custom UI, and the porting guide's new chapters (#405)
  - Built: `sdk/rust/examples/reactive-sine` (CLAP + VST3 + standalone via `gui::Module` and `oscairn.ui-channel`) and
    `sdk/elements/examples/reactive-sine-ui` (Slint custom UI with live meter and `Focus` / `focus-id` bindings), plus
    the porting guide's chapters in `docs/plugin-porting.md` (custom UI, UI channels, modes, input, and export). Left:
    live FANTOM-07 and DAW/standalone manual smoke verification.

## Problem

The owner, 2026-11-29: building or porting a plugin to Oscairn should be as easy as building for
JUCE. Plugin authors who build an Oscairn-native UI should be able to export their plugin
standalone. A lot of plugins will want their own UI, visible on any device and maybe the only
UI. His example: a much-praised vocal-chord synth whose UI is entirely custom, and which must
show on the keyboard (the FANTOM-0: 1280x720 touch screen with knobs, buttons and a dial) and
on smaller devices later.

What exists:

- **Desktop:** a plugin with CLAP GUI gets a window from its worker ([plugin
  windows](../plugin-porting.md#the-plugins-window)). It works, and it is the only place a
  custom UI shows. The Rust UI opens it with **Open plugin window** (step 1).
- **Devices never show plugin windows.** They draw editors from parameters and `oscairn.ui`
  hints and views ([`ui.h`](../../core/clap-ext/include/oscairn-clap/ui.h)). That is right for
  most plugins, and wrong for one whose identity is its screen.
- **No SDK.** The MIT headers in `core/clap-ext` and `sound-contexts-plugin.hpp` are the start
  ([RFC 0001](0001-license.md#the-plugin-boundary)); a developer writes CLAP boilerplate by hand
  and finds the hints by reading a header.
- **No export story.** A plugin made for Oscairn is a CLAP; nothing helps ship it elsewhere.

The constraints that shape every answer below (owner rules): the plugin's own UI must work on
desktop through CLAP GUI as today; host-drawn editors stay; every action is reachable by buttons,
encoders and the dial, never touch alone; the UI never causes an audio glitch; no DRM, open
formats; the same engine across the lineup; Oscairn is noncommercial and open, so its SDK must
not make a developer's own plugin AGPL.

## Design

### Three UIs, one choice per screen

A plugin can offer, and the host can show:

1. **The generated editor** (always present): pages of tiles from parameters, hints and views.
   It is what makes every plugin playable and editable on every screen, and the knobs under the
   screen and the dial always reach it.
2. **The plugin's own UI,** in one or more **modes** it declares, each with the screen sizes it
   works at ([Screen sizes](#screen-sizes-and-fallback)).
3. **The legacy window:** a CLAP GUI window, **desktop only**, as today. Desktop-toolkit
   editors (JUCE or any other) are not supported on devices (decided 2026-11-29): on a device a
   plugin shows its Oscairn device UI (a Wayland client, below) or the generated editor.

Rule: the generated editor is never removed. A plugin may prefer its own UI, and the device shows
it first where it fits, but the person can always switch to the generated one with one action
(a button, no touch needed), because the sound must stay playable, and recoverable if the custom
UI hangs or is wrong for the screen.

### 1. How a plugin's UI runs on a device

Options:

**(a) A UI module hosted in the Rust shell's process** (Slint markup plus logic).
Cheapest in memory and latency, and themes for free. But it is third-party code in the process
that owns the display and the top bar: a crash or a stall freezes the whole shell, which is the
one process the player must never lose on stage. Sandboxing code inside a process is weak, and
the Rust UI's [one-process, one-thread Slint
model](../rust-ui.md) cannot be made to survive a panic in plugin code. Ruled out for code.
Kept for **data**: a UI described only by markup with bindings to parameters (no logic, no
native calls) is an extension of the generated editors ([RFC 0011's plugin
editors](0011-performance-ui-and-editors.md#plugin-editors)) and needs no sandbox. Layouts
without code are this RFC's path: the declarative layout file of
[Layout files](#layout-files-a-plugins-screen-as-data) (tier 2) needs no sandbox. Arbitrary code
and fully custom drawing go through the custom UI process below.

**(b) A UI process rendering into a surface the shell composites.**
Costs one process per open plugin UI and a copy of pixels into the shell. Gets crash isolation
(the shell shows "this screen stopped", switches to the generated editor, restarts the UI),
the same sandbox as apps ([RFC 0022](0022-apps-and-requests.md#permissions)), the same
supervision, and the same memory accounting ([RFC 0025](0025-resource-budgets.md)). It is
exactly how RFC 0022 already treats third-party code that draws, and it matches how
[workers](0010-plugin-worker-isolation.md) treat third-party code that makes sound.

**(c) A web-style UI (an embedded renderer).** Familiar to many developers, and a web UI would
also give the network UI of [RFC 0026](0026-network-control-and-web-ui.md) something to reuse.
But an embedded browser engine is hundreds of MB resident and a large attack surface on a
device with limited RAM, and its text, scrolling and animation sit outside Oscairn's theme.
Not shipped in the image. A developer who wants one can still run it inside (b), carrying
their own renderer and paying its declared memory.

**Recommendation: (b), decided.** A plugin's UI is a **UI module**: a native executable in the
plugin's package (`ui/<platform>/<name>`), started by the shell for one plugin instance. It
speaks Wayland to the shell for pixels and input, and the **UI channel** (below) for parameters
and messages. It is a restricted app in RFC 0022's terms, bound to an instance, so manifest,
supervision, sandbox and budgets are reused, not invented.

- **Wayland on devices, native windows on desktop (decided 2026-11-29).** Consistent with the
  apps' display path ([RFC 0022](0022-apps-and-requests.md), #158): the shell gets a small
  Wayland compositor that gives each UI module a surface below the top bar (which is always
  the shell's). Standard toolkits (Slint, Qt, GTK, SDL) already speak Wayland, so plugin UIs need no custom
  transport and an author is not tied to one toolkit. There is no Oscairn surface protocol.
  The compositor's cost (memory, CPU per frame, latency beyond the shell's own screens) is
  unmeasured and is measured on the FANTOM-0 at step 7 and recorded here; software (shm) buffers
  first, dmabuf later if the numbers ask for it. On the desktop the module is an ordinary window of
  its own, titled like a plugin window.
- **Lifetime:** a module runs only while its UI is shown (and a few seconds after, for quick
  switching). All state lives in the plugin (parameters, state extension), never in the UI, so
  killing and restarting it loses at most view state (a selected tab).
- **Never in the audio path:** the module is a process apart from the worker and the engine.
  If it floods, hangs or crashes, audio does not notice. The shell may lower its CPU weight and
  cores as RFC 0039 plans for apps.
- **On desktop:** the same executable runs as an ordinary window of its own, so one UI works in
  the desktop app and on the device.
- **Cost on the keyboard:** one process per open UI (with the SDK's toolkit, Slint software-rendered), with its memory
  declared in the manifest (`oscairn.memory`-style) and counted by the budgets. Unmeasured;
  step 7's gate measures it on the FANTOM-0 and records the numbers here.
- **Latency:** a touch or an encoder reaches the module in one Wayland event from the shell, and a
  parameter change from the module reaches the engine over the same path screen edits use now
  ([live gains](0011-performance-ui-and-editors.md#instant-controls)). One more frame of display
  latency than the shell's own screens; stated, to be measured.

### 2. The UI-to-DSP channel

- **Parameters and gestures:** a UI changes a plugin only through CLAP parameters, with
  gesture begin and end (`CLAP_EVENT_PARAM_GESTURE_BEGIN/END`), as a plugin's window does through
  the host. That gives automation, recall, the controls system and undo for free, and a plugin
  whose UI works on a part works on any part. The plugin to UI direction is the host's existing
  value pushes (`controls.changed`, `CLAP_EVENT_PARAM_VALUE` outputs).
- **Messages for rich data:** an Oscairn extension, `oscairn.ui-channel` (MIT header beside
  `ui.h`). The plugin declares **channels** at load: a name, a direction, a type (`float
  array`, `bytes`), a maximum size and a maximum rate. Meters, scopes, spectra, a vocal
  tract's shape, held-note displays and a preset browser's list are channels.
  - plugin to UI: the plugin writes into a lock-free single-writer buffer from `process()`
    (`latest-value` for meters and scopes: a newer frame replaces an unread one; `queue` for
    events, bounded). It never waits and never allocates; a full queue drops the newest and
    counts. The host reads on its own thread and forwards at the declared rate, capped by
    a global limit, and nothing is sent while no UI is open (the plugin can see `is_visible`).
  - UI to plugin: bounded, delivered to the plugin as events at the next block, or on its main
    thread for large ones; rate-limited per channel, dropped and counted when over.
  - Counters (`dropped`, `rate`) show in `session.status` and in the plugin check.
  - A channel is never state: it carries what is on screen, not what is saved. Anything a
    Performance must keep is a parameter or in the state extension.
- A plugin in a worker uses shared memory the worker already has for audio and events
  ([RFC 0010](0010-plugin-worker-isolation.md)); a plugin in the engine uses an in-process ring.
- **As built (step 4):** the rings are the plugin host's in both places, made at init: a latest channel is a triple
  buffer (writer and reader each swap their own slot with the published one, so neither waits, retries or tears a
  message; a seqlock was tried first and its reader starved under a writer that never paused), a queue a single-writer
  ring. A plugin in a worker is read over the worker's control socket with the 50 ms wait widget feeds have
  (`ui.read` then gives nothing and asks again), not through the audio shared memory: the reader is the worker's own
  control thread, never its audio thread. Messages to the plugin always go to its main thread (`receive`), none as
  events in a block. A channel is open for a second after a UI last read it; while closed, writes are not taken.

### 3. Input on devices

The shell forwards touch (pointer events) and a **navigation vocabulary** for the physical
controls, as the generated editors already use them: `up`, `down`, `left`, `right`, `page-prev`,
`page-next`, `ok`, `back`, a dial (relative, with detents) and encoders (relative). The screen
knobs keep driving parameters by role and priority regardless of the UI shown, as they do for
generated editors, so a custom UI is never the only way to reach a sound's main parameters.

The required minimum for the device label "Works without touch": the UI declares a **focus
map** through the UI channel, a list of targets with an ID, a kind (`value` with its parameter
and step, `choice`, `button`, `region`) and a position hint. The shell sends `focus(target)`,
`activate(target)` and `adjust(target, delta)`; the module draws the focus ring and highlights
it. The Oscairn elements (below) build the map and rings automatically; a module that
draws everything itself implements the three calls.

The map is one JSON message, `{"targets": [...]}`, sent again whenever the targets change: each target an `id`, a
`kind` (`value` adds `param` and `step`), `at` (its center) and an optional `section` that page-prev and page-next jump
between; targets are in reading order, which the dial and up and down follow, and the cursor keys take the nearest
target that way by `at`. The shell bounds it (256 targets, ids and sections plain and at most 64 bytes, 64 KiB a
message, one `adjust` at most 64 steps) and refuses any other field; a refused map leaves the last good one, and a map
that drops the focused target moves the cursor to the one in its place. The shell owns the cursor and sends `focus`,
`activate`, `adjust` and `blur` ([the porting guide](../plugin-porting.md#the-plugins-screen) has the messages); a
short Back drops the cursor, then leaves the screen.

Touch-only UIs are **allowed** on devices (decided 2026-11-29). Supporting knobs, encoders and
buttons is **encouraged**: laptops have no touch, and a MIDI controller's knobs are more
intuitive than a mouse. A module that declares no focus map is shown touch-only, with a plain
note in the top bar, and the screen knobs keep driving parameters by role meanwhile. **The Back
button's long press (or the view toggle) always goes to the generated editor**, so every action
stays reachable without touch there. We chose this over an overlay of Oscairn's navigation on
top of a UI, which hides the author's pixels and cannot know what is focusable. The device's
navigation keys go to the shell's focus handling, never to the module, unless it has declared a
focus map.

### Performance input for the UI

A plugin's UI may receive, if its author asks for it in the manifest (`"inputs": [...]`), the
performance input its part sees: notes and velocity, pedals, the wheels, the knobs and buttons
assigned to it, and the transport, so the UI can respond (light up keys, animate a mouth to the
mod wheel). It is **read-only**, delivered to the UI process as a channel of the UI channel
(`oscairn.performance`), rate-limited per kind (notes as events, wheels and knobs as latest
value, transport as changes), built from the engine's copy of the events on its own thread,
never through the audio path, and never blocking it; a UI that falls behind loses old
values, never delays the sound. It carries no way back: the UI changes a plugin only through
parameters. Navigation keys are not part of it ([above](#3-input-on-devices)).

### Screen sizes and fallback

The plugin declares its modes in the package manifest (and, for a plugin that loads on the
desktop alone, in an `oscairn.ui` draft-7 call, `ui_mode_count` and `ui_mode`, so the plugin and
its package say the same):

```json
"ui": {
  "modules": [{ "platforms": ["linux-arm64", "macos-arm64"], "path": "ui/{platform}/vocal-ui",
                "memory": 80000000 }],
  "modes": [
    { "id": "full",    "min": [960, 560], "preferred": [1280, 660], "responsive": true,
      "focusMap": true },
    { "id": "compact", "min": [480, 270], "responsive": true, "focusMap": true }
  ],
  "prefer": "custom"
}
```

- **Responsive:** the author's UI reflows for any size from `min` up, and is told the size on
  every change. Modes are for UIs that are really different at different sizes (the full one and
  a compact one); a single responsive mode is enough for most.
- **Use the generated editor below a size:** an author lists no mode that fits a small screen, so
  that screen gets the generated one. The Oscairn elements keep their sizes touchable and
  readable at the device's density (RFC 0019's size classes), so reflowing is not the author's
  arithmetic.
- **Not supported on small screens, said plainly.** Decision: the device does not try a scaled
  down or cropped version; it opens the generated editor so the sound is playable and shows
  one calm line in the editor's header ("This plugin's own screen needs a larger display."),
  not a warning banner ([loading, not alarm](../design-language.md)). We choose this over
  hiding the plugin (the sound stays usable) and over scaling (an unreadable UI is worse than a
  plain one). Where a plugin offers no generated parameters worth showing (almost none), the
  plugin check warns the author at packaging time.
- **The pick:** the host chooses the first mode whose `min` fits the surface the shell offers
  (the screen minus the top bar, at the profile's density) when `prefer` is `custom`, else the
  generated editor. A view toggle in the top bar switches per plugin and part; it is remembered
  per device in the shell's settings, not in the Performance (a Performance holds sound, not how
  one person looked at it). On the desktop the person resizes freely, so the same rule applies
  live: resize below `min` of every mode and the window offers the generated editor.

### Layout files: a plugin's screen as data

Decided by the owner, 2026-12-01. Between the generated editor and a custom UI, a plugin may ship
a **layout file**: a declarative layout in its package, as data, with no code. It is the data path
that [section 1](#1-how-a-plugins-ui-runs-on-a-device) left for later, brought into this RFC. It
says which parameters appear on which page, their placement, size and element type (knob, slider,
switch, list, and the rich views such as envelope, FM operator and key map), labels, colors from the
plugin's own palette within the theme's rules, and a logo image. It uses Oscairn's elements and the
[theme](#theming). Akai's MPC plugin SDK draws each plugin's screen from JSON skins bound to parameters
and its 16 knobs, fixed per screen, with no roles and no rich views
([SDK](https://github.com/inmusic-software/mpc-plugin-builder-sdk)); Oscairn's layout files add size
modes, parameter roles for the physical knobs, the rich views and the theme.

- **One file per screen mode** ([Screen sizes and fallback](#screen-sizes-and-fallback)). A mode the
  file does not cover gets the generated editor.
- **Physical knobs** still follow parameter roles and priorities ([Input on devices](#3-input-on-devices))
  unless the layout assigns them.
- **Safe by construction:** the file is validated at install. An unknown parameter id or element is
  refused by the plugin check, so the file cannot crash anything, and it is tiny in memory.
- **Where it runs:** the shell's Rust UI renders it with the shared components, in the shell's own
  process, running no plugin code. It works on devices now, without the Wayland compositor of step 7.
- **Parameter references:** by module, `oscairn.ui` field and index, or by CLAP parameter id alone
  (`{ "id": 42 }`). A module, field and index that match more than one parameter are refused at
  install, the message naming the candidates; the id form picks one.
- **Format:** a versioned JSON file with its schema in `docs/` (or the project's existing format
  conventions where they say otherwise). The reference implementation is the Rust UI.

### Theming

**Decided: three first-class ways.** A plugin UI may use **Oscairn's elements**, **mix** custom
elements with Oscairn's, or be **completely custom**. The shell sends the theme as a file of the
tokens the Rust UI already has ([design language](../design-language.md): colors, button styles,
rounding, spacing, type sizes), on launch and on change. Oscairn elements consume them, so a
UI built from them looks native and follows the person's theme and a device's density without
work; custom elements get the tokens to use or ignore. A manifest field (`"elements":
"oscairn" | "mixed" | "custom"`) states the choice and the Catalog shows it; none ranks higher.
The shell's top bar and its focus handling stay Oscairn's.

**The elements are a spec first.** Because of Slint's license on devices
([below](#slint-licensing-for-plugin-uis)), the Oscairn elements (knob, slider, tile, tabs,
switch, envelope and map views, meters, scope and spectrum views, their focus rules and sizes,
and how each reads a token) are defined as a **toolkit-neutral specification** with reference
renderings, plus **one implementation in Slint**. Who may use what (decided 2026-11-29):

- **The spec** (MIT): anyone, closed or open source. It is the path for closed-source UIs: draw
  the elements in Qt, GTK, SDL or your own code.
- **The Slint implementation** is offered through the SDK to encourage open source. A developer
  may use it, and if they do, they must respect Slint's license for their UI module: GPLv3 for
  an open plugin, or a Slint license of their own (royalty-free on desktop, commercial for
  embedded devices).

### 4. The SDK

**The SDK is MIT** (decided): the template, the libraries, the headers, the toolkit-neutral element spec. These MIT
parts are usable by anyone, closed or open source, and add no license obligation to a developer's
plugin. The Slint implementation of the elements is separate: it is offered to encourage open
source, and its terms are in [Slint licensing](#slint-licensing-for-plugin-uis).

Layers, each usable alone:

1. **Headers (exist):** `oscairn-clap/*.h` (MIT), plus `oscairn.ui-channel` and the UI mode
   calls from this RFC.
2. **`oscairn-sdk` for C++:** a CMake package and a template repository (`oscairn new
   my-synth`). A plugin is a class: parameters declared once in a table (ID, name, module
   path, range, default, flags, **`oscairn.ui` hints**, role and channel declarations), from
   which it makes the CLAP params, the hints, the value texts and the saved state's
   schema. It also gives state save and load with a version byte, presets through preset
   discovery, native sound contexts (building on `sound-contexts-plugin.hpp`), the voice
   budget calls ([RFC 0018](0018-voice-budget-and-stealing.md)) and the worker-friendly
   defaults the porting guide asks for (no allocation in `process`, deterministic state). It
   builds on the permissively licensed clap-helpers where that saves code (to verify). Step 2's first
   slice (`sdk/cpp`, issue 392) does not: it is one header on the CLAP headers and Oscairn's extension
   headers the repository already has, so it builds offline; it was not compared with clap-helpers.
   The template builds, runs `oscairn-plugin-check` and signs, and its CI file covers every
   platform ([RFC 0035's CI template](0035-system-base.md#the-sdk)).
3. **`oscairn-sdk` for Rust:** the same table as a derive macro, on a Rust CLAP binding.
   **Both languages are supported for porting; Rust is preferred for new Oscairn-native plugins**
   (decided): memory safety for third-party code that runs on a stage instrument, and it matches
   the host and Slint. C++ stays the path for JUCE and existing DSP code. Binding: recommend
   [clack](https://github.com/prokopyl/clack) (safe Rust wrappers over the CLAP C API, host and
   plugin sides) over writing our own, with nih-plug as the alternative whose VST3 export
   carries its own license terms; **unverified**: clack's current license, maintenance and
   extension support are read at step 12 before it is chosen. Step 12's first slice (`sdk/rust`, issue 403)
   is on clap-sys 0.5.0 directly, the binding the Rust host already vendors, so an offline build gains no
   dependency; for the same reason its `#[derive(Params)]` (`oscairn-plugin-derive`) parses `proc_macro` tokens itself
   rather than with syn and quote, and stays optional over the `const` table it derives. clack was
   not evaluated. The crate's `notes` module is the note side of the C++ Engine (`sound-contexts-plugin.hpp`).
4. **Elements and runner (Rust, Slint implementation):** components bound to parameters. A UI
   module is `fn main() { oscairn_ui::run(App) }`. Elements built with it get responsive layout
   helpers, the focus map, theming and the desktop window for free. A C++ plugin with a Rust UI
   crate in its repository is normal; the template does it. Other toolkits use the spec and
   Wayland.
5. **JUCE:** two tiers.
   - **Day one, no change:** a JUCE plugin is a CLAP (through JUCE's CLAP support or
     clap-juce-extensions); it keeps its own window on desktop and gets a generated editor
     on devices, richer if it declares module paths and hints
     ([editing without the plugin's window](../plugin-porting.md#editing-without-the-plugins-window)).
   - **The adapter, `oscairn-juce`:** a small module that reads a JUCE `AudioProcessor`'s
     `AudioProcessorParameter` attributes and groups into module paths, steps and value
     texts, and fills `oscairn.ui` hints (an envelope's parameters by name, as the generated
     editors already recognize), so the generated editor is good without edits. It does not
     turn a JUCE editor into a device UI.
6. **Docs and examples:** new chapters of [the porting guide](../plugin-porting.md) (a plugin
   UI, the channel, modes, input, export), one example per layer, and the reference plugin of
   step 14, a fully custom UI. The existing porting guide is kept current with every step, as
   with every host feature.

### Slint licensing for plugin UIs

From [Slint's terms](https://slint.dev/terms-and-conditions) (read 2026-11-29; the terms are
Slint's to change, and a lawyer's reading is **unverified**: confirm specifics with Slint).
Slint offers three licenses:

- **GPLv3:** copyleft, usable anywhere (desktop and embedded); a program that links Slint
  under it is distributed under GPL terms with its source.
- **Royalty-free (Desktop, Mobile and Web Applications, v2.0):** no fee; requires showing the
  AboutSlint widget or the attribution badge; "The License does not permit the use of the
  Software within Embedded Systems." The page does not require source disclosure under it,
  so a closed-source desktop app may use it.
- **Commercial (paid plans):** covers embedded too, with a royalty per Embedded System and a
  seat per developer; royalties are not owed for "non-commercial projects, personal projects,
  and open source projects."

What that means for a plugin author:

| | Closed source | Open source (GPL-compatible) |
| --- | --- | --- |
| **Desktop** (Oscairn's app, an exported plugin or standalone) | royalty-free license with attribution, or commercial | GPLv3 |
| **A keyboard or other device** | counts as an embedded system, so the royalty-free license does not apply: a commercial license, with the per-system royalty (who owes it, the device maker or the author, is unclear: unverified) | GPLv3, or the open-source exemption where it applies |

So a closed-source plugin whose UI module uses Slint and runs on a keyboard needs a commercial
Slint license or another toolkit; on desktop alone it may use Slint under the free license.
Oscairn's own Slint use is covered by its open, noncommercial status ([rust-ui](../rust-ui.md));
that does not relicense a third-party module's own Slint use.

**What it means for the elements (decided 2026-11-29):** the Slint implementation of the
elements is offered to encourage open source, and a binary that links Slint carries Slint's
terms, so a developer who uses it must respect them: GPLv3 for an open plugin, or their own
Slint license (royalty-free on desktop, commercial for embedded). The SDK's MIT parts
(template, library, headers and the toolkit-neutral spec) stay usable by anyone, closed or
open. That is why the elements are a toolkit-neutral
spec plus a Slint implementation (above): a closed-source author who cannot take the
commercial terms for devices draws the elements in Qt, SDL or their own drawing code from the
spec, or uses their own toolkit. Evaluated and rejected: Slint as the only implementation,
for exactly this reason. A permissively licensed software renderer in the SDK as a Slint-free
implementation of the spec is a possible later step, not planned here.

### 5. Export beyond Oscairn

- **CLAP:** native. The template builds it with the UI embedded (step 9): the SDK implements
  CLAP GUI over the same UI code, in-process in the DAW. Embedding Slint into a host-given
  parent window on macOS, Windows and X11 is **unverified**; step 9 starts with a spike and
  falls back to the plugin's own floating window if it fails. Built (#400): the SDK answers `clap.gui` and checks the
  host's calls; the plugin gives a `gui::Editor`. Embedded is preferred: `cocoa`, `win32`, or `x11` when Linux has a
  `DISPLAY`. Floating is the fallback: on Linux with Wayland alone (`wayland`), for an editor that offers only that,
  and for a host that asks for it; an editor whose `attach` fails makes `set_parent` fail, so the host can create a
  floating one. The spike itself is Oscairn's own DAW plugin (`hosts/plugin-clap`), which draws its Slint UI into
  the host's window (ctest's `plugin-clap-gui`, skipped on Linux without an X display). **Recorded fallback for UI
  modules:** a plugin's UI module is that editor through `gui::Module`, in a floating window of its own process on
  macOS and Linux (passing `suggest_title` as `title` over the wire and reporting its preferred size via
  `Module::with_size`): the SDK stays free of Slint and its license, avoids Slint's one-platform-per-process and
  AppKit main-thread rules inside a DAW, and reuses the runner the shell starts on the device, with `--stdio` in place
  of the engine's socket.
- **VST3 and AU:** through [clap-wrapper](https://github.com/free-audio/clap-wrapper), the
  open wrapper, in the template's build, not by Oscairn's own converter. **VST3 license, fact
  (read 2026-11-29):** the VST 3 SDK was dual-licensed, GPLv3 or Steinberg's free proprietary
  license (which allowed closed-source plugins). Steinberg's SDK repository
  ([github.com/steinbergmedia/vst3sdk](https://github.com/steinbergmedia/vst3sdk)) now says the
  SDK (3.8.x) "is under MIT license" and that "Licensing under GPLv3 and the Steinberg
  proprietary license is no longer available." So a closed-source plugin may export VST3 under
  MIT's terms (keep the notice), with no GPL or AGPL on the plugin, and Oscairn adds none
  ([RFC 0001](0001-license.md#the-plugin-boundary)). **Read 2026-12-28** (step 10): clap-wrapper
  0.18.0 is MIT; the pinned VST 3 SDK (3.8.0) and each of its parts the wrapper compiles are MIT;
  Apple's AudioUnitSDK 1.1.0 is Apache-2.0. The SDK's `VST3_Usage_Guidelines.pdf` governs the name
  and logo: a product that names "VST" shows the VST Compatible logo beside it (packaging, every web
  page, documentation, About box), may not put "VST" in a company name, and credits Steinberg where
  the logo does not fit. An author who pins a pre-3.8 SDK is under the old dual license, which the
  build's license check refuses.
  AU: built on macOS only, with Apple's toolchain and the developer's own signing and
  notarization. Parameters, state and the UI come through the wrapper; the wrapper's limits
  (a fixed parameter list, no rescans on VST3) are why the SDK declares its parameters in one table.
- **Standalone app:** two options.
  - *clap-wrapper's standalone* (MIT, audio and MIDI settings, a window), carrying the
    plugin and its UI. Permissive: no Oscairn code is in it, so the developer's license
    stands.
  - *Oscairn's shell as a one-part standalone:* RFC 0047's wrapper core with the plugin pinned,
    the plugin's UI module as its screen, and Oscairn's engine services (effects, sound
    contexts, the control API, presets). The core is AGPL, so the app is a combined
    work to be distributed with Oscairn's source and notices; the plugin inside stays a separate
    work ([RFC 0001](0001-license.md#the-plugin-boundary)) when loaded as a plugin.
  - **Decided (2026-11-29, reordered):** the **Oscairn-shell standalone comes first** (step 11):
    it gets Sounds, the Library and import for free ([Moving a plugin's Sound](#moving-a-plugins-sound-between-a-performance-a-standalone-plugin-and-a-daw)),
    and its license and source offer are spelled out in the template. clap-wrapper's standalone
    stays, for VST3 and AU's sake and later as the permissive standalone (step 11a).
- **What Oscairn ships vs what the developer builds.** Oscairn ships: the headers, the SDK
  libraries (MIT), the template and its CI, the elements and runner, the wrapper
  configuration, `oscairn-plugin-check` and `oscairn-sign`. The developer builds and
  signs their own binaries per format and platform, supplies Apple and Microsoft signing,
  and (for VST3 and AU) the format trademarks' and licenses' obligations. Oscairn does not
  host builds of other formats and does not require its store: a CLAP, VST3, AU or standalone
  made with the SDK runs without Oscairn.
- **Sounds move between homes** ([below](#moving-a-plugins-sound-between-a-performance-a-standalone-plugin-and-a-daw)).
- **Open and no DRM:** the manifest and signature identify who built a package; they never limit
  what a user may do with it. A UI module may be proprietary, as a plugin may.

### 6. Packaging, signing and versions

- **In the package:** the existing [plugin package](../library-archive.md#plugin-packages)
  gains `ui/<platform>/` beside `<platform>/` and the `ui` manifest block above.
  `oscairn-sign build` signs the UI executable with the plugin's key, over the same ID, version
  and platform, and `oscairn-sign plugin-package` packs it. `oscairn-plugin-check` verifies:
  every listed platform has a module, the module links only the system and bundled libraries
  ([the same rules as plugins](../plugin-porting.md#packages-and-signing)), starts, reports
  its modes, draws a first frame at each mode's `min`, answers `focus` and `adjust` and
  exits on request.
- **Versioning with RFC 0043 (decided):** the UI holds no saved state, so a UI change never
  affects a Performance, and the rule stays that every binary change bumps the plugin's
  version. A UI-only release is a new version published with `--opens-state-from` the previous
  version and no `--sound-changes` ([RFC 0043](0043-moving-sounds-to-newer-plugin-versions.md#progress)),
  so saved sounds move to it without a difference. No separate UI digest: the UI module is
  signed with the build and covered by the same digest.
- **Review and sandbox of third-party UI code on devices:** a module runs as RFC 0022's apps
  do: an unprivileged user outside the `audio` and `input` groups, `no_new_privs`, Landlock
  granting its package folder read-only and a scratch folder, a seccomp filter without
  network, and the same CPU and memory limits and supervisor (a banner-free "this screen
  stopped", switch to the generated editor, restart with backoff, give up after repeated
  failures). It cannot open the control socket: it holds only the two sockets the shell gives
  it, and the shell checks that parameter IDs belong to its plugin instance. Until
  [RFC 0010](0010-plugin-worker-isolation.md) and [RFC 0022](0022-apps-and-requests.md) sandboxing
  is built (step 6 of each), it is as safe as an honest plugin, not a hostile one, and the
  Catalog says so, as the apps' install prompt does. The official repository's review
  of a package covers its UI module like its audio build.

### Moving a plugin's Sound between a Performance, a standalone plugin and a DAW

Decided by the owner, 2026-11-29. A plugin lives in three homes: a part of a Performance, the
Oscairn-shell standalone, and a DAW. A sound made in one should open in the others.

- **The unit that travels is a plain Sound:** one plugin's state, its version, the assets it
  needs, a name and tags, the existing `oscairn.sound` item. A single exported Sound is an
  `.olib` ([archive format](../library-archive.md)) of `kind` `sound` holding one Sound item,
  imported through the one shared import flow (#55). There are no "part presets" (an
  instrument plus its chain) for now.
- **Standalone plugins are needed and live outside Performances.** Their presets are Sounds:
  **Save Sound** and **Open Sound**. Open accepts a Sound file, a Sound from the Library, or a
  Performance; from a Performance it lists the parts and nodes that use **this** plugin and
  imports the chosen one's configuration as a Sound, so a chain with several instrument plugins
  is handled by choosing. A Sound from an older version of the plugin opens through RFC 0043's
  claims (`opensStateFrom`), the same as in a Performance.
- **Into a Performance:** an imported Sound lands in the Library and goes into a part like any
  other. The Part page gets **Export this Sound**: the node's state as a one-Sound `.olib`.
- **In a DAW:** the DAW stores the plugin's state with its project as usual. The plugin's own
  browser offers Save and Open Sound too, and Sound files are listed through CLAP's
  preset-discovery extension where the DAW supports it. Effects work the same way, in the
  DAW's own chain.
- **The standalone that comes first** is the Oscairn-shell one, which gets Sounds, the Library
  and import for free. For plugins built without the Oscairn shell (clap-wrapper's
  standalone, VST3, AU, a DAW), **an MIT library in the SDK reads and writes Sound files**,
  with the same manifest, the same state bytes and the same asset hashes, so a Sound saved
  there imports in Oscairn and the reverse.

**Samples in an exported Sound: include them, or reference them?**

| | Include the samples by default | Reference library packages by id, fetch what is missing |
| --- | --- | --- |
| Size | A big sample set travels in every exported Sound | A small file |
| Sharing | One file works offline and anywhere | Needs the package repository, a network, and the package still existing |
| Duplication | Stored once on import by content hash (an export already names each file `Assets/<hash>/`), so a second Sound with the same samples adds nothing | None |
| Licenses | The asset library's license texts go with the files (`Licenses/<library ID>/`), so a CC BY set carries its attribution | The license stays with the package; the Sound carries a name only |
| Device storage | Hash storage keeps one copy; a one-off import of a large set uses space until removed | Smaller until the packages are fetched |

**Recommendation: include by default** (the owner leans that way, and so do the facts): a
Sound that fails to open for want of a download defeats the point of a file you can hand to
anyone. Content hashes make duplicates free on import; the size cost is the person's to see
before exporting (the export dialog shows the Sound's size).
Override, a size choice only: **Export without samples** writes the manifest's `dependencies` ([package
dependencies](../library-archive.md#package-dependencies), which no reader takes yet) and
asks for the packages by id on import; an import that finds a sample missing says which
package to install, and the Sound stays unloaded until then, never silent.

**Sample licenses (decided 2026-11-29): no restrictions on redistribution, ever, and no
friction.** An exporter cannot know whether a person is sharing a Sound or moving it to another
of their own instruments, so it assumes the best. An export carries every sample silently, with
each asset library's license and attribution files traveling inside as plain data (RFC 0009's
rule, kept in the archive format: no mark keeps files out, nothing warns or asks on export).
**Export without samples** is only a size choice.

## Decisions and recommendations

Decided by the owner, 2026-11-29:

1. A plugin UI may use Oscairn's elements, mix, or be completely custom; all three are first-class.
2. The SDK's template, libraries, headers and toolkit-neutral element spec are MIT, usable by
   anyone; the Slint implementation of the elements is offered to encourage open source, and
   whoever uses it respects Slint's license. Slint's terms for closed-source UI on devices are in
   [Slint licensing](#slint-licensing-for-plugin-uis); the elements are a toolkit-neutral spec
   plus a Slint implementation.
3. A UI-only change bumps the plugin version, and RFC 0043's `--opens-state-from` makes it seamless.
4. Touch-only UIs are allowed on devices; knobs and encoders are encouraged; screen knobs keep
   working by role.
5. A plugin cannot hide the generated editor.
6. Device UIs are Wayland clients of a small compositor in the shell; desktop keeps native windows.
7. Rust and C++ both supported; Rust preferred for new Oscairn-native plugins.
8. A UI may receive the part's performance input, read-only, on the message channel.
9. The standalone app is Oscairn's shell as a one-part standalone first (it gets Sounds, the
   Library and import for free); clap-wrapper's permissive standalone comes later.
10. The unit that travels between homes is a plain Sound; samples travel inside it by default.

Recommended in this RFC and not contradicted: the UI module process (not in the shell, not web);
parameters and gestures through CLAP with rich data on a lossy rate-limited channel; modes with
minimum sizes and the calm fallback line; theme tokens as a file; CLAP native, VST3 and AU through
clap-wrapper; the UI module signed with its build.

## Open questions for the owner

None.

## Steps

Each step stands alone and is useful when built; the first three unblock the most.

| Step | What | Gate |
| --- | --- | --- |
| 1. Open plugin window | The Rust UI's button on the Part page and Routing, calling `window.show` (RFC 0019 step 4's control path) | A JUCE plugin's window opens and closes from the Rust app on macOS without stopping audio |
| 2. SDK template, C++ | The parameter table, hints, state, presets, voice budget, generated editors, `oscairn new`, CI for every platform | A new plugin builds, passes the check, loads in Oscairn with a generated editor and the porting guide's quick start matches it |
| 2a. Layout files | The layout format and its schema in `docs/`, the check's validation, the Rust UI renderer with the shared components | A plugin with a layout file shows its pages on desktop and on the FANTOM-0 without the device UI host; the check refuses an unknown parameter id or element |
| 3. UI modes and the choice | The manifest block, the check, the host's pick, the view toggle, the calm fallback line | A plugin with a mode too large for the Compact test layout falls back with the line and switches by button |
| 4. The UI channel | The extension, the worker and engine paths, rate limits and counters, a test plugin | A plugin floods its channel while audio runs: no late block attributable to it, drops counted |
| 5. Oscairn elements | The toolkit-neutral spec, the Slint implementation bound to parameters, the theme file, the module as a desktop window of its own | A UI built from the elements edits parameters on desktop in its own process and follows a theme change; one element is also drawn from the spec in a second toolkit |
| 6. Input contract | The focus map, `focus`, `activate`, `adjust`, kit components, the view toggle on Back's long press | The UI built from the elements is fully operated by a test script of encoder and button events with no pointer |
| 7. Device host | The shell's small Wayland compositor, sandbox, supervision, budgets, the compositor's cost measured here | The FANTOM-0 shows the reference UI at its profile's size, the module killed mid-play leaves audio untouched and the generated editor opens |
| 7a. Performance input | `oscairn.performance` channel, manifest `inputs`, rate limits | A test UI lights keys from played notes, wheels and transport; flooding it adds no late block |
| 8. Packaging and checks | `ui/` in packages, signing, `oscairn-plugin-check`, the Catalog's labels | A package with a UI module installs, verifies and shows its mode labels |
| 9. UI in the exported CLAP | CLAP GUI over the same UI code, spike first | The UI opens in a DAW's window on macOS and Linux, or the fallback is recorded |
| 10. VST3 and AU | clap-wrapper in the template, license check, CI | Each format loads in a host and keeps automation and state |
| 10a. Sound export and import | Save Sound and Open Sound in the standalone and the plugin's browser, Open from a Performance's parts, Export this Sound on the Part page, preset discovery, the MIT Sound-file library, include-or-reference samples | A Sound saved in a standalone imports in a Performance and in a DAW's plugin and back, with its samples stored once and a missing package named |
| 11. Oscairn-shell standalone | RFC 0047's wrapper core with one plugin pinned, its UI module, Sounds, the Library and import | A plugin runs standalone with audio, MIDI, its UI and Open/Save Sound |
| 11a. clap-wrapper standalone | clap-wrapper's standalone from the template, permissive | A plugin runs standalone through it with audio, MIDI and its UI |
| 12. Rust SDK | The derive macro, a binding chosen, an example | The same plugin in Rust passes the same checks |
| 13. JUCE adapter | `oscairn-juce` | A JUCE plugin gets hints from its parameters without code changes |
| 14. Reference plugin and docs | A fully custom UI instrument and the porting guide's chapters | It runs on desktop, on the FANTOM-0 and exported to CLAP, VST3 and standalone |

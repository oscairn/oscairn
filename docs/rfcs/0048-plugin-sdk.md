# RFC 0048: Plugin SDK: plugins with their own UI on every device, and export beyond Oscairn

Status: proposed, 2026-11-29, from the owner's request of that day; not built. Tracker: #388.
Builds on the plugin windows of [RFC 0019](0019-adaptive-ui.md#plugin-windows) and the generated
editors of [RFC 0011](0011-performance-ui-and-editors.md), the apps of
[RFC 0022](0022-apps-and-requests.md), the workers of [RFC 0010](0010-plugin-worker-isolation.md),
the DAW plugin of [RFC 0047](0047-daw-plugin.md), the license boundary of
[RFC 0001](0001-license.md), the SDK of [RFC 0035](0035-system-base.md) (the OS toolchain, a
different thing) and the publisher's claim of [RFC 0043](0043-moving-sounds-to-newer-plugin-versions.md).

VST is a trademark of Steinberg Media Technologies, Audio Units of Apple and CLAP of u-he and
Bitwig. Oscairn is not affiliated with or endorsed by any of them.

## Progress

Checked when built and tested; the sections below say how. Step issues are made after the
owner's review.

- [ ] 1. Rust UI: Open plugin window on the Part page and in Routing (desktop)
- [ ] 2. SDK template in C++: plugin class, parameters and hints declared once, state, generated editors, CI
- [ ] 3. UI modes in the package manifest, and the host's choice between the plugin's UI and the generated one
- [ ] 4. The UI channel: parameter gestures and the message extension, never blocking audio
- [ ] 5. UI kit and runner: theme tokens, Slint components, a plugin UI as its own process on the desktop
- [ ] 6. Input contract: focus targets, encoder, dial and button events, the way out to the generated editor
- [ ] 7. The device-side host: surface protocol, sandbox, supervision, budgets
- [ ] 8. Packaging, signing and checks for a UI module
- [ ] 9. The same UI inside the exported plugin (CLAP GUI)
- [ ] 10. VST3 and AU through clap-wrapper in the template, CI for each format
- [ ] 11. Standalone app from the same project
- [ ] 12. Rust SDK crate
- [ ] 13. JUCE adapter
- [ ] 14. A reference plugin with a fully custom UI, and the porting guide's new chapters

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
  custom UI shows. The Rust UI has no **Open plugin window** button yet.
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
3. **The legacy window:** a CLAP GUI window, desktop only, as today.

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
editors](0011-performance-ui-and-editors.md#plugin-editors)) and needs no sandbox. It is a
possible later addition, not this RFC's path.

**(b) A UI process rendering into a surface the shell composites.**
Costs one process per open plugin UI and a copy of pixels into the shell. Gets crash isolation
(the shell shows "this screen stopped", switches to the generated editor, restarts the UI),
the same sandbox as apps ([RFC 0022](0022-apps-and-requests.md#sandboxing)), the same
supervision, and the same memory accounting ([RFC 0025](0025-resource-budgets.md)). It is
exactly how RFC 0022 already treats third-party code that draws, and it matches how
[workers](0010-plugin-worker-isolation.md) treat third-party code that makes sound.

**(c) A web-style UI (an embedded renderer).** Familiar to many developers, and a web UI would
also give the network UI of [RFC 0026](0026-network-control-and-web-ui.md) something to reuse.
But an embedded browser engine is hundreds of MB resident and a large attack surface on a
device with limited RAM, and its text, scrolling and animation sit outside Oscairn's theme.
Not shipped in the image. A developer who wants one can still run it inside (b), carrying
their own renderer and paying its declared memory.

**Recommendation: (b).** A plugin's UI is a **UI module**: a native executable in the plugin's
package (`ui/<platform>/<name>`), started by the shell for one plugin instance, speaking two
small protocols: the **surface protocol** (pixels out, input and theme in) and the **UI
channel** (parameters and messages, below). It is a restricted app in RFC 0022's terms, bound
to an instance, so manifest, supervision, sandbox and budgets are reused, not invented.

Details:

- **Surface protocol (`oscairn.surface`, a Unix socket plus shared memory):** the shell sends
  the surface size, scale, theme file and input; the module returns double-buffered frames in
  shared memory with damage rectangles, and the shell composites them as an image in a screen
  of its own (below the top bar, which is always the shell's). It is deliberately simple, since
  the shell is Slint on KMS ([rust-ui](../rust-ui.md)), not a Wayland compositor. RFC 0022
  step 6 plans a Wayland display path for apps; when built, a module may use that instead
  (which is also how a JUCE or X11 editor could show, unverified), and the surface protocol
  stays for modules made with the SDK. The shell paints nothing at rest and only damage when
  something changes, as it does today.
- **Lifetime:** a module runs only while its UI is shown (and a few seconds after, for quick
  switching). All state lives in the plugin (parameters, state extension), never in the UI, so
  killing and restarting it loses at most view state (a selected tab).
- **Never in the audio path:** the module is a process apart from the worker and the engine.
  If it floods, hangs or crashes, audio does not notice. The shell may lower its CPU weight and
  cores as RFC 0039 plans for apps.
- **On desktop:** the same executable runs as an ordinary window of its own (winit), titled
  like a plugin window, so one UI works in the desktop app and on the device. No surface
  protocol is needed there.
- **Cost on the keyboard:** one Slint software-rendered process per open UI, with its memory
  declared in the manifest (`oscairn.memory`-style) and counted by the budgets. Unmeasured;
  step 7's gate measures it on the FANTOM-0 and records the numbers here.
- **Latency:** a touch or an encoder reaches the module in one socket hop from the shell, and a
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
it. The UI kit (below) builds the map and rings automatically from its components; a module that
draws everything itself implements the three calls.

If a module declares no focus map, the device shows its UI as touch-only, says so plainly in the
top bar, and the encoders and screen knobs still work by role; **the Back button's long press
(or the screen's view toggle) always goes to the generated editor**. We choose this over an
overlay of Oscairn's navigation on top of a UI, because an overlay hides the author's pixels and
cannot know what is focusable. The per-device rule stays the owner's: no touch required for any
action, so a touch-only UI is allowed only where the generated editor beside it covers every
action.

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
  that screen gets the generated one. The UI kit's components keep their sizes touchable and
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

### Theming

**Recommendation: use Oscairn's theme by default, and allow fully custom drawing.** The shell
sends the theme as a file of the tokens the Rust UI already has ([design
language](../design-language.md): colors, button styles, rounding, spacing, type sizes), on launch
and on change. The SDK's UI kit components consume them, so a UI built with the kit looks native
and follows the person's theme and a device's density without work. A manifest field
(`"theme": "inherit" | "custom"`) states the choice and is shown in the Catalog. A vocal synth
with an entirely custom look is supported, because the owner's requirement is that its own UI
can be the only UI; the shell's top bar and focus rings in the chrome remain Oscairn's. Custom
UIs are not rejected for ignoring the theme, but get no help with it.

### 4. The SDK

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
   builds on the permissively licensed clap-helpers where that saves code (to verify).
   The template builds, runs `oscairn-plugin-check` and signs, and its CI file covers every
   platform ([RFC 0035's CI template](0035-system-base.md#the-sdk)).
3. **`oscairn-sdk` for Rust:** the same table as a derive macro, on a Rust CLAP binding
   (clack or similar, to be chosen in step 12 after reading their licenses and maintenance).
   The whole host is moving to Rust, so an author in Rust should have the same path. Both
   languages are recommended, C++ first because most plugins and all of JUCE are C++, and
   the headers are C, so any other language can call them.
4. **UI kit (Rust, Slint):** components bound to parameters: knob, slider, tile, tabs, switch,
   envelope and map views, meters, scope and spectrum views fed by channels, and a theme
   global. A UI module is `fn main() { oscairn_ui::run(App) }`. A kit-built UI gets
   responsive layout helpers, the focus map, theming and the desktop window for free. A C++
   plugin with a Rust UI crate in its repository is normal; the template does it. UI in
   another toolkit is allowed through the same two protocols.
5. **JUCE:** three tiers.
   - **Day one, no change:** a JUCE plugin is a CLAP (through JUCE's CLAP support or
     clap-juce-extensions); it keeps its own window on desktop and gets a generated editor
     on devices, richer if it declares module paths and hints
     ([editing without the plugin's window](../plugin-porting.md#editing-without-the-plugins-window)).
   - **The adapter, `oscairn-juce`:** a small module that reads a JUCE `AudioProcessor`'s
     `AudioProcessorParameter` attributes and groups into module paths, steps and value
     texts, and fills `oscairn.ui` hints (an envelope's parameters by name, as the generated
     editors already recognize), so the generated editor is good without edits. It does not
     turn a JUCE editor into a device UI.
   - **A fixed-size JUCE editor on a device** is possible once RFC 0022's display path
     exists (an X11 surface); it would declare one non-responsive mode with a large `min`, so
     it shows only where it fits. Unverified; not promised by this RFC.
6. **Docs and examples:** new chapters of [the porting guide](../plugin-porting.md) (a plugin
   UI, the channel, modes, input, export), one example per layer, and the reference plugin of
   step 14, a fully custom UI. The existing porting guide is kept current with every step, as
   with every host feature.

### 5. Export beyond Oscairn

- **CLAP:** native. The template builds it with the UI embedded (step 9): the SDK implements
  CLAP GUI over the same UI code, in-process in the DAW. Embedding Slint into a host-given
  parent window on macOS, Windows and X11 is **unverified**; step 9 starts with a spike and
  falls back to the plugin's own floating window if it fails.
- **VST3 and AU:** through [clap-wrapper](https://github.com/free-audio/clap-wrapper), the
  open (MIT) wrapper, in the template's build, not by Oscairn's own converter. VST3: its SDK
  was GPLv3 (as [RFC 0047](0047-daw-plugin.md) notes) and Steinberg has since moved it to
  the MIT license: to verify at step 10, since a developer shipping a proprietary plugin needs
  the answer. AU: built on macOS only, with Apple's toolchain and the developer's own
  signing and notarization. Parameters, state and the UI come through the wrapper; the
  wrapper's limits (a fixed parameter list, no rescans on VST3) are why the SDK declares
  its parameters in one table.
- **Standalone app:** two options.
  - *clap-wrapper's standalone* (MIT, audio and MIDI settings, a window), carrying the
    plugin and its UI. Permissive: no Oscairn code is in it, so the developer's license
    stands.
  - *Oscairn's shell as a one-part standalone:* RFC 0047's wrapper core with the plugin pinned,
    the plugin's UI module as its screen, and Oscairn's engine services (effects, sound
    contexts, the control API, presets). The core is AGPL, so the app is a combined
    work to be distributed with Oscairn's source and notices; the plugin inside stays a separate
    work ([RFC 0001](0001-license.md#the-plugin-boundary)) when loaded as a plugin.
  - **Recommendation:** ship the clap-wrapper standalone first, in the template (step 11), as
    it needs no license discussion; offer the Oscairn-shell standalone later as a
    separate target for authors who want Oscairn's services, with the license and source offer
    spelled out in the template. This departs from the request's wording ("using Oscairn's
    engine shell"), so it is an open question.
- **What Oscairn ships vs what the developer builds.** Oscairn ships: the headers, the SDK
  libraries (MIT), the template and its CI, the UI kit and runner, the wrapper
  configuration, `oscairn-plugin-check` and `oscairn-sign`. The developer builds and
  signs their own binaries per format and platform, supplies Apple and Microsoft signing,
  and (for VST3 and AU) the format trademarks' and licenses' obligations. Oscairn does not
  host builds of other formats and does not require its store: a CLAP, VST3, AU or standalone
  made with the SDK runs without Oscairn.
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
- **Versioning with RFC 0043:** the UI does not hold saved state, so a change to it never
  affects a Performance. Proposal: the audio build and the UI module carry separate digests.
  A Performance's `lock` covers the audio build only. A release that changes only the UI is a
  new package revision with the same plugin version and the same `opensStateFrom`, and
  installs without a move or any stale lock. A release that changes the sound changes the
  plugin version as today. (The rule that plugin versions bump with every binary change
  would then apply to the audio build; to confirm.)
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

## Decisions and recommendations

1. UI runs as a UI module process composited by the shell (option b); not in the shell (a), not
   web (c).
2. Parameters and gestures through CLAP; rich data through `oscairn.ui-channel`, lossy,
   rate-limited, never in state.
3. Focus map plus navigation vocabulary is the minimum for "works without touch"; otherwise
   touch-only with one button to the generated editor; no overlay.
4. Modes with minimum sizes; below them the generated editor, with one calm line; the person
   can switch at any size, remembered per device.
5. Theme tokens by default, custom allowed.
6. SDK in C++ first and Rust, a UI kit in Slint, JUCE tiered (day-one CLAP, then the adapter).
7. CLAP native; VST3 and AU through clap-wrapper; a clap-wrapper standalone first, Oscairn-shell
   standalone later.
8. UI module in the package, signed with the plugin; separate digest from the audio build.

## Open questions for the owner

- The standalone's engine: clap-wrapper's (permissive) first, or Oscairn's shell (AGPL) first?
- Separate UI digest and "package revision" for UI-only releases: acceptable against the rule
  that plugin versions bump with every binary change?
- Is touch-only (no focus map) allowed on a device at all, or must the UI declare one to show?
- Should a plugin be able to hide its generated editor (we say no; the author's preference only
  orders them)?
- Is the surface protocol acceptable instead of waiting for a Wayland path, with Wayland as a
  second transport later?
- Which Rust CLAP binding, and is Rust-first for new Oscairn-native plugins desired?

## Steps

Each step stands alone and is useful when built; the first three unblock the most.

| Step | What | Gate |
| --- | --- | --- |
| 1. Open plugin window | The Rust UI's button on the Part page and Routing, calling `window.show` (RFC 0019 step 4's control path) | A JUCE plugin's window opens and closes from the Rust app on macOS without stopping audio |
| 2. SDK template, C++ | The parameter table, hints, state, presets, voice budget, generated editors, `oscairn new`, CI for every platform | A new plugin builds, passes the check, loads in Oscairn with a generated editor and the porting guide's quick start matches it |
| 3. UI modes and the choice | The manifest block, the check, the host's pick, the view toggle, the calm fallback line | A plugin with a mode too large for the Compact test layout falls back with the line and switches by button |
| 4. The UI channel | The extension, the worker and engine paths, rate limits and counters, a test plugin | A plugin floods its channel while audio runs: no late block attributable to it, drops counted |
| 5. UI kit and runner | Theme file, Slint components bound to parameters, the module as a desktop window of its own | A kit-built UI edits parameters on desktop in its own process and follows a theme change |
| 6. Input contract | The focus map, `focus`, `activate`, `adjust`, kit components, the view toggle on Back's long press | The kit UI is fully operated by a test script of encoder and button events with no pointer |
| 7. Device host | The surface protocol, compositing in the shell, sandbox, supervision, budgets, the numbers measured here | The FANTOM-0 shows the reference UI at its profile's size, the module killed mid-play leaves audio untouched and the generated editor opens |
| 8. Packaging and checks | `ui/` in packages, signing, `oscairn-plugin-check`, the Catalog's labels | A package with a UI module installs, verifies and shows its mode labels |
| 9. UI in the exported CLAP | CLAP GUI over the same UI code, spike first | The UI opens in a DAW's window on macOS and Linux, or the fallback is recorded |
| 10. VST3 and AU | clap-wrapper in the template, license check, CI | Each format loads in a host and keeps automation and state |
| 11. Standalone | The clap-wrapper standalone, from the template | A plugin runs standalone with audio, MIDI and its UI |
| 12. Rust SDK | The derive macro, a binding chosen, an example | The same plugin in Rust passes the same checks |
| 13. JUCE adapter | `oscairn-juce` | A JUCE plugin gets hints from its parameters without code changes |
| 14. Reference plugin and docs | A fully custom UI instrument and the porting guide's chapters | It runs on desktop, on the FANTOM-0 and exported to CLAP, VST3 and standalone |

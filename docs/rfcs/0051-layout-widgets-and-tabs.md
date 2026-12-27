# RFC 0051: Custom widgets in layout files, and tabs the host places

Status: proposed, 2026-12-13, from the owner's decisions of that day ([below](#decided-by-the-owner-2026-12-13)); steps
1 to 5 built ([Progress](#progress)). Tracker: #620.
Builds on the layout files of [RFC 0048](0048-plugin-sdk.md#layout-files-a-plugins-screen-as-data)
([format](../layout-file.md)), its focus map and theme tokens ([input](0048-plugin-sdk.md#3-input-on-devices),
[theming](0048-plugin-sdk.md#theming)) and its UI channel ([section 2](0048-plugin-sdk.md#2-the-ui-to-dsp-channel)),
the tab family of the Rust UI ([ui/TABS.md](../../ui/TABS.md)), the hints and views of `oscairn.ui`
([ui.h](../../core/clap-ext/include/oscairn-clap/ui.h)), the plugin windows of
[RFC 0019](0019-adaptive-ui.md#plugin-windows), the DAW plugin of [RFC 0047](0047-daw-plugin.md) and the package
parts of [RFC 0050](0050-packages-with-multiple-part-types.md).

## Progress

Checked when built and tested; the sections below say how.

- [x] 1. Spike and measurements: how an interpreted widget is embedded in the shell's Slint tree, and its cost
      on the FANTOM (binary size, memory, parse and draw time) (#621): the container chosen and measured
      ([Device cost](#device-cost)); the owner set the gates on these numbers ([2026-12-15](#decided-by-the-owner-2026-12-15))
- [x] 2. Tabs the host places: placement by context (Part Edit's pane, a plugin's desktop window, the device's
      sizes), the `bottom` placement, the Settings override (#622)
- [x] 3. Tabs a plugin places: the layout file's `tabs` block (placement per level, more levels, more than one
      side), the first part of layout format version 2 (#623)
- [x] 4. The widget runtime: the contract (version 1), the `@oscairn` widget library, loading, caching,
      limits, fallback, focus stops, theme tokens, accessibility (#624): `ui/src/widgets.rs` and the parameter page
      (`ui/src/params.rs`), behind the `widgets` feature, tested by `ui/src/tests/widget_runtime.rs` (the `ui-widgets`
      ctest)
- [x] 5. The widget check and the rest of layout format version 2: the `widget` element in the schema, the layout check and
      `layout-file.md`; the Rust widget checker run by `oscairn-plugin-check`; widgets in the build part (#625). Built:
      the element in the schema, the C++ `layout.cpp` (deleted in RFC 0049's step 5) and `oscairn_layout`, one set of cases all three answer alike
      (`files.txt`, `layout_docs.py`); the check is the runtime's own compile, audit and trial, run as
      `oscairn-ui --check-widgets` in a child process ([As built](#the-contract-widget-api-version-1)); the deny list
      became an allow list of elements and functions, read through the widget's globals too; a refusal names its file and
      line; it warns of colors the widget's files write and of a change that repaints the whole widget; the plugin check
      runs it on Windows too, where the check limits its own memory by a Job Object
- [ ] 6. Plugin-computed data for widgets: the `oscairn.widget-data` extension (draft) and its plumbing through
      workers; live positions through RFC 0048's UI channel (#626). Built: the extension, read in process and from a
      worker, `widgets.data` in both control layers, the widgets' `data`, the Rust SDK's `FEEDS`, and the plugin
      check refusing a `data` that names no feed ([As built](#data-from-the-plugin)). Left: live positions, which wait for the UI channel (#394)
- [ ] 7. The same widgets in the DAW plugin and in a plugin's own desktop window (#627). Built: the runtime for several
      windows in one process and the loader for a process that is not Oscairn's
      ([The DAW plugin and desktop windows](#the-daw-plugin-and-desktop-windows)), tested headless
      (`ui/src/tests/widget_windows.rs`), and widgets in the DAW plugin's editor with the checker that ships beside it.
      Left: a test of the example widget drawn in the DAW editor's Part Edit, and a plugin's own desktop window, which
      does not exist yet
- [ ] 8. Plugin developer documentation: the layouts and widgets guide, the porting guide's sections, an
      example widget, drift tests (#628). Built: [the widgets guide](../layout-widgets.md), the porting guide's
      "Tabs" and "Custom widgets", the example in the SDK's example instrument (`sdk/rust/examples/sine/Layouts/`),
      the drift test (`ui/src/tests/widget_check.rs`). Left: the SDK template's `Layouts/`

## Problem

Layout files ([RFC 0048](0048-plugin-sdk.md#layout-files-a-plugins-screen-as-data)) let a plugin say which
parameters go on which page and how each is shown, from a closed vocabulary the host draws: `knob`, `slider`,
`drawbar`, `switch`, `list`, `stepper`, `range`, `table`, `detail` and the rich views `fm`, `envelope`, `keymap`
and `waveform`. Two things are missing.

- **Widgets of the plugin's own.** A plugin whose identity is a picture (a vowel space, a wavetable's frames,
  a modulation matrix drawn as a graph, a Leslie's two rotors) cannot draw it: the vocabulary is closed, and the
  next step up is a whole custom UI ([RFC 0048 section 1](0048-plugin-sdk.md#1-how-a-plugins-ui-runs-on-a-device)),
  a separate program that needs the device's Wayland compositor and is far more work for the author.
- **Where the tabs go.** The pages a layout declares are tabs, and today the theme's `tabPlacement` (`top`,
  `side`, `auto`; [ui/TABS.md](../../ui/TABS.md#placement-the-two-forms-on-the-keyboards-screen-2026-11-16))
  decides where they go for every screen alike. Part Edit's pane (#531) wants them along the bottom, a plugin's
  own desktop window wants what fits its shape, and some plugins want to arrange them themselves.

## Decided by the owner (2026-12-15)

On step 1's numbers (#621, #687):

1. **Frame:** a widget's frame must stay under 33 ms (the 30-a-second cap) at Part Edit's pane, else its fallback
   is drawn; the widget check warns when a widget's bound shapes repaint its whole rectangle.
2. **Compile:** never when a page opens: at install or while the shell is idle, the fallback drawn until ready; a
   widget file is at most 16 KiB.
3. **Cache:** 8 compiled definitions.
4. **Repeaters:** about 1,000 elements per widget.
5. **Size:** within the gate (+5.7 MB binary).
6. Before the runtime relies on the cache's limit: confirm whether a dropped definition frees its memory (it does:
   [Device cost](#device-cost)).

## Decided by the owner 2026-12-13

1. **A layout simply declares its pages; the host puts the tabs in the best spot for the context:** along the
   bottom in Part Edit's pane, elsewhere in a plugin's own desktop window, and what fits at the device's sizes.
   A system setting overrides the host's choice. A plugin **may** take control if it wants: custom tab
   placement, several layers, tabs on more than one side. The simple path needs no configuration.
2. **The host holds no plugin-specific material.** Generic views keyed on standard parameter fields (`fm`,
   `envelope`, `keymap`, `waveform`, `drawbar`, `stepper`, `range`) are the host's vocabulary. Each plugin's
   layout lives in its own repository.
3. **Plugin developers ship custom widgets with the layout.** Some stay plugin-specific; some are later
   upstreamed into the host's vocabulary.

## Outcome

- A plugin's layout names a widget file in its own package beside the vocabulary elements. The host draws it
  inside its own pages, themed, reachable by the dial and the knobs, in Part Edit, on the device, in a desktop
  window and in the DAW plugin alike.
- The widget is data the host interprets, never code it runs: it cannot reach files, the network, other
  plugins or the audio path, and a bad one costs at most its own rectangle, which the host replaces with a
  fallback.
- Widgets that need math (a curve through the plugin's own envelope law, a wavetable frame) get the numbers from
  the plugin through a CLAP extension and only draw them.
- A layout that says nothing about tabs gets them where the host thinks best; the person can override that in
  Settings; a plugin that wants its own arrangement declares it.

## Tabs

### The host's placement (step 2)

A layout file declares pages (`pages[]`, unchanged), and the generated editor's pages and tabs come from module
paths or from draft 6's `tab_count`, `tab` and `param_tab`, as now. The host decides where the strips go, by
**context**:

| Context | Placement | Why |
| --- | --- | --- |
| Part Edit's pane (#531) | `bottom` | the chain column is at the left and the top bar above; tabs along the bottom keep the editor's top edge in line with the column and sit by the screen knobs that play them |
| A plugin's own desktop window | `auto` (the larger content area of `top` and `side`) | the person sizes the window; a tall narrow one wants rails, a wide one strips |
| A full-screen plugin page on a device with its knobs under the screen (`screenKnobs` at the `bottom` edge: the FANTOM-07) | `bottom` (#907) | by the screen knobs, and the same place as in Part Edit's pane |
| A full-screen plugin page on another device | `auto`, at the profile's size | as today ([ui/TABS.md](../../ui/TABS.md#placement-the-two-forms-on-the-keyboards-screen-2026-11-16)) |
| The DAW plugin's editor | as a desktop window | it is one ([RFC 0047](0047-daw-plugin.md)) |

`bottom` is new: `TabPages` in `ui/slint/theme.slint` today draws `top` (two strips over the content) and `side`
(two rails at the left). `bottom` draws the strips under the content, the pages' strip lowest (nearest the
knobs), the tabs' strip above it; `auto` stays the choice between `top` and `side` and never picks `bottom` on its
own, since only a context does.

The context's choice is a function of the screen: the shell's `Grid` is told its context (`bottom` while Part Edit's
chain column is beside it or the device's knobs are under the screen, else `auto`) and `params::Screen` reads the placement drawn (`grid-layout`), so every screen
that shows parameter pages gets it without code of its own. (Built so in #622; a plugin's own desktop window does not
exist yet, and a page outside Part Edit's pane gets `auto`, as that window will, but on a device with its knobs
under the screen, #907.)

**The override.** Settings, Appearance (the look page), "Tab placement": **Automatic** (the default), `top`, `side`,
`bottom`, kept in the configuration folder's `tab-placement.txt` ([ui/SETTINGS-APP.md](../../ui/SETTINGS-APP.md) A8).
Automatic takes the theme's `tabPlacement` ([ui/THEME.md](../../ui/THEME.md)) when it names one, else the context's
choice (the theme format keeps `auto`, `top` and `side`, `auto` now meaning the context's). A person who picks a fixed
placement gets it everywhere, over the theme's and the context's choice. A plugin's tabs follow the
setting by default; a plugin whose layout places its tabs itself overrides it (decided by the owner, 2026-12-13).

Without touch nothing changes: the strips are the tab family's ([ui/TABS.md](../../ui/TABS.md#without-touch)),
and `page-prev` and `page-next` step pages wherever the strip is drawn.

### A plugin's own placement (step 3)

A layout file may add a `tabs` block. Nothing in it is required; a file without it gets the host's placement.

```json
"tabs": {
  "levels": [
    { "placement": "left" },
    { "placement": "bottom" }
  ]
},
"pages": [
  { "id": "osc", "title": "Oscillators", "pages": [
      { "id": "osc1", "title": "Osc 1", "elements": [ ... ] },
      { "id": "osc2", "title": "Osc 2", "elements": [ ... ] } ] },
  { "id": "fx", "title": "Effects", "elements": [ ... ] }
]
```

- **Levels.** A page may hold `pages` in place of `elements`, a second level, and those a third. At most three
  levels, at most 16 entries in each (the draft 6 limit, [ui.h](../../core/clap-ext/include/oscairn-clap/ui.h)),
  so a page stays at most three presses away and the check can refuse a deeper file.
- **Placement per level:** `top`, `bottom`, `left`, `right` or `host` (the default: the context's choice for
  the first level, the tab family's rule for the levels under it). Two levels on different sides are allowed
  (pages at the left, tabs at the bottom). Two levels on one side stack, the first level outermost.
- **What it cannot say:** the tabs' look. The strips and rails stay the one tab family, themed
  ([one style](../../ui/TABS.md#the-family-slintthemeslint)); a plugin says where, never how.
- A level whose placement does not fit the surface (rails at the left of a pane too narrow for them) falls back
  to the host's choice for that level, with no message: the pages stay reachable either way.
- The check refuses a `tabs` block with more `levels` than the file's pages have, a placement outside the five,
  or a page with both `elements` and `pages`.

## Custom widgets

### The proposed direction, evaluated

The discussion proposed four parts. This RFC keeps (a), (b) and (d), and drops (c) for now.

**(a) Slint components shipped with the layout, interpreted at run time.** The host already draws everything in
Slint, so a widget written in Slint's language looks like the host's own, uses the same text and anti-aliasing,
runs on the same software renderer on the device, the desktop and the DAW plugin, and costs no second toolkit.
`slint-interpreter` (the same version the UI pins, 1.18.1) compiles a `.slint` file at run time. What the
measurements and a read of the 1.18.1 crates show (all on this project's Mac, an Apple M5 Ultra, release build
with the UI's own profile: opt-level 3, fat LTO, `panic = "abort"`, stripped; the harness is in
[Measurements](#measurements)):

- **Size.** A program with Slint's core and software renderer and nothing else is 5.68 MB on macOS arm64; the
  same with `slint-interpreter` compiling and drawing a widget is 12.89 MB: **+7.2 MB**. On Linux arm64 (the
  FANTOM's architecture, built and run in Docker on the same Mac): 5.84 MB and 13.83 MB, **+8.0 MB**. The shell already links the core and renderer, so the
  delta is what the interpreter adds; the FANTOM's own number is step 1's.
- **Parse time.** The sample widget below (2.3 KB: a path, four handles, a text) compiles in **2.0 to 2.2 ms**
  in a fresh process, about 1.4 ms when the compiler is warm, and 26 ms once, on the first run right after the
  build (cold pages). Creating an instance takes 0.08 to 0.1 ms. On Linux arm64 in Docker: 3.5 to 6 ms fresh (15 ms once), 1.4 ms warm, an instance 0.3 to 0.8 ms.
- **Draw time.** Rendering it at 400 by 200 pixels into an RGB565 buffer, a value changing every frame, takes
  0.06 ms (median of 200 frames); the first frame takes 5 to 6 ms (fonts load once).
- **Memory.** The test program's resident size grows from 13.7 MB (no interpreter) to 26 to 28 MB with the
  compiler having run 1 to 100 times. The compiler's working memory is most of it; step 1 measures what stays
  after a parse on the device.
- **Embedding is not a stable API in 1.18.1.** The way to put a runtime component inside a compiled tree is a
  `ComponentContainer` element fed by a `ComponentFactory`. In 1.18.1 the element exists only in the compiler's
  experimental type registry, `slint::ComponentFactory` is `#[doc(hidden)]` and marked "made public by mistake",
  and the interpreter's `create_embedded` needs its `internal` feature. Two ways that need no unstable API:
  render the widget into a buffer of its own (a `MinimalSoftwareWindow`) and show it as an `Image` in the host's
  tree, forwarding pointer and key events; or interpret the host's page around it as well (rejected: the whole
  page then pays the parse). Rendering into a buffer costs what is measured above plus a copy of the pixels,
  but needs the platform to hand the interpreter a software window instead of a new top-level one, which the
  default backend selector does not offer. **Step 1 is a spike that settles this**: offscreen through a
  platform wrapper, or the experimental container with Slint pinned (as it is) and a test that fails when an
  upgrade breaks it.

  **Step 1 chose the container** (#621): the shell's slot is a `ComponentContainer` (`ui/slint/widgets/on/slot.slint`)
  whose `ComponentFactory` makes each instance with the interpreter's `create_embedded` (`ui/src/widgets.rs`). The
  widget is then an ordinary part of the shell's item tree: the same software renderer pass, partial repaint,
  clipping, scale factor and focus chain, no pixel copy and no second window. The offscreen way needs unstable API too:
  the interpreter's `create_with_existing_window` is behind the same `internal` feature, and a platform wrapper would
  have to wrap Slint's own winit and KMS backends, which are internal crates. What it costs: the `widgets` cargo
  feature turns on Slint's experimental elements for the shell's build (`SLINT_ENABLE_EXPERIMENTAL_FEATURES` in
  `ui/build.rs`, only with the feature) and the interpreter's `internal` feature; Slint stays pinned at `=1.18.1`; the
  ctest `ui-widgets` (all but Windows, also where the feature is off) draws a compiled widget in the headless shell and
  fails when an upgrade breaks the container, the factory or `create_embedded`. Found on the way: the interpreter makes
  public only the properties and callbacks the exported component declares itself, not those it inherits, so the
  contract's `values`, `texts`, `focused` and `stops` must be declared by each widget (the library can only give the
  root to inherit and the types); and inside a component's own bindings `values[0]` must be written `root.values[0]`.
- **What a `.slint` file can do, as data.** It has no loops but repeaters over models, and recursion is
  refused when compiled (a recursive function is reported as a binding loop, measured), as is any binding
  loop. It reads no host state but what the host passes in. But it is not inert by default:
  - **The default file loader reads any path.** `import { X } from "/etc/passwd";` made the compiler open and
    parse `/etc/passwd` (measured; it failed only because the file is not Slint). `@image-url` reads images
    the same way. The host must install its own file loader (`Compiler::set_file_loader`) that serves only the
    widget's own folder and the `@oscairn` library, and refuse everything else.
  - **Some built-in functions and elements reach outside the widget:** `open-url` (a browser), timers
    (`Timer`), popups and menus (new windows), text input and the clipboard, font registration by path, the
    native menu bar and the system tray. The interpreter has no switch for them; the widget check refuses them
    by an allow list ([Security](#security)).

  So (a) is right, with the loader, the allow list and the check below. RFC 0048 ruled out **code** in the
  shell's process; a widget is markup with expressions over values the host gives it, checked against a closed
  list of elements and functions, which is the data side of that line.

**(b) Plugin-computed data, drawn by the widget.** Kept. A widget's language has arithmetic but not the plugin's
laws (an envelope's real segment shapes, a wavetable's frames, a filter's response): the plugin computes those
and the widget draws them, so the picture is the sound's truth and the widget stays small. See
[Data from the plugin](#data-from-the-plugin).

**(c) A data-only declarative widget format.** Dropped for now. A format of shapes bound to parameters (a path
whose points follow parameter values) is a second drawing language to design, check, document and keep in step
with the first. A `.slint` widget restricted by the allow list already is that: declarative, bound to values,
no I/O. Reconsidered only if step 1's device numbers make the interpreter too expensive for a product, in which
case that product compiles widgets out and draws each widget's fallback instead ([Device cost](#device-cost)).

**(d) The plugin's own window as the escape hatch.** Kept, as it is: on the desktop a plugin's CLAP GUI window
([RFC 0019](0019-adaptive-ui.md#plugin-windows)), and on devices RFC 0048's UI module, a process of its own.
Anything a widget cannot do (code, file access, its own animation clock, network) belongs there.

### The widget element

Layout format version 2 adds one element (version 1 files still read, unchanged):

```json
{ "element": "widget",
  "source": "widgets/vowel.slint",          // a file in the widgets/ folder beside this layout
  "component": "VowelSpace",                 // the exported component to draw
  "api": 1,                                  // the widget contract it was written for
  "parameters": [                            // bound in this order: the widget's values[0], values[1], ...
    { "module": "Vowel", "field": "", "index": 0 },
    { "id": 42 } ],
  "data": ["formants"],                      // optional: plugin-computed feeds it draws (below)
  "selection": "operator",                   // optional (#716): the selection or table it shares
  "knobs": [                                 // optional (#736): per entry of `selection`, indices into `parameters`
    [0, 1], [2, 3] ],                        //   the screen knobs play for the chosen entry
  "fallback": { "element": "range", "parameter": { "module": "Vowel", "field": "", "index": 0 },
                "high": { "id": 42 } },      // drawn when the widget cannot be
  "place": { "x": 0, "y": 0, "w": 6, "h": 4 } }
```

- `parameters` are ordinary parameter references, resolved and checked as now, `{i}` included inside a table
  or detail; at most 128 (64 until #716: FM's envelopes with their scaling bind 72).
- `selection` (optional, #716) names a `selection` element (or a table) of the page, whose choice the widget shares:
  a `selection` (`id`, `count` from 1 to 64, `label`) is drawn by the host once, as a row of numbered buttons the
  cursor reaches and a press then the dial, or a touch, chooses on, and is no parameter (not saved, not automated, played by no screen
  knob). A `detail` from it shows the chosen entry's controls, which the knobs under the screen play first.
- `knobs` (optional, #736) names, per entry of the shared `selection`, the indices into `parameters` the screen knobs
  play for the chosen entry; it requires `selection`, has as many entries as the selection, and each index is a bound
  parameter. The knobs follow the selection without a `detail`, after any detail's controls.
- `fallback` is one control, `range`, `label` or `view`, or a list of 1 to 128 of them (#914): it is drawn where
  widgets are compiled out, where the host does not support `api`, where the file fails to compile or breaks its limits at run time. Required, so
  a widget never leaves a hole.
- A widget has no `visible` of its own semantics: it takes the element's `visible` as every element does.

### The contract (widget API version 1)

A widget is a `.slint` file exporting one component that inherits `OscairnWidget` from the host's library:

```slint
import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";
```

**In** (properties the host sets; the widget only reads them):

| Property | Type | What |
| --- | --- | --- |
| `values` | `[float]` | each bound parameter's value, normalized 0 to 1 in `parameters` order |
| `texts` | `[string]` | each one's value text, as the plugin writes it (`params.text`) |
| `steps` | `[int]` | each one's step count (0: continuous), so a widget can snap |
| `waiting` | `[float]` | where a physical control that has not picked the value up sits, or -1 (the hollow handle, [layout-file.md](../layout-file.md#a-physical-control-waiting-to-take-over)) |
| `data` | `[[float]]` | each `data` feed's latest numbers ([below](#data-from-the-plugin)) |
| `names` | `[string]` | each bound parameter's name, in `parameters` order (optional: a widget without it keeps working; #951) |
| `focused` | `int` | the focus stop the cursor is on, or -1 |
| `selected` | `int` | the entry chosen of the selection the widget shares, from 0, or -1 (#716) |
| `width`, `height` | `length` | the rectangle the host gives it; a widget is responsive within it |

`Theme` is a global the library exports and the host keeps current: the tab family's and the grid's colors
(surface, ink, accent, the operator colors, focus), stroke widths, the type sizes, rounding, spacing and the
density, plus the layout's `palette` names. A widget that uses only `Theme` follows every theme and every
device's density without work.

**Out** (callbacks the widget calls; the host acts on them):

| Callback | What the host does |
| --- | --- |
| `set(index, value)` | sets bound parameter `index` to the normalized `value`, through the same path a tile's drag uses (live gains, undo, automation) |
| `begin(index)`, `end(index)` | the parameter's gesture begin and end (`CLAP_EVENT_PARAM_GESTURE_BEGIN/END`) |
| `select(stop)` | moves the cursor to a focus stop (a touch on a handle) |
| `choose(entry)` | chooses an entry of the shared selection for the whole page (#716); taken only in answer to the person, as `set` is |

**Focus stops.** `out property <[Stop]> stops` lists where the cursor can rest: each a rectangle in fractions of the
widget's width and height (0 to 1, so it holds at every size), a label (for the top bar and for accessibility), and what turning a knob on it does: `value`
(a bound parameter's index; the host adjusts it itself, by a step or a hundredth of its range as on a list
row, in a gesture), or `adjust` (the host calls `adjust(stop, delta)` and the widget decides, for a stop that
is not one parameter, such as a 2-D point that moves two). `activate(stop)` is called on a press (ENTER, the
dial's push). The vocabulary is RFC 0048's focus map ([section 3](0048-plugin-sdk.md#3-input-on-devices)):
focus, activate, adjust.

- The dial and the left screen knob move the page's cursor through the page's tiles and, inside a widget,
  through its stops in the order the widget lists them; the right screen knob changes the stop's value. That is
  the generated editor's own split ([the generated parameter page](../plugin-porting.md#the-generated-editor)).
- The host draws the border cursor around the stop's rectangle, in the tab family's one cursor style, so a
  widget never draws a cursor of its own (it may still highlight the focused part, from `focused`).
- A widget with no stops is one stop: its whole rectangle, with `adjust` going to its first bound parameter.
  So a widget always works without touch, and the check warns when it binds more parameters than it has stops
  for, because those are then reachable only on the generated editor.
- The screen knobs' role and priority mapping is unchanged: a widget never takes a parameter off a physical
  control.

**Version.** `api` is an integer. The host supports a range (version 1 only, at first) and draws the fallback
for a version outside it. A version adds properties, callbacks or `Theme` entries; a widget reads what its
version has. The library file is `@oscairn/widget-<api>.slint`, so an old widget keeps importing the version
it was written for, and the host ships every supported version's file.

**Caching.** A compiled widget (`ComponentDefinition`) is kept per plugin id, plugin version, file digest and the
host's own build, for the session, at most 8 of them (the owner, 2026-12-15), least recently used out. An instance
lives while its page is shown. The compiler runs on the UI thread, because a compiled definition cannot leave it,
and never when a page opens: the page draws each widget's fallback and queues the widget, and a timer of the shell's
event loop compiles one queued widget a tick (every 100 ms), tries it (below) and lays the page out again with the
widget in the fallback's place. The timer waits for input to stop
([the compile rule](#the-contract-widget-api-version-1), below). A widget that fails is its fallback for the rest of the session.

**At install (#625).** The shell checks the widgets in the plugin store that have no verdict yet, off the UI thread:
each layout with a widget by its own `--check-widgets` (the check of [the layout check](#the-layout-check)) in a child
process, 5 s a widget file, 256 MiB of memory (RLIMIT_DATA on Linux, the child's footprint read every 20 ms on macOS
and Linux), its stderr kept. It runs after the Library or Settings installs a package, at the first moment after the
shell starts that the person has paused for a second (so a new host build checks every widget again), and when a page
meets a widget with no verdict. The verdicts are kept in the data folder's `widget-checks.json`, by plugin id, version,
file, digest, component and the host's build. A refused widget is said once, in a notice naming it and why, and is its
fallback from then on.

**The compile rule (the owner, 2026-12-15), as built.** A widget is compiled in the shell only with the check's pass for
its exact file and this host's build; without one (a host update not yet checked, a plugin outside the store such as a
built-in one, a check still running) it is its fallback and is never compiled. What passed is compiled ahead of its
page while the shell is idle, up to the cache's 8, so its page draws it at once. The idle compile runs only once the
person has paused for a second (a key, the dial, a knob, a press or a touch on
a parameter page counts). What remains:
a page whose widget was not compiled ahead (a ninth widget) shows the fallback until the next pause, when it is
compiled; it is never compiled while input goes on.

**As built (step 4, #624).** What the first version of the runtime does, beyond the paragraphs above:

- The host compiles the widget through a host file of its own, `export { Theme } from "@oscairn/widget-1.slint";
  export { <component> } from "<source>";`, because an instance's globals are its own and only an exported global
  can be set: the host sets each instance's `Theme` from its theme when the instance is made and again when the theme
  changes. The library's `Theme` names: `background`, `surface`, `raised`, `border`, `ink`, `muted`, `accent`,
  `on-accent`, `focus`, `positive`, `danger`, `operators` (eight colors), `stroke`, `hair`, `radius`, `small`, `body`,
  `title`, `gap`, `pad`, `font-scale`, `spacing`, `dark`. The layout's `palette` sets `accent` (and `on-accent`, black or white
  by the accent's brightness), `positive` and `danger` for its widgets, where the color is `#RRGGBB` and at least 3:1 on the
  theme's background and surface; otherwise, and for every other name, the theme's own is drawn, so the theme's text
  contrast and the cursor's color hold.
- slint-interpreter 1.18.1 makes public only what the exported component declares itself, so a widget declares the
  contract's names it uses (`in property <[float]> values;`, `callback set(int, float);`...) and the host sets and
  handles only those. `adjust(stop, delta)` and `activate(stop)` are callbacks the widget declares and implements;
  the host calls them.
- `OscairnWidget` inherits `Window` with a transparent background: a root that is not a window is wrapped by the
  compiler in one whose background is the style's, which drew an opaque white page behind the widget.
- Each focus stop is a tile of the parameter page (`Control::Stop`), drawn as nothing but the border cursor and an
  accessible node (role slider, the stop's label, the parameter's value text), so the dial, the left screen knob
  and the arrows move through them in the widget's order and the right screen knob changes a `value` stop's
  parameter in a gesture (an `adjust` stop's goes to `adjust`). A press is `activate`, then the dial changes the stop
  as a knob's tile. The widget's `set`, `begin`, `end` and `select` are applied after the event that caused them.
- The stops may move with the values: they are read again when the widget's instance is made, after its inputs change and
  after it asks something, and the page's tiles, cursor and accessible nodes follow. The cursor stays on the stop of the
  parameter it was on, wherever that is listed now; when it is gone, on the stop in its place, and an open gesture or edit
  ends rather than go on to another parameter. The trial checks the stops at each input it gives; while drawn, stops a
  widget may not have (off it, without a label, too many) leave the last good ones.
- A widget can build no text of more than 64 KiB: every text it could join, replace into or write a number as is bounded
  on what it compiled to (`ui/src/widgets/texts.rs`), before it runs, because a text joined to itself doubles without a loop
  and may do so only at a value the trial never gives. A text fed by its own longer self, or digits not written in the
  file, is refused. A plugin's value text reaches a widget cut at 256 bytes. A path's commands written as a text have the
  same limit; those written as elements are bounded by the file.
- `values`, `texts`, `steps`, `waiting` and `focused` follow the page; `data` follows the plugin's feeds ([step 6](#data-from-the-plugin)).
- What a widget compiled to is read before it is tried (the interpreter's object tree, an internal API of the pinned
  Slint, so part of an upgrade's work), until step 5's check does it at install. A widget may not register a font
  (a font is the whole process's, so it would reach the host's own text: refused, not only confined), draw an image
  that is not a regular file of at most 2 MiB in its own folder (no absolute path, no `..`, no symbolic link out; Slint
  loads `@image-url` itself, not through the loader) or from a URL, run a timer, open a popup, a menu or a URL, have
  a `TextInput`, a `FocusScope` or drag and drop, take the keyboard's focus, or grow an array (`ArrayPush`,
  `ArrayInsert`). An image must be a PNG or a JPEG whose header (read before anything decodes it) gives at most
  2048 by 2048 pixels. The elements it can make are counted before any is made: each repeater by the count written
  in the file, an array's length, the contract's (64 parameters, 4,096 numbers a feed) or, for any other array, the
  longest the file writes, multiplied through every level of nesting and of its own components; more than 1,000
  and it is refused. A count not written in the file is unbounded and refused. This was a deny list over
  Slint's built-in names; step 5's allow list ([the widgets guide](../layout-widgets.md#what-a-widget-may-be-made-of))
  replaced it, so a built-in a Slint upgrade adds is refused until it is allowed.
- A widget's `source` is resolved by `oscairn_layout::widget_file` (#702): a path under its own layout folder's
  `widgets/` (`Layouts/widgets/` for the plain layouts, `Layouts/<id>/widgets/` for a plugin's own), and that
  `widgets/` folder is the widget's folder: the loader and the source read serve only regular files whose canonical
  path is in it, so a symbolic link out of it (to another plugin's widgets or anything else), a device or a pipe is
  refused, and an import cannot reach another plugin's files. The Rust layout reader (`oscairn_layout`) reads the
  `widget` element in version 2 files, and the C++ layout.cpp, since deleted, checked it the same (#625).
- A widget changes a parameter only in answer to the person: its `set`, `begin` and `select` are taken while the host
  calls its `adjust` or `activate`, or while one of its own touch areas is pressed (`pressed` is the touch's, which
  the widget cannot set); otherwise they are dropped (`end` always closes a gesture it began). A value that is not a
  finite number is dropped, and a read-only parameter is never set.
- The trial gives the widget every input the host does: each value changing, value texts of 64 characters, step
  counts, a waiting control, the cursor on no stop and then on each; at most 64 stops.
- While drawn, a widget is watched: four times a second the watch takes the next drawn widget, in turn, whose inputs
  changed since it was last checked, counts its elements in the shell's own tree and times a frame of its shadow (the
  same widget alone, at the same size, given the same inputs, repainting only what they changed, as the shell
  does). So the watch costs at most one widget's partial frame each quarter second, whatever the page draws, and
  nothing while nothing changes; a widget whose inputs stay unchanged for 2 s lets its shadow go (its memory) and
  makes it again on the next change. Past either limit it is its fallback for the session. The shell's software
  renderer reports no frame times of its own (Slint 1.18.1's software renderer refuses a rendering notifier), so
  the shell's real frames are not what is timed, and what only the widget's own state changes (a hover, a press)
  is not mirrored in the shadow. Not measured on the FANTOM.
- A page draws at most 8 widgets (the cache's size), and the least recently used definition no page holds is the one
  dropped, so a page's widgets never push each other out; each widget is compiled at most once while its page is
  shown, so no widget is compiled again and again.
- A panic in the widget's code where the host calls it (its compile, trial, instance, inputs, `adjust`, `activate`,
  theme, watch) shows its fallback. A panic cannot be caught in a build that aborts on one (the release profile's
  `panic = "abort"`): such a build draws every widget's fallback, and CMake builds the widgets feature with
  `CARGO_PROFILE_RELEASE_PANIC=unwind`.
- **Known limit of the widgets feature:** a panic inside Slint itself while it lays out or draws a widget's elements,
  or dispatches a touch to them, is not caught: those run from Slint's event loop, not from a call of the host's, and
  the shell has no boundary there short of the whole loop, after which its state could not be trusted. Such a panic
  ends the shell (the engine, a process apart, keeps playing). The audit and the limits keep known causes out, and
  step 5's check runs every widget in a child process before it is installed. A product turns widgets off by building
  without the `widgets` cargo feature (CMake's `OSCAIRN_UI_WIDGETS`, on by default and in the device build since #625): then no
  widget code is in the shell and every widget is its fallback.
- The step 1 probe is built only with the `widget-probe` cargo feature, for measurement builds (CMake's
  `OSCAIRN_UI_PROBE`, off by default); a widgets build without it does not read the `widget-probe` file. Its set
  `edit:<plugin id>[#<page>]` (#734) opens Part Edit on the first part holding that plugin, on its page (the first,
  or `<page>` from 0), and opens it again if it is left, so a script measures a page's frames unattended (values
  change through the control socket's `params.set`); its set `play` shows the Play screen, for the same statistics
  there. The file is in the UI's config folder, which no app reaches.

### Data from the plugin

Two kinds of numbers, two paths, neither new in kind:

- **Derived from parameters** (an envelope's curve through the plugin's own segment law, a filter's response,
  a wavetable frame, a key map's scaling curve): `oscairn.widget-data` (draft 1), a new MIT header in
  `core/clap-ext/include/oscairn-clap/` beside `ui.h`, in the style of `seconds()` and `algorithm()`:
  - `feed_count()` and `feed(index, info)`: each feed's name (the `data` entries of a layout), its maximum length
    (at most 4,096 floats) and whether it follows parameter changes or the plugin's own state.
  - `feed_read(feed_id, float* out, uint32_t capacity) -> uint32_t`, main-thread: the feed's current numbers.
  - The plugin calls a host function `feed_changed(feed_id)` (any thread, lock-free flag) when a feed's numbers
    change; the host reads it on its main thread at most 30 times a second while a widget showing it is open,
    and not at all otherwise.
  For a plugin in a worker ([RFC 0010](0010-plugin-worker-isolation.md)) the read goes over the worker's control
  requests like `params.text` does, bounded in size; a feed that does not answer within the request timeout keeps
  its last numbers.
- **Live positions** (where each voice is on its envelope, a playhead in a sample, an LFO's phase): these come
  from `process()`, so they are RFC 0048's UI channel's `latest-value` channels
  ([section 2](0048-plugin-sdk.md#2-the-ui-to-dsp-channel)), not a second mechanism. A widget names them in
  `data` as it names feeds. The first user planned was the host's FM view (dots along each operator's envelope), which is gone
  (#431, #733: FM draws its operators with widgets of its own); the same channel serves the host's own `envelope` view.

A widget gets each feed as one `[float]` in `data`, in its `data` order. How it reads them (pairs, frames) is
the plugin's and the widget's agreement; the host does not interpret them.

**As built (step 6, #626), feeds only.**

- `core/clap-ext/include/oscairn-clap/widget-data.h`: `feed_count`, `feed`, `feed_read` and the host's `feed_changed`.
  A plugin has at most 16 feeds of at most 4,096 numbers, 16,384 together, so an answer stays within the control
  socket's queue. The host asks for the list once, after `init`; a feed past those limits, unnamed, or with a name or
  an id another has is left out, and a number that is not finite is 0.
- The CLAP host keeps each feed's last numbers and reads the plugin at most 30 times a second, however many ask: a feed
  that follows the parameters whenever it is asked for, one that follows the state only after `feed_changed`. Their
  `revision` is a hash of the numbers, so it holds across a worker's restart, and unchanged numbers are not sent again.
- From a worker a read has 50 ms, not the 30 s an ordinary request has: past it the feed is left out of the answer and its late
  reply is dropped when it comes, so a slow feed neither stops the worker nor is taken for another request's answer.
  Another request to that worker waits for the slow read to end first, as it would for any slow call. In process
  there is no timeout: a plugin that stalls there stalls the control thread, as in any other call.
- `widgets.data` ([control protocol](../control-protocol.md)) asks for up to 16 feeds of a node by name. The parameter
  page asks for what its drawn widgets name, one request at a time, 34 ms after an answer that brought new numbers and
  up to 250 ms after ones that did not; a value that moves makes it 34 ms again. It asks nothing when its page is not
  shown.
- The Rust SDK offers the extension for a plugin with `FEEDS`, answers reads with `MainThread::feed_read` (a slice no
  longer than the host's buffer and the feed's length) and has `Host::feed_changed`. `oscairn-plugin-check` refuses a
  layout whose widget `data` or `led` `feed` names a feed the plugin does not declare.

### Input without touch

As in [The contract](#the-contract-widget-api-version-1): every widget has at least one focus stop, the host's
cursor and knobs do the moving, the widget gets `focused`, `adjust` and `activate`. The plugin check renders each
widget headless and walks its stops with simulated dial turns, so a widget whose stops are empty, off its
rectangle or overlapping is refused before a player meets it. Pointer and touch go to the widget's own
`TouchArea`s, as on any Slint element, and a drag must be bracketed by `begin` and `end`.

### Theming

Widgets read `Theme` and the layout's `palette`, never fixed colors, for anything that should follow the theme;
the check warns on color literals outside `palette` (a warning, because a widget may draw a fixed picture on
purpose, a wood panel). Sizes come from `width`, `height` and `Theme`'s spacing and type sizes, which carry the
device's density, so a widget is drawn at the right physical size on the FANTOM, a laptop and a 4K monitor
without code of its own. The host passes the window's scale factor through the size, as it does to its own
components.

### Accessibility

- Each focus stop has a label, required, which is what the top bar shows for the cursor and what the host
  exposes to the desktop's screen reader as an accessible node (role from its kind, value from the bound
  parameter's text). This matters because a widget drawn into a buffer of its own (step 1's offscreen option)
  has no accessible tree of its own in the host's window; the stops give it one.
- Text sizes come from `Theme`, so the host's larger-text setting reaches widgets.
- The guide asks for meaning not carried by color alone (a selected operator thicker, not only brighter), as
  the host's views do. The check cannot prove it; the guide's checklist says it.

### Security

A widget comes from a package, so it is hostile input ([working rules](../../AGENTS.md)): it must never crash,
hang or leak through the shell. What a widget **can** do: draw within its rectangle from the values, texts, feeds
and theme the host gives it; call `set`, `begin`, `end` and `select` for its own bound parameters; read images
from its own folder. What it **cannot** do: read any other file, open a URL or a window, start a timer, read or
write the clipboard, register fonts, see other parameters, other plugins or the Performance, or reach the audio
path (the shell is a process apart from the engine, so even a hung widget cannot glitch the sound).

Enforced in two places:

- **At install, the widget check** (step 5), a Rust tool `oscairn-plugin-check` runs as a child process with a
  timeout (5 s per file), a memory limit (256 MiB) and its stderr captured:
  - file at most 16 KiB, at most 32 widget files and 2 MiB of images per plugin;
  - compiles with the host's file loader (its own folder and `@oscairn/widget-<api>.slint` only) and
    no diagnostics of error level;
  - an **allow list** over the compiled document, not the text: the elements `Rectangle`, `Path` (and its
    commands), `Text`, `Image` (a package path), `TouchArea`, `Flickable`, the layouts and the
    library's own; the pure built-in functions (math, color, string formatting, array reads). Anything else
    is refused, naming the file, the line and the element or function. The allow list reads the compiler's
    object tree, an internal API of the pinned version, so it is part of a Slint upgrade's work, with a test
    of a refused file per denied item;
  - repeaters over a literal count at most 1,000, paths at most 4,096 commands, at most 1,000 elements once
    instantiated;
  - compiled, instantiated and drawn at its `place`'s size on the profile's screens, within the limits below.
- **At run time, the host:**
  - the same file loader and the same limits (an installed file is checked again if the host's Slint changed);
  - a widget file (and each file it imports) of more than 16 KiB, a widget API version the host does not support,
    or a file that does not compile or does what a widget may not ([As built](#the-contract-widget-api-version-1))
    is its fallback, for the rest of the session; so is a widget that has more than 1,000 elements, repeated ones
    counted, or takes more than 33 ms for a frame at the size it is drawn (Part Edit's pane), in its trial after the
    compile (every input given) or later while it is drawn (its watch) (the owner, 2026-12-15). The page says why,
    calmly, where its message goes ([loading, not alarm](../design-language.md)). A repeater over a count must
    count a written number of at most 1,000, so no count is instantiated before it is refused; one over an array is
    counted as it is made;
  - the arrays the host passes are bounded by the contract (64 parameters, 4,096 floats a feed), so a
    widget's work per frame is bounded by its own source.

A frame cannot be interrupted in the UI thread, and the shell's software renderer reports no frame times of its own:
the run-time limit is the trial above, before the widget is ever drawn in the shell, and the install check is what
keeps a pathological one out. A crash in the interpreter on a checked
file would be a Slint bug; the check's run in a child process is what finds it before the shell does.

### Device cost

Measured on the Mac, above. On the FANTOM, step 1 measures, through the project's device test scripts, a build
of the measurement harness for linux-arm64 with the device's toolchain:

- the shell's binary and image size with and without the interpreter (`widgets` cargo feature);
- resident memory: before a widget, after its compile, after 32 cached;
- compile time of the sample widget and of a 64 KiB stress widget, cold and warm;
- draw time per frame at Part Edit's pane size and at a full page, at 1280 by 720 and scale 1.55, while a
  Performance plays (the audio path's own deadline counters must not move);
- the offscreen option's copy cost per frame.

The numbers go into this section. Gates first proposed: a compile under 20 ms, a frame under 2 ms for a typical
widget, the image within its partition's free space. The owner's gates on step 1's numbers (2026-12-15): a frame
under 33 ms at Part Edit's pane, compiles never when a page opens, a file at most 16 KiB, 8 cached definitions,
about 1,000 elements, the binary's +5.7 MB ([below](#decided-by-the-owner-2026-12-15)). A product whose numbers do not fit
builds the shell without the `widgets` feature and draws each widget's fallback, which is why `fallback` is
required.

**Measured in step 1 (#621), 2026-12-14.** The prototype is the shell itself built with the `widgets` feature
(commit `e6119da4`), its probe (`ui/src/widgets.rs`, run by a `widget-probe` file in the config folder) logging each
step; the sample widget is the ADSR above with four round handles (`ui/tests/fixtures/widgets/adsr.slint`, 2,000
bytes); the stress widget is 65,792 bytes of cells, each a bordered rectangle, a filled bar, a three-point path and
a text bound to the values. The FANTOM-0 test unit (FANTOM-07: four Cortex-A53 cores, 952 MB of RAM, 410 MB
available) ran the device bundle with the feature, ST Final loaded and a four-note chord played 1.5 s on, 0.5 s off
for the 80 s the probe ran; the Mac is an M5 Ultra, the headless shell at 1280 by 720, scale 1.55 (`cargo test
--release --features widgets measure -- --ignored --nocapture`, three runs). Draw times on the unit are the KMS
backend's own frame statistics (render and present, one line per burst; `SLINT_KMS_FRAME_STATS`), frames capped at 30
a second as the profile sets.

| | FANTOM-0 (Cortex-A53) | Mac (M5 Ultra) |
| --- | --- | --- |
| shell binary without / with `widgets` | 19,411,656 / 25,135,352 bytes (**+5.7 MB**) | 17,989,712 / 23,004,016 bytes (+5.0 MB) |
| bundle tarball without / with (gzip; unpacked) | 72,453,335 / 74,777,155 bytes (+2.3 MB; unpacked +5.7 MB); 22 GB free on the unit's root | — |
| resident: shell settled, no widget | 32.9 MB (19.1 MB at the probe's start, before the first frame) | 30.2–30.4 MB (headless) |
| resident: after the first compile | 34.9 MB (+2.0 MB) | 35.8–36.2 MB (+5.6 MB) |
| resident: 32 definitions cached | 76.9 MB (**+44 MB**, about 1.3 MB each) | 78.7–78.9 MB (+48 MB) |
| resident: and the stress widget compiled 6 times, one kept | 130.1 MB (+53 MB) | — |
| compile, sample: first in the process / warm (median of 30) | **22.8 ms / 21.4 ms** (20.8–26.1) | 1.6 ms (4.2 ms once) / 1.2–1.6 ms |
| compile, 64 KiB stress: first / warm (median of 5) | **749 ms / 727 ms** | 28.5–30.2 ms / 26.5–27.1 ms |
| instance (`create_embedded`): sample / stress | 0.4–0.8 ms / 10–12 ms | sample 0.05–0.3 ms; stress not recorded |
| frame, sample at Part Edit's pane, values changing every frame (p50 / p90 / max) | **18.3 / 34.2 / 38.1 ms**, 28.7 frames a second | 1.03–1.06 / 1.14–1.22 / 1.3–2.3 ms (662,384 pixels repainted) |
| frame, sample over the whole page | **33.8 / 35.1 / 38.9 ms**, 28.6 a second | 1.26 / 1.36–1.47 / 1.5–1.7 ms (827,132 pixels) |
| frame, stress at the pane / the page | 66.9 / 84.9 / 99.8 ms, 14.2 a second; 68.1 / 84.2 / 114.7 ms, 13.1 a second | 1.56–1.61 / 1.73–1.94 / 2.0–2.4 ms; 1.69–1.76 / 1.94–2.02 / 2.2–2.6 ms |
| the shell's own frames while settling (for scale) | p50 1.4, p90 17.2, max 21.2 ms | — |
| audio while the probe ran: deadline misses, late, silent blocks, underruns | **0, 0, 0, 0** (the same chords without the probe: 0, 0, 0, 0) | — |

Repeaters: `for i in N: Rectangle` compiles in the same time at any N (1.4 ms on the Mac, 17–21 ms on the unit); what
grows is the instance. On the Mac each element costs about 2.5 to 2.8 KiB resident (100: +0.1 MB, 1,000: +0.8 MB,
10,000: +27 MB, 50,000: +131 MB, 200,000: +486 MB) and the instance and first frame 4 ms, 3 ms, 21 ms, 91 ms and 315 ms. On the
unit (up to 10,000, so as not to press its memory): 100 and 1,000 drew at 22 and 13 ms a frame (p50; max 24 and 57 ms); 10,000 added 10 MB and drew
at 188 ms a frame (p50; max 516 ms).

What the numbers say, for the owner's gates (decision 3):

- **Size: within the gate.** +5.7 MB binary, +2.3 MB compressed; the root file system has 22 GB free.
- **Compile: at the gate for the sample, far over it for a large widget.** 21–23 ms for 2 KB; 0.73 s for 64 KiB,
  which would freeze the UI thread if compiled when a page opens. So the host compiles when the shell is idle (the
  caching paragraph's second option) or at install, and a size limit well under 64 KiB (or a per-file time budget
  in the check, measured on the device class) belongs in step 4.
- **Frame: over the gate on the unit, as the shell's own large repaints are.** The sample's path spans its whole
  rectangle, so each change repaints the pane (or the page): 18 ms at the pane, 34 ms over the page, which holds
  about 29 frames a second under the 30 cap but takes over half of one core. The renderer is the shell's own compiled
  code (the container adds no copy), so the cost should be the area a widget repaints, not its being interpreted;
  unverified, because no compiled equivalent of the widget was measured. For scale, the shell's own frames while it
  settled reached 17–21 ms (p90, max). A 2 ms frame on this unit is a widget that
  repaints a small area (a handle, a bar), not one whose path spans the pane. Proposed instead: a frame under 33 ms
  (the 30-a-second cap) at Part Edit's pane, and the check refusing or warning on widgets whose bound shapes span
  their rectangle; or the owner keeps 2 ms and widgets repaint small areas. Audio did not move either way.
- **Memory: 1.3 MB per cached definition is the surprise.** 32 cached cost 44 MB of the unit's 410 MB available, so
  the cache's limit of 32 is too many for this device: 8 (about 11 MB) is proposed, or a limit in bytes.
- **Repeaters: limit the count.** Memory and frame time grow with the instance (10,000 elements: 10 MB and 188 ms a
  frame on the unit), not the compile; a limit around 1,000 elements per widget keeps a frame near the sample's.

Not measured in step 1: the offscreen option's copy cost (not built, the container was chosen); a compiled
equivalent of the sample widget, to split the draw time between the area and the interpreter; resident size on the
Mac in the real window (only headless); repeaters above 10,000 on the unit.

**A dropped definition frees its memory (#624, 2026-12-15).** The unit's resident size stayed at 140.5 MB after the
probe dropped its definitions, so step 4 measured whether they are freed before relying on the cache's limit: 32
distinct sample definitions compiled, then dropped, six times over, reading the resident size and the allocator's
own count of bytes in use (`cargo test --release --features widgets drop_frees -- --ignored --nocapture`):

| | macOS (M5 Ultra, its malloc) | Linux arm64, glibc (Docker on the same Mac, the build without LTO) |
| --- | --- | --- |
| at the start: resident / in use | 34,448 / 4,925 KiB | 29,828 / 727 KiB |
| 32 cached (each cycle) | resident 78,304–79,072, in use 48,828–48,883 KiB | resident 70,792–70,972, in use 42,901–42,940 KiB |
| the 32 dropped (each cycle) | resident unchanged, in use **4,925 KiB** | resident unchanged, in use **811–843 KiB** |
| after `malloc_trim(0)` | — | resident **30,308 KiB** |

So a definition is freed when the last handle to it goes (in use falls back to where it began; on glibc 116 KiB
over six cycles of 32, the compiler's interned names, not definitions), and the resident size does not grow from
cycle to cycle: the allocator keeps the freed pages and uses them again. glibc returns them only when asked, which
is what the unit showed. So the runtime calls `malloc_trim(0)` on Linux with glibc whenever the cache drops a
definition, and the cache of 8 bounds what is held (about 11 MB on the unit) as well as what is in use.

### Versioning and compatibility

- The layout format goes to version 2 for `widget` and `tabs`. File formats may change freely until the first public
  release ([working rules](../../AGENTS.md)); version 1 stays readable anyway, at no cost.
- The widget API version is separate from the layout format and from Slint's version. A host supports a
  range of widget API versions; it drops one only with a major release, and the fallback covers any host that
  lacks it.
- Slint's language is the risk: a Slint upgrade may refuse or change a file that compiled before. The host pins
  Slint (as it does), every upgrade re-runs the widget check over a corpus (the example widget, the refused-file
  tests, and the widgets of the plugins in the official repository), and the installed widgets are checked
  again on first use after the shell's Slint changed.
- A plugin version that changes a widget is a new plugin version ([plugin versions move with every binary
  change](../plugin-porting.md#packages-and-signing)); widget files live in the build, so they move with it.

### Packaging

Widget files live in a `widgets/` folder beside the layouts that use them (images in its `images/`):
`Layouts/widgets/` for the plain layouts, `Layouts/<plugin id>/widgets/` for a plugin's own folder in a bundle of
several plugins (#699; `widgets` is reserved and never a plugin id's folder). A widget's `source` resolves within its
own layout's folder only, so one plugin's layout cannot reach another plugin's widgets. They are beside the build, as
layout files are, so they are inside the `build` part of an [RFC 0050](0050-packages-with-multiple-part-types.md) package,
covered by its digest and the publisher's signature, and installed with each plugin version. Identical files
across the platforms' build parts are one blob (parts are stored by hash), so shipping them in every build costs
nothing. No new part kind. RFC 0050's limits and path rules apply, and the widget check adds its own above.

### The layout check

`core/layout/rust` (`oscairn_layout::check`) and `docs/layout-file.schema.json` learn version 2 (the `tabs`
block and nested pages came first, in step 3, #623; step 5 adds the rest): the
`widget` element (its fields, its parameter references, a required `fallback` checked as an element, `source`
under its own layout folder's `widgets/`, `api` a whole number) and the `tabs` block (levels, placements, nesting). `check` does
not compile Slint: `oscairn-plugin-check` runs the Rust widget checker for each `widget` element and reports
its `FAIL:` lines under the layout file's name and JSON path, as it does now. The widget checker is Rust (new
components are), lives in `ui/` beside the runtime that shares its loader, allow list and limits, and is built
into the device image only if the device installs packages itself.

### The item picker element

Added 2026-12-19 by [RFC 0052](0052-models-as-library-items.md#the-hosts-model-picker) (#775): a vocabulary
element bound to an item type, not a parameter, that the host draws as one focus stop, in the Library's item row style so it
reads as something that opens a list, and opens as the Library's pick view for that type, the built-in choice first.
The type may be one the plugin's package declares or one a package it depends on declares (waveforms, samples,
impulse responses).

```json
{ "element": "item-picker", "id": "voicing", "type": "org.oscairn.organ.voicing", "label": "Voicing",
  "maxVersion": 1 }
```

It takes a required `id` (unique among the plugin's pickers, so one plugin may have several of one type), `type`,
optional `none` (the built-in choice's name, default `Oscairn`; `None` for a waveform), optional `maxVersion` and `filter` (`{field, param}`: models shown only for the modes they fit), and the fields
every element takes; no `parameter` and no `fallback`. The layout check refuses a `type` neither the plugin's own package
(in a required `library` part) nor a package it depends on declares, and a picker `id` used twice; the rest of its rules, the plugin's
`oscairn.item-choice` callbacks and the control requests are RFC 0052's.

### Upstreaming a widget

A widget that several plugins want becomes vocabulary:

1. Someone opens an issue proposing it, with the widget and the plugins that would use it.
2. It must be keyed on **standard fields**, never one plugin's parameters: the view's parameters are found by
   `oscairn.ui` fields (adding fields to `ui.h` in a new draft where needed), like `fm` and `envelope`.
3. The host implements it as compiled Slint in `ui/slint/` (the widget's source may be the start when its
   license allows; [decision 2](#decided-by-the-owner-2026-12-13)), with tests, and adds its name to the
   `view` names (or a new element kind) in the schema, `core/layout/rust` and `layout-file.md`.
4. Plugins switch their layout to the vocabulary name in their next version and drop the widget file. A host
   too old to know the name refuses the layout at install and draws the generated editor, as for any unknown
   view. The host keeps no copy of any plugin's widget.

### The DAW plugin and desktop windows

One renderer, one contract: the Rust UI is embedded in the DAW's window ([RFC 0047](0047-daw-plugin.md)) and
opens separate windows on the desktop, and both draw layout pages with the same Slint, so a widget is the same
file drawn the same way in Part Edit on the FANTOM, in a plugin's desktop window and inside a DAW. The scale
factor comes through `width`, `height` and `Theme`'s density. Step 7 tests that: the example widget in each of the
three, and the interpreter's file loader in the DAW's process, which must not read the DAW's own files.

As built (#627), ahead of the two windows themselves:

- **Several windows, one runtime.** Each window keeps the widgets its page waits for when another window opens a page,
  every window's page is laid out again when a widget is ready or refused, and a widget takes its own window's theme.
- **The loader ignores its process.** Slint's compiler takes defaults from environment variables. The host sets them
  itself: the style, no fixed scale factor, no experimental syntax, no embedding of resources. With
  `SLINT_EMBED_RESOURCES` set in the DAW's environment, the compiler would read images from any folder, past the audit.
  Imports and images named as files in the DAW's working folder are refused.
- **Tests.** The guide's example in three windows open at once (Part Edit at the FANTOM's size and scale, a desktop
  window at scale 2, an editor's size at 1.25), each compared with the widget drawn alone at that scale; the loader in a
  child process with those variables set and another program's files in its working folder.

- **The DAW plugin's editor.** The plugin is built with widgets. The install check runs the program it is in
  (`current_exe`, or `OSCAIRN_WIDGET_CHECK`), which in a DAW is the DAW, so the editor names the checker that ships
  beside the plugin's binary instead, `oscairn-widget-check` (`hosts/plugin-clap/rust/src/bin/widget_check.rs`, the
  same check as `oscairn-ui --check-widgets`). Without a checker there, as on Windows for now, nothing is checked and
  each widget shows its fallback. ctest `plugin-widget-check` runs that checker from the built bundle with Slint's
  variables set and the DAW's files in its working folder: the guide's example passes, and an import and an image
  from the working folder are refused.

## Plugin developer documentation (step 8)

Written for plugin developers, not for the host's contributors, kept current with each step:

- **`docs/plugin-porting.md`**: its "Layout files" section gets "Tabs" (the host places them; the `tabs` block)
  and "Custom widgets" (when to write one, when to use a vocabulary element, when the plugin's own window), each
  a short summary that links to the guide below. "The plugin's window" says it is the escape hatch.
- **`docs/layout-file.md`**: the format reference gains the `widget` element, the `tabs` block, version 2 and the
  check's new refusals. The schema stays its machine-readable twin.
- **A new guide, `docs/layout-widgets.md`**: "Writing a widget". The contract (in, out, stops, version), the
  `@oscairn` library and `Theme`, data feeds and live positions, the allow list and limits, testing a widget with
  `oscairn-plugin-check` and on the desktop before the device, a checklist (stops cover every bound parameter,
  labels on every stop, theme colors, a fallback that makes sense, meaning not by color alone), and the
  upstreaming process.
- **The example widget**, in the guide and as a test fixture of the check (the host ships no plugin's widget,
  so the fixture is a generic one): an ADSR curve with four handles, like this sketch, to be completed at step 8
  with the library's real names.

```slint
import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";

// Bound: values[0..3] = attack, decay, sustain, release.
export component Adsr inherits OscairnWidget {
    in property <[float]> values;      // declared here: inherited ones are not public (step 1)
    in property <[string]> texts;
    in property <int> focused: -1;
    out property <[Stop]> stops: [
        { x: 0, y: 0, w: 0.25, h: 1, label: "Attack",  kind: "value", index: 0 },
        { x: 0.25, y: 0, w: 0.25, h: 1, label: "Decay",   kind: "value", index: 1 },
        { x: 0.5, y: 0, w: 0.25, h: 1, label: "Sustain", kind: "value", index: 2 },
        { x: 0.75, y: 0, w: 0.25, h: 1, label: "Release", kind: "value", index: 3 },
    ];
    property <length> seg: root.width / 4;
    property <length> ax: root.values[0] * root.seg;
    property <length> dx: root.ax + root.values[1] * root.seg;
    property <length> sy: (1 - root.values[2]) * root.height;
    property <length> rx: root.dx + root.seg + root.values[3] * root.seg;
    Path {
        stroke: Theme.accent;
        stroke-width: Theme.stroke;
        viewbox-width: root.width / 1px;
        viewbox-height: root.height / 1px;
        MoveTo { x: 0; y: root.height / 1px; }
        LineTo { x: root.ax / 1px; y: 0; }
        LineTo { x: root.dx / 1px; y: root.sy / 1px; }
        LineTo { x: (root.dx + root.seg) / 1px; y: root.sy / 1px; }
        LineTo { x: root.rx / 1px; y: root.height / 1px; }
    }
    Text { x: 4px; y: 4px; color: Theme.ink; font-size: Theme.small;
           text: root.focused >= 0 ? root.texts[root.focused] : ""; }
}
```

- **Drift tests:** the guide's contract tables are checked against the library file (`@oscairn/widget-1.slint`)
  by a test that fails when a property or callback is added or renamed without the guide, as the plugins'
  parameter documentation is checked ([working rules](../../AGENTS.md)); the example widget is compiled and
  checked by the widget checker in CI.
- **The SDK template** (RFC 0048 step 2) gets a `Layouts/` folder with one layout and the example widget, so a
  new plugin starts with a working one.

## Measurements

Harness: a scratch Cargo project (not committed) with two binaries on the UI's `Cargo.lock`, Slint 1.18.1 with
`std`, `compat-1-2`, `renderer-software` and `unstable-fontique-011`, the UI's release profile. `base` creates a
compiled component on a `MinimalSoftwareWindow`; `interp` compiles a widget file with
`slint_interpreter::Compiler::build_from_source` *n* times, creates an instance, and renders 200 frames at 400 by
200 into an RGB565 buffer, changing a bound value each frame. The widget is the 2.3 KB envelope sketch above
with fixed tokens in place of the library.

| | macOS arm64 (M5 Ultra) | Linux arm64 (Docker on the same Mac) |
| --- | --- | --- |
| `base`, stripped | 5,676,816 bytes | 5,837,632 bytes |
| `interp`, stripped | 12,893,152 bytes (+7.2 MB) | 13,834,616 bytes (+8.0 MB) |
| compile, fresh process | 2.0–2.2 ms (26 ms once, first run after the build) | 3.5–6 ms (15 ms once) |
| compile, warm (median of 30) | 1.3–1.4 ms | 1.4–1.5 ms |
| instance | 0.08–0.11 ms | 0.3–0.8 ms |
| frame, 400×200 (median of 200; first) | 0.06 ms; 5–6 ms | 0.06 ms; 1.2–3.3 ms |
| resident size, `base` / `interp` | 13.7 MB / 26–28 MB | not measured |

Hostile files, run through the same harness: a recursive function and a binding loop are refused at compile
(reported as binding loops); `import` of `/etc/passwd` made the default loader read and parse it (refused only
because it is not Slint), which is why the host installs its own loader. A repeater over a literal two million
compiled in 1.6 ms; its instantiation and drawing were not measured properly (the harness did not draw it), so
the limit on repeaters above is a proposal, and step 1 tests it.

Not measured: anything on the FANTOM; the embedding options; the compiler's memory after it is dropped. (Step 1's
numbers, on the FANTOM and with the chosen embedding, are in [Device cost](#device-cost).)

## Alternatives considered

- **WASM draw lists.** A plugin ships a WebAssembly module that turns values into a list of shapes the host
  draws. Real code, well sandboxed (fuel and memory limits stop it), portable. But the host would design and keep
  a drawing API, text measurement, hit testing, focus and theming for it, all of which Slint already has; a
  runtime costs several megabytes (an optimizing one) or is slow (an interpreter); and the author writes a
  program for what is mostly a picture. The math that would justify code is what plugin-computed feeds give,
  from the plugin itself. Kept in mind if widgets need logic the language lacks.
- **Bitmaps the plugin renders.** The plugin draws pixels into shared memory and the host shows them. No theme,
  no density (the plugin must render at every scale), no focus or accessibility from the host, and the drawing
  runs in the worker, beside the plugin's audio, on its main thread. It also differs per platform in practice.
  Rejected.
- **Web views.** Hundreds of megabytes resident and a large attack surface on the device; already ruled out by
  [RFC 0048](0048-plugin-sdk.md#1-how-a-plugins-ui-runs-on-a-device). A plugin that wants one uses its own UI
  module.
- **A data-only widget format** ((c) above): a second drawing language beside a restricted Slint that already
  is declarative. Dropped for now.
- **Only the vocabulary, growing it on request.** The host would hold every plugin's picture, against decision
  2, and every new widget would wait for a host release.

## Risks

- **Slint's embedding API and internals.** The container is experimental and the allow list reads internal
  compiler structures. Both are pinned, tested, and part of every Slint upgrade; step 1 picks the path with the
  least of it.
- **The shell's process runs third-party markup.** The allow list, the loader, the limits, the child-process
  check and the run-time fallback are the defense; a Slint bug that crashes on a checked file would still take
  the shell down, so a widget that crashed the check once is never loaded in the shell.
- **Device size and memory**, until step 1 measures them; the `widgets` feature and the fallbacks are the way
  out for a product.
- **Licensing of widget files**: a `.slint` file is the author's text compiled by Slint inside an AGPL program
  that uses Slint under GPLv3. Whether that places any obligation on the widget's author is unverified (no
  lawyer's reading); it is the author's own file, not Slint's or Oscairn's code, and it is not linked into a
  binary of theirs. See [decision 2](#decided-by-the-owner-2026-12-13).

## Decided by the owner (2026-12-13)

1. **A plugin's placement and the person's setting.** A plugin's tabs follow the person's Tab placement setting
   by default. A plugin whose layout places its tabs itself overrides the setting.
2. **Licenses for widget files.** A widget is under the plugin's own license; nothing more is required for the
   plugin's package. A widget's `.slint` file is source text that ships in the package, so it can always be read.
   Upstreaming one into the host's vocabulary needs a license compatible with the host's AGPL (or its author's
   permission).
3. **The device gates.** A compile under 20 ms, a frame under 2 ms and about 8 MB more in the shell binary are
   acceptable on the FANTOM. A smaller product may leave widgets out; there the host draws each widget's
   parameters with its standard elements (the element the parameter would get with no widget, or the one the
   layout names as the widget's `fallback`), so every parameter stays reachable.
4. **Three levels of tabs** (16 entries each) are enough.

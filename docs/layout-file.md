# Layout files: a plugin's screen as data

*RFC 0048, "Layout files: a plugin's screen as data". The format here and its schema are
`docs/layout-file.schema.json`; the reference implementation of the validation is
`core/control/src/layout.cpp` (`oscairn::layoutError`), called by `oscairn-plugin-check` at install
(`core/control/tests/plugin_check.cpp`).*

A plugin may ship a **layout file**: a declarative description of a screen, stored as data in its
package, with no code. The Rust UI renders it with the shared components (Oscairn's elements and the
theme), in the shell's own process, so a layout introduces no crash and needs no sandbox. It is the
middle path between the generated editor (always present) and a plugin's own custom UI: it says which
parameters appear on which page, how they are shown, and where; it never says how to draw a widget —
the host owns drawing and the theme.

A layout file is **one screen mode** ([RFC 0048, "Screen sizes and
fallback"](../rfcs/0048-plugin-sdk.md#screen-sizes-and-fallback)): a `full` or a `compact` mode,
with the minimum screen it works at. A plugin covers the sizes it wants with one file each. A mode
a file does not cover, and every plugin without a fitting file, gets the generated editor.

A layout file is **safe by construction**: it is **validated at install** by `oscairn-plugin-check`,
which refuses a file that is not schema-valid, that references a parameter no module, `oscairn.ui`
field and index of the plugin resolve to, or that names a rich view or a screen mode the host does
not know — **naming the file, the JSON path and the problem**. A valid layout can therefore never
crash the host that draws it.

## Where the files live

A plugin's layout files live in a `Layouts/` folder [beside its build](./plugin-porting.md) — in the
build folder itself when the build is a directory, or in the folder that holds a build file.
`oscairn-plugin-check` finds and checks every `*.json` there. A package carries them inside the
plugin's build, and installs them with it. The UI reads at most 64 of them, by name, and skips a
file over 1 MiB.

The host uses the same format for a page of its own: the PART page of Part Edit (#531) is
`ui/layouts/part.json`, read against the part's settings as parameters (module `Part`, referred to
by id, the key and velocity ranges by their fields of zone 1; `ui/src/part/page.rs`) and checked
by the same validation (`control-layout-check`). Its pages are tabs along the bottom of the pane, a bar docked
flush to the pane's edges: joined cells sharing its width, the selected one filled.

## The format

```json
{
  "format": "oscairn.layout",              // required, exactly this
  "version": 1,                             // required, exactly 1
  "screen": {
    "mode": "full",                         // required: a screen mode the RFC defines ("full" or "compact")
    "min": { "width": 960, "height": 560 }, // required: the smallest screen this file is for
    "grid": { "columns": 12, "rows": 8 }    // optional (12 by 8 when absent): the cells `place` counts in
  },
  "logo": "ui/fm.png",                      // optional: a path to an image in the package
  "palette": { "accent": "#d2e026" },       // optional colors, within the theme's rules
  "pages": [ /* at least one */ ]
}
```

`screen.mode` is `full` or `compact`, the two modes RFC 0048 defines for a plugin's own screen;
`screen.min` is the smallest surface the file lays out; `screen.grid` divides the screen into the
cells an element's `place` counts in (1 to 64 each way).

The format is **strict**: a field this document does not define, at any level, is refused (a
typo is an error, never silently ignored). `palette` maps a name to a color the theme
already allows; the host shows a color it does not know in the theme default. `logo` and an `image`
element's `source` are paths within the plugin's package.

### Pages

```json
{ "id": "operators", "title": "Operators", "elements": [ /* at least one */ ] }
```

`id` and `title` name the page for the host (a page is a tab: one page shows at a time); `elements`
is the page's contents. A page has no other field: a visibility rule belongs on an element.

**How placed controls are drawn.** The rows of cells run down to the last one a page uses, each as high
as the controls on it need, and share the height left: a row of drawbars or upright sliders all of its
share, any other at most a fifth of a tile, so a tall window does not stretch them. A row of buttons and read-only values is one line high. When a
page's rows do not fit the screen, every row of one-row controls (no knob, drawbar or upright slider)
is drawn as a line: each control's name at its left and the control beside it, a slider's or range's
value at the right. A page that still does not fit scrolls. A `label` with a `place` is a heading at
its cells; without one it heads the flowed controls after it.

### Elements

Each element names its kind in `element`. Any element may also carry `id`, `label`, `place` and
`visible`. `place` is `{ "x", "y", "w", "h" }`, whole grid cells from the top left (`x` and `y` from
0, `w` and `h` from 1), and must fit `screen.grid`; an element without `place` is flowed by the host.
A field not listed for the element's kind is refused. A **parameter reference** `"parameter"` is

```json
{ "module": "OP1",     // the parameter's CLAP module path, exact
  "field": "operatorLevel", // its oscairn.ui field name, or "" for a plain parameter
  "index": 1 }         // the field's index: an operator, element or zone, from 1; 0 for the view's own
```

and resolves to one real plugin parameter with the same module, `oscairn.ui` field and index. `field`
is one of the `oscairn.ui` field names `core/clap-ext/include/oscairn-clap/ui.h` defines (an
operator's `operatorLevel`, `ratio`, `fine`, `detune`, `fixed`, `feedback`, the envelope's `attack`,
`decay`, `time1`…`time8`, `rate1`…`rate8`, a map's `keyLow`, `keyHigh`, `breakpoint`, …), or `""`
for a plain parameter. `"{i}"` in `module`, `field` or `index` names a table row (or a detail's
selected row): inside a `table`'s `columns` or a `detail`'s `elements`, `{i}` is the row's number
(1 to the table's `rows`), and the reference must resolve for **every** row, because the table has
one for each.

A reference that module, field and index do not single out (two plain parameters on one module) is
refused at install: the message names each candidate's name and id. Name one by its CLAP parameter
id alone, `{ "id": 42 }`, which takes no `module`, `field` or `index` and must be a parameter the
plugin declares.

| `element` | fields | draws |
| --- | --- | --- |
| `knob`, `slider`, `switch`, `list` | `parameter` (+ optional `label`) | a control of the parameter |
| `drawbar` | `parameter` (+ optional `label`) | a vertical drawbar, as on an organ: a column pulled **down** for more, its minimum at the top and its maximum at the bottom, the fill running down from the top to the handle; `label` names it (an organ's footage, `16'`). Give it a `place` taller than it is wide; a row of them side by side is a drawbar set |
| `stepper` | `parameter` (+ optional `label`) | a whole-number parameter's value between a minus and a plus button; a tap on either steps it by one, a long press repeats, and the dial or screen knobs step it too |
| `button` | `parameter` (+ optional `label`, `icon`) | a two-valued whole-number parameter as one button, lit while on; a press (a tap, or the dial's press) switches it, so a plugin's toggle or an action it takes when the value is set. Its text is `label`, or the parameter's value text when there is none; `icon` (`power` or `edit`) is drawn before the text, alone when `label` is `""`, and a lit `power` button takes the theme's positive color. No screen knob plays a button |
| `range` | `parameter` (the low end), `high` (the high end) (+ optional `label`) | one thin lane with two draggable ends for a parameter pair (a key range, a velocity range); the dial moves the end a press chose, and neither a drag nor the dial takes one end past the other (a screen knob turns the low end alone, stopped at the high end); its text at the right reads the pair, keys as notes (`C-1–G9`) and other pairs as plain numbers |
| `label` | (optional `text`) | static text |
| `image` | `source` | an image from the package |
| `view` | `name` — `fm`, `envelope`, `keymap` or `waveform` | a rich view, one `oscairn.ui` already draws (an FM operator view, an envelope, a key or velocity map, a waveform) |
| `table` | `id`, `rows`, `columns` | a table with one row per `rows`-numbered index (an FM plugin's operators, a sampler's elements or zones); each `columns` entry (`label`, `parameter`) a parameter column bound by `{i}` |
| `detail` | `from` (a `table`'s `id`), `elements` | a panel for the selected table row, its controls bound to that row's parameters (`{i}`) |

A `table`'s `columns` are parameter references (with `{i}`), one per row. A `detail`'s `elements`
are elements of any kind, shown for the selected row, their `{i}` naming that row.

### Visibility rules

Any element may carry `visible`, a rule that shows or hides it, in one of two forms. By a
parameter's value:

```json
{ "element": "knob", "parameter": { "module": "OP1", "field": "operatorLevel", "index": 1 },
  "visible": { "parameter": { "module": "Master", "field": "", "index": 0 }, "value": 1 } }
```

`visible.parameter` resolves like any parameter reference (a rule on a page element may use `{i}`
inside a `table` or `detail`); when `visible.value` is not the referenced parameter's value, the
element is hidden. Or by the selected row of a table on the same page:

```json
{ "element": "detail", "from": "ops", "visible": { "table": "ops", "rows": [1, 2, 3, 4, 5, 6] }, "elements": [ /* ... */ ] }
```

shown only while the selected row of table `ops` is one of `rows` (each from 1 to the table's
`rows`). An element shown for no row at all is a mistake the check refuses (`rows` is not empty).

## The rich views

`oscairn.ui` already draws the rich views, and a layout's `view` names one of exactly those it uses:

- `fm` — an FM operator view, from the parameters whose hints carry it (`OSCAIRN_FIELD_ALGORITHM`
  and the operator fields).
- `envelope` — an envelope (`OSCAIRN_FIELD_ATTACK` … `OSCAIRN_FIELD_RELEASE`,
  `LEVEL_n`/`TIME_n` or `RATE_n`).
- `keymap` — a key or velocity map (`OSCAIRN_FIELD_KEY_LOW` … `OSCAIRN_FIELD_VELOCITY_CURVE`).
- `waveform` — a waveform (`OSCAIRN_ICON_*`).

A host draws a view where the parameter's tile is, beside the tiles; the elements (`knob`, `slider`,
`drawbar`, `switch`, `list`, `stepper`, `button`, `range`) are how the host shows a parameter, the rich
views how it shows a whole family of them.

## A physical control waiting to take over

When a parameter on the page is played by a physical control (a slider, knob or wheel) that has not
picked it up, because the control sits away from the parameter's value, the host draws a **hollow
handle** at the control's position beside the solid handle at the value, on every kind of control:
a drawbar, a slider, a knob (a hollow dot on the arc) and a row of the generated editor's list.
Moving the control to the value takes it over; the hollow handle then goes. A layout file says
nothing about it: the engine reports what waits (`controllers.get`'s `waiting`,
[control protocol](control-protocol.md#requests-and-responses)) and the theme draws the handle.

## Example: an FM-like plugin

Two pages and two screen modes, for a plugin that declares `Algorithm` on the module `Algorithm`
(a `plain` parameter), each operator's `operatorLevel`, `ratio` and `attack` on the modules
`OP1`…`OP8` (each operator's parameters in its own module), and a plain `Output` on `Master`. The
operators page is one row per operator in a table, a detail driven by the selected row, and the FM
operator view; the `Output` knob shows only while `Output` is on (a value rule), and the detail only
while one of the first six operators is selected (a selection rule).

`Layouts/panel.json` (`screen.mode` `full`):

```json
{
  "format": "oscairn.layout", "version": 1,
  "screen": { "mode": "full", "min": { "width": 960, "height": 560 }, "grid": { "columns": 12, "rows": 8 } },
  "logo": "ui/fm.png", "palette": { "accent": "#d2e026" },
  "pages": [
    { "id": "patch", "title": "Patch", "elements": [
        { "element": "view", "label": "Algorithm", "name": "fm" },
        { "element": "knob", "label": "Output",
          "parameter": { "module": "Master", "field": "", "index": 0 },
          "visible": { "parameter": { "module": "Master", "field": "", "index": 0 }, "value": 1 } },
        { "element": "label", "text": "Output is sent to the main port" },
        { "element": "image", "label": "logo", "source": "ui/fm.png" } ] },
    { "id": "operators", "title": "Operators", "elements": [
        { "element": "table", "id": "ops", "rows": 8, "place": { "x": 0, "y": 0, "w": 6, "h": 8 },
          "columns": [
            { "label": "Level", "parameter": { "module": "OP{i}", "field": "operatorLevel", "index": "{i}" } },
            { "label": "Ratio", "parameter": { "module": "OP{i}", "field": "ratio", "index": "{i}" } } ] },
        { "element": "detail", "id": "op-detail", "from": "ops", "place": { "x": 6, "y": 0, "w": 6, "h": 8 },
          "visible": { "table": "ops", "rows": [1, 2, 3, 4, 5, 6] }, "elements": [
            { "element": "slider", "label": "Level",
              "parameter": { "module": "OP{i}", "field": "operatorLevel", "index": "{i}" } },
            { "element": "switch", "label": "Attack",
              "parameter": { "module": "OP{i}", "field": "attack", "index": "{i}" } } ] } ],
  ]
}
```

`Layouts/compact.json` (the second screen mode: the same pages at a smaller minimum, without the
operators detail) is the same `screen` with `"mode": "compact", "min": { "width": 480, "height": 270 }`
and a `patch` page only.

## What the check refuses

For each `Layouts/*.json`, `oscairn-plugin-check` refuses the plugin with a `FAIL:` naming the file,
the JSON path and the problem, when:

- the file is not JSON, its root is not an object, `format` is not `"oscairn.layout"`, or `version` is
  not `1`;
- `screen` is missing, `screen.mode` is not `full` or `compact`, or `screen.min` has a `width` or
  `height` below one;
- `pages` is empty or missing, or a page has no `elements`;
- an element's `element` is not one of `knob`, `slider`, `drawbar`, `switch`, `list`, `stepper`, `button`, `range`,
  `label`, `image`, `table`, `detail`, `view`;
- a `parameter` misses a `module` or `index`, is not an object, names `field` that is not an
  `oscairn.ui` field, or does not resolve — no parameter of the plugin has that module, field and
  index, or (with `{i}`) one of the table's rows misses it; more than one parameter has that
  module, field and index; or an `{ "id" }` reference has other members or an id the plugin lacks;
- a `stepper` or a `button` names a parameter that is not a whole-number one, a `button`'s `icon` is not one the
  host draws, or a `range` misses its `high` end, has the same parameter at both ends, or pairs ends of different
  kinds (a key field with a velocity field);
- a `view` names a rich view other than `fm`, `envelope`, `keymap` or `waveform`;
- a `table` lacks `id`, `rows` (a whole number of one or more) or `columns`, or a `detail` points to
  a `from` that is no table on the page;
- an `image` lacks a nonempty `source`;
- any object has a field the format does not define for it;
- a `place` is not whole cells, has a `w` or `h` below one, or does not fit `screen.grid`;
- a `visible` rule names a table the page lacks, or a row the table does not have.

The schema below is the same set, machine-readable; the check enforces it directly (and the
resolution, which the schema cannot, because it depends on the plugin's parameters), so a plugin
that passes the check carries only layouts the host can draw.

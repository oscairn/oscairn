# Layout files: a plugin's screen as data

*RFC 0048, "Layout files: a plugin's screen as data". The format here and its schema are
`docs/layout-file.schema.json`; the reference implementation of the validation is
`core/layout/rust` (`oscairn_layout::check`), called by `oscairn-plugin-check` at install. The UI reads layouts through it (`oscairn_layout::read`), so the UI draws only
what the check passes.*

A plugin may ship a **layout file**: a declarative description of a screen, stored as data in its
package. Version 2 can also name a plugin-shipped Slint widget, which the host checks and compiles under
its widget contract. The Rust UI renders the file with the shared components (Oscairn's elements and the
theme), in the shell's own process, so a layout introduces no crash and needs no sandbox. It is the
middle path between the generated editor (always present) and a plugin's own custom UI: it says which
parameters appear on which page, how they are shown, and where; for vocabulary elements the host owns
drawing and the theme, while a widget uses [the widget contract](layout-widgets.md#the-contract-widget-api-1).
For a visual catalog of all control `"style"` variants (`switch`, `list`, `slider`) and reusable Slint
primitives in `@oscairn/controls-1.slint`, see the [Plugin UI Kitchen Sink](plugin-ui-kitchen-sink.md).

A layout file is **one screen mode** ([RFC 0048, "Screen sizes and
fallback"](rfcs/0048-plugin-sdk.md#screen-sizes-and-fallback)): a `full` or a `compact` mode,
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
plugin's build, and installs them with it.

A bundle that holds several plugins (one CLAP file with a reverb and a delay, say) gives each plugin
its own folder, `Layouts/<plugin id>/`, named by the plugin's CLAP id:

```
effects.clap/
  Layouts/
    org.example.reverb/reverb.json     the reverb's layouts only
    org.example.delay/delay.json       the delay's layouts only
    shared.json                        every plugin of the bundle without a folder of its own
```

When a plugin's folder exists, its `*.json` files are that plugin's layouts and apply to it alone;
the plain `Layouts/*.json` files are not read for it. A plugin without a folder of its own reads the
plain files, as a bundle of one plugin always does. A plugin id names a folder only when it is one
safe path component: ASCII letters, digits, `.`, `-` and `_`, at most 128 bytes, not ending in a dot
(so not dots only), not a Windows device name (`con`, `nul`, `com1` and the like), and not
`widgets` in any case. A plugin whose id is anything else reads the plain files. An empty folder of
the plugin's own still counts: the plugin then has no layout and gets the generated editor.

The folder's name must match the id exactly, case included, on every platform: macOS and Windows
would open `ORG.EXAMPLE.REVERB/` for `org.example.reverb`, a device would not, so the host compares
names as the folder lists them. A link is never followed: not `Layouts/`, not a plugin's folder,
not a layout file. A linked one is skipped, so one plugin's folder cannot read another's files.

`widgets` is reserved inside `Layouts/`: widget files ([RFC 0051](rfcs/0051-layout-widgets-and-tabs.md#packaging))
sit beside the layouts that use them, in `Layouts/widgets/` for the plain layouts and in
`Layouts/<plugin id>/widgets/` for a plugin's own. A widget element's `source` is a path under its own
layout folder's `widgets/` (`widgets/vowel.slint`), of plain names only (no `..`, `.`, empty part,
`\`, `:`, a name ending in a dot or a space, or a Windows device name), so one plugin's layout cannot
reach another plugin's widgets or anything outside its folder (`oscairn_layout::widget_file`).

`oscairn-plugin-check` checks the plugin's own folder (or the plain files). It refuses a link
anywhere in `Layouts/`, a folder other than `widgets/` whose name cannot be a plugin id, a folder
that is the plugin's id but for case, and a `widgets/` folder in any other case. It warns about a
folder named for an id the bundle does not have, since its files are never read. The lookup is
`oscairn_layout::folder` and `oscairn_layout::files`.

The host uses the same format for a page of its own: the PART page of Part Edit (#531) is
`ui/layouts/part.json`, read against the part's settings as parameters (module `Part`, referred to
by id, the key and velocity ranges by their fields: zone 1's are the part's own, the next eight its lanes';
`ui/src/part/page.rs`) and checked
by the same validation (`layout_check.rs`, in `control-rust`). Its pages are tabs along the bottom of the pane, a bar docked
flush to the pane's edges: joined cells sharing its width, the selected one filled.

## The format

```json
{
  "format": "oscairn.layout",              // required, exactly this
  "version": 2,                             // required: 1, or 2 for nested pages and `tabs`
  "screen": {
    "mode": "full",                         // required: a screen mode the RFC defines ("full" or "compact")
    "min": { "width": 960, "height": 560 }, // required: the smallest screen this file is for
    "grid": { "columns": 12, "rows": 8 }    // optional (12 by 8 when absent): the cells `place` counts in
  },
  "logo": "ui/fm.png",                      // optional: a path to an image in the package
  "palette": { "accent": "#d2e026" },       // optional colors, within the theme's rules
  "tabs": { "levels": [ /* at most three */ ] }, // optional, version 2: where each level of pages puts its tabs
  "pages": [ /* one to 16 */ ]
}
```

`screen.mode` is `full` or `compact`, the two modes RFC 0048 defines for a plugin's own screen;
`screen.min` is the smallest surface the file lays out (the screen's area for the controls: what the
file's own tabs leave, with no message line counted); `screen.grid` divides the screen into the
cells an element's `place` counts in (1 to 64 each way).

The format is **strict**: a field this document does not define, at any level, is refused (a
typo is an error, never silently ignored). `palette` (for the layout's
[widgets](layout-widgets.md#theme); the host's own controls keep the theme's colors) maps a name to a color the theme
already allows (64 colors at most); the host shows a color it does not know in the theme default. `logo` and an `image`
element's `source` are paths within the plugin's package.

### Pages

```json
{ "id": "operators", "title": "Operators", "elements": [ /* at least one */ ] }
```

`id` and `title` name the page for the host (a page is a tab: one page shows at a time); `elements`
is the page's contents. A page has two other fields, `titleFromModule` and `knobs`: a visibility rule belongs on an element.

`titleFromModule` (optional, true or false, false by default; on a page at any level) takes the page's title from the plugin
in place of `title`: the last part of the CLAP module path of the page's first parameter that is not
[hidden](#hidden-parameters), so `Great` for `Stops/Great`. A plugin whose models name their parts differently (an organ's
divisions) lays the pages out once, and each model's names show.

```json
{ "id": "div-0", "title": "Division 1", "titleFromModule": true, "elements": [ /* the division's stops, by id */ ] }
```

The first is in the order of the file, a widget's `parameters` among them; for a page of `pages` it is the first of all under it.
A `visible` rule does not count: a title does not change with a value. The `title` shows where that parameter has no module path or
the page has no such parameter, so give one still. Name the parameters by `id`: a reference by `module` resolves to nothing
once the module has another name. When the modules change, the plugin rescans as for hidden parameters.

`knobs` (optional, version 2, on a page of `elements`) says what the device's screen knobs play while the page shows,
first to last: one to 64 entries, each a `parameter` and an optional `label` that names it on the bar of what the knobs do
in place of the parameter's name.

```json
{ "id": "filter", "title": "Filter", "elements": [ /* ... */ ], "knobs": [
  { "parameter": { "module": "Filter", "field": "cutoff", "index": 0 }, "label": "Bright" },
  { "parameter": { "module": "Filter", "field": "resonance", "index": 0 } } ] }
```

The list is the whole of it: a knob past its end plays nothing and is blank, and neither a `detail` nor a widget's own
`knobs` changes it. Without it the knobs play the page's parameters: the chosen `detail`'s and a widget's mapping first, then
the rest by priority.

In a version 2 file (RFC 0051; a version 1 file has pages of elements only, and still reads) a
page may hold `pages` in place of `elements`: a second level, the page's tabs, and those may hold
`pages` too, a third (the tabs of a tab). At most three levels, and one to 16 pages in each list, so
a page stays at most three presses away. A page has `elements` or `pages`, never both. Tables,
details and their visibility rules are a page of elements' own, at whatever level it is.

```json
"pages": [
  { "id": "osc", "title": "Oscillators", "pages": [
      { "id": "osc1", "title": "Osc 1", "elements": [ /* ... */ ] },
      { "id": "osc2", "title": "Osc 2", "elements": [ /* ... */ ] } ] },
  { "id": "fx", "title": "Effects", "elements": [ /* ... */ ] }
]
```

### Tabs

```json
"tabs": { "levels": [ { "placement": "left" }, { "placement": "bottom" } ] }
```

The `tabs` block is version 2's. Nothing in it is required: a file without it, or a level without a `placement`, gets the host's
placement, which follows the person's Tab placement setting (Settings, Appearance) and otherwise the
screen (along the bottom in Part Edit's pane and on a device with its knobs under the screen; strips on top or rails at the left, whichever leaves the
controls more room, elsewhere). `levels` names the levels in order, the first the pages: at most
three, and no more than the file's pages have. A level's `placement` is `top`, `bottom`, `left`,
`right` or `host`, and a layout that places a level itself takes it over the person's setting
(RFC 0051). `host` means the screen's choice for the first level and, for a level under it, the
side the level over it went to. Levels may be on different sides (pages at the left, their tabs
along the bottom); two levels on one side stack, the first outermost. A placed level that does not
fit the surface (a rail where a rail would be narrower than the theme's, or levels that would leave
the controls less than half the screen across) is placed by the host instead, with no message. A file
says where the tabs go, never how they look: the strips and rails are the host's one tab style,
themed.

Without touch every level is reached as the others are: the dial reads the rows on top and at the
left before the controls and those along the bottom and at the right after them; an arrow off the
controls' edge goes to the row on that side; a press opens the tab under the cursor; the page keys
step through every page of elements in order. On a page with nothing to put the cursor on (labels only)
the dial goes from row to row, and an arrow toward the page goes to the next side that has a row.

**How placed controls are drawn.** The rows of cells run down to the last one a page uses, each as high
as the controls on it need, and share the height left: a row of drawbars or upright sliders all of its
share, any other at most a fifth of a tile, so a tall window does not stretch them. A row of buttons and read-only values is one line high. When a
page's rows do not fit the screen, every row of one-row controls (no knob, drawbar or upright slider)
is drawn as a line: each control's name at its left and the control beside it, a slider's or range's
value at the right; a switch's button is one size at the right edge, whatever the length of its name. A page that still
does not fit scrolls. A row whose controls are all hidden, by their `visible` rules or as
[hidden parameters](#hidden-parameters), takes no room; a row the page puts nothing in is a gap one control high. A `label` with a `place` is a heading at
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
| `range` | `parameter` (the low end), `high` (the high end) (+ optional `label`, `learn`) | one thin lane with two draggable ends for a parameter pair (a key range, a velocity range); the dial moves the end a press chose, and neither a drag nor the dial takes one end past the other (a screen knob turns the low end alone, stopped at the high end); its text at the right reads the pair, keys as notes (`C-1–G9`) and other pairs as plain numbers. `learn` (`true` or `false`; a range of keys with a `place` only) puts a learn button at each end: a press lights it, and the next key played sets that end alone, as does a key tapped on the page's `keyboard`, or the key the dial moves to and a press sets; Cancel leaves the end as it was |
| `keyboard` | `place` (+ optional `label`) | the 128 keys, those in the page's key ranges tinted: the range on the cursor's row (else the first) in the accent, the others fainter. While a range's end is learned the key that would be set is lit, and a tap on a key sets it. It sets nothing otherwise, and no screen knob plays it |
| `patch-jack` | `parameter` (+ optional `label`, `groups`, `dead`) | a jack of a semi-modular synth, compact enough for four across: what is plugged into it is a whole-number parameter's value ([Patch jacks and LEDs](#patch-jacks-and-leds)) |
| `led` | `feed`, `place` (+ optional `label`) | a light a plugin-computed feed drives, an LFO's rate or a gate ([Patch jacks and LEDs](#patch-jacks-and-leds)) |
| `label` | (optional `text`) | static text |
| `image` | `source` | an image from the package |
| `view` | `name` — `fm`, `envelope`, `keymap` or `waveform` | the parameters of a rich view of `oscairn.ui`, drawn as [below](#the-rich-views) |
| `table` | `id`, `rows`, `columns` | a table with one row per `rows`-numbered index (an FM plugin's operators, a sampler's elements or zones); each `columns` entry (`label`, `parameter`) a parameter column bound by `{i}` |
| `detail` | `from` (a `table`'s or `selection`'s `id`), `elements` | a panel for the selected table row, its controls bound to that row's parameters (`{i}`) |
| `widget` | `source`, `component`, `api`, `place`, `fallback` (+ optional `parameters`, `knobs`, `data`, `selection`) | version 2: a widget the plugin ships as a `.slint` file ([Widgets](#widgets)) |
| `selection` | `id`, `count` (+ optional `label`) | version 2: a choice of one of `count` (1 to 64) shared by the page's widgets, details and rules, drawn by the host as one row of numbered buttons (a list past eight) ([A shared selection](#a-shared-selection)) |
| `item-picker` | `id`, `type` (+ optional `none`, `maxVersion`, `filter`; common `label`, `place`, `visible`) | a host-drawn library item chooser bound to one item type, with its built-in choice first ([Item pickers](#item-pickers)) |

A `table`'s `columns` are parameter references (with `{i}`), one per row. A `detail`'s `elements`
are elements of any kind, shown for the selected row, their `{i}` naming that row.

### Widgets

A version 2 file may draw a widget the plugin ships: a `.slint` file the host compiles and draws inside its own page
([RFC 0051](rfcs/0051-layout-widgets-and-tabs.md#the-widget-element); writing one: [the widgets guide](layout-widgets.md)).

```json
{ "element": "widget",
  "source": "widgets/envelope.slint",      // a .slint file under this layout folder's widgets/
  "component": "Envelope",                 // the component it exports: letters, digits, '-' and '_'
  "api": 1,                                // the widget API version it was written for (a whole number from 1)
  "parameters": [                          // optional, at most 128: its values[0], values[1]... in this order
    { "module": "Envelope", "field": "attack", "index": 0 },
    { "module": "Envelope", "field": "release", "index": 0 } ],
  "selection": "operator",                 // optional: the id of a selection or table on the page
  "knobs": [                               // optional (#736): per entry of `selection`, indices into `parameters`
    [0, 1], [2, 3] ],                      //   the screen knobs play for the chosen entry
  "data": [],                              // optional: the names of plugin-computed feeds, at most 16 fed (oscairn.widget-data)
  "fallback": { "element": "view", "name": "envelope" },  // required: drawn wherever the widget cannot be
  "place": { "x": 0, "y": 0, "w": 4, "h": 2 } }           // required
```

`parameters` are references as anywhere else (`{i}` inside a `detail`). `fallback` is one control (`knob`, `slider`,
`drawbar`, `switch`, `list`, `patch-jack`, `stepper`, `button`, `range`), a `label` or a `view`, or a list of 1 to 128 of them, each
checked as that element is (the first one's JSON path is `.../fallback/0`, for a single one too); a widget never leaves
a hole. A single fallback without a `place` is drawn at the widget's. In a list each element is placed as any other on
the page, so give each a `place` inside the widget's (one without is flowed under the placed controls), and a `label`
without a `place` heads only the list's elements after it. All of them are hidden while the widget is drawn:

```json
"fallback": [
  { "element": "drawbar", "label": "16'", "parameter": { "module": "Upper", "field": "", "index": 0 },
    "place": { "x": 0, "y": 0, "w": 1, "h": 2 } },
  { "element": "drawbar", "label": "8'", "parameter": { "module": "Upper", "field": "", "index": 1 },
    "place": { "x": 1, "y": 0, "w": 1, "h": 2 } } ]
```

A host built without widgets, a host that does not support `api`, and a widget that fails the check or a limit while
drawn all draw the fallback. `selection` names a `selection` (or a `table`) on the same page whose choice the widget shares ([A shared selection](#a-shared-selection)).
`knobs` (optional, #736) puts the chosen entry's parameters on the screen knobs without a `detail`: one list per entry
of the `selection` (or `table`) named by `selection`, each a list of at most 128 indices into `parameters`, in the
order the knobs play them. It needs a `selection`, has exactly as many entries as that selection has, and every index
names one of the widget's bound parameters. Changing the selection changes the knobs at once. A `detail` from the same
selection still plays its controls first, then the widget's mapping, then the rest of the page's knobs.

### Patch jacks and LEDs

A `patch-jack` draws one jack: a ring, the jack's name, and under it the value's text from the plugin, which is what the
jack is connected to. The parameter is a whole-number one with a value for each thing that can be plugged in; its
**minimum is nothing plugged in** (`Normalled`), drawn as a hollow gray ring, and any other value fills the ring in a
cable's color. Give it a `place` 4 cells wide and 1 high on a grid of 16 columns for four across.

```json
{ "element": "patch-jack", "label": "Cutoff 1 In", "parameter": { "module": "Patch/Cutoff 1", "field": "", "index": 0 },
  "groups": [ { "label": "LFO", "first": 1 }, { "label": "Envelopes", "first": 3 } ],
  "place": { "x": 0, "y": 5, "w": 4, "h": 1 } },
{ "element": "led", "label": "LFO", "feed": "lfo", "place": { "x": 6, "y": 0, "w": 2, "h": 1 } }
```

- A tap, or the dial's press, opens the list of the parameter's values. The dial moves in it, a press plugs in, Cancel
  leaves the jack as it was. No screen knob plays a jack.
- `groups` is optional: 1 to 64 entries, each a `label` and the value it begins at (`first`), in ascending order. The list
  shows each label over its values, and the dial steps over it. The cable's color is its group's: four of the theme's colors,
  in turn. Values before the first group have no heading. A group that begins past the parameter's last value is not shown.
- `dead` is optional: a whole-number value that represents a dead patch (a cable plugged in carrying no signal), drawn with a
  muted gray ring, filled dot and text instead of a live cable color.
- The list holds up to 64 values; a parameter with more is drawn as a slider.
- In a `detail`, a jack is bound to the selected row with `{i}`, as any control.

An `led` is as bright as the first number of its `feed`: 0 is dark, 1 is lit, and between them it is dimmed. `feed` names one of
the plugin's [data feeds](plugin-porting.md#data-feeds-for-widgets) (`oscairn.widget-data`); no widget is needed, and a
version 1 file may have one. While its page is shown the host asks for the feed up to 30 times a second, so a light should
stay on for at least 50 ms to be seen. It is dark until the feed answers. An `led` takes `visible`, sets nothing, is no
stop of the cursor, and may not be in a `detail`.

### Item pickers

An `item-picker` is a host-drawn library item chooser bound to an item type, not a parameter
([RFC 0052](rfcs/0052-models-as-library-items.md#the-layout-element)). The built-in choice is first;
the host opens the Library's pick view for the type.

```json
{ "element": "item-picker", "id": "reverb", "type": "org.oscairn.effects.reverb-model", "label": "Model",
  "none": "Oscairn", "maxVersion": 1, "filter": { "field": "mode", "param": 12 },
  "place": { "x": 0, "y": 0, "w": 3, "h": 1 } }
```

- `id` is required: 1 to 32 bytes of lowercase letters, digits and `-`, unique among
  the file's `item-picker` elements. The same `id` in another of the plugin's layout files (its compact one) is the same
  picker, so give it the same `type`. Several pickers may name one type.
- `type` is required: a reverse-DNS item type ID, at most 128 bytes, declared by the plugin's package or
  a package it depends on. Oscairn's own `oscairn.` types are not picker types.
- `none` is an optional string of 1 to 32 bytes, default `Oscairn`: the built-in choice's name. A waveform
  picker normally says `None`; NULL from the plugin still means its built-in or none.
- `maxVersion` is an optional whole number from 0 to 4294967295. 0 or absent means any document version;
  otherwise items above it are not offered. It moves with the binary that reads the format.
- `filter` is optional: `{ "field": "mode", "param": 12 }`. `field` is 1 to 32 bytes of lowercase letters,
  digits and `-`; `param` is the CLAP ID of a stepped parameter the plugin declares. An item's `fits.<field>`
  is a whole number or a list of at most 64 whole numbers; no field means every mode. The picker compares
  the parameter's current plain integer value exactly, never its display text, and refuses a non-stepped parameter.
- `label`, `place` and `visible` work as for any element. There is no `parameter` and no `fallback`.

### A shared selection

A `selection` is one choice several elements of a page follow: which operator an FM plugin's operator table, its
envelope widget and its detail show. The host draws it once, where the element is, as a row of numbered buttons (a
list past eight entries), named by its `label`: the cursor reaches it as any control, a press then the dial chooses,
and so does a touch on a button. It is no parameter: it is not saved with the sound, not automated, and
no knob above the screen plays it.

```json
{ "element": "selection", "id": "operator", "count": 8, "label": "Operator", "place": { "x": 0, "y": 0, "w": 12, "h": 1 } },
{ "element": "widget", "source": "widgets/operators.slint", "component": "Operators", "api": 1, "selection": "operator",
  "parameters": [ /* ... */ ], "fallback": { "element": "view", "name": "fm" }, "place": { "x": 0, "y": 1, "w": 6, "h": 7 } },
{ "element": "detail", "from": "operator", "elements": [
  { "element": "knob", "parameter": { "module": "OP{i}", "field": "attack", "index": "{i}" } } ] }
```

Its `id` is one with the page's tables': a `detail`'s `from`, a `visible` rule's `table` and a widget's `selection`
name either, and the entries are numbered from 1 as a table's rows are. A widget that names it is told the entry
chosen and may choose another in answer to the person ([the widgets guide](layout-widgets.md#a-shared-selection)). A
`detail` from it shows the chosen entry's controls, and the knobs under the screen play those first, so they follow the
selection; a widget that maps `knobs` puts the chosen entry's parameters on them too, without a detail. A selection
belongs on its page, not inside a `detail`.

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

### Hidden parameters

A file may refer to any parameter the plugin declares, one that is hidden now (`CLAP_PARAM_IS_HIDDEN`) too: a plugin whose
models have different controls (an organ's stops) lays all of them out in one file and hides those the loaded model does
not have. Neither the check nor the host refuses the file for it, and nothing in the file says it. While a parameter is hidden:

- its control is not drawn, and no cursor, search or screen knob (a page's `knobs` too) reaches it. Flowed controls close up; a placed
  one leaves its cells empty, and a row of cells with nothing else takes no room. A placed `label` stays while its page does;
- a `range` whose `high` is hidden is a slider of its low end; one whose low end is hidden is not drawn;
- a widget keeps its place in `parameters` and its value, but no focus stop is on it; a widget whose bound parameters are all
  hidden is not drawn, nor is its fallback's heading;
- a `visible` rule by its value still holds;
- a page whose controls are all hidden this way, at any level, is not among the tabs, and a page left with no pages goes too. A
  `selection`, a `keyboard` or an `led` alone does not keep a page; an `item-picker`, a widget that binds no parameters, and a control hidden only by its
  `visible` rule do. A page the file itself gives no controls stays. With no page left the host draws the generated editor.

When the plugin hides or shows parameters it calls `clap_host_params.rescan(CLAP_PARAM_RESCAN_INFO)`; the pages are laid out
again, and the page shown, by its title, stays the one shown; where no page has that title now, the one in its place is.

## The rich views

`oscairn.ui` describes the rich views, and a layout's `view` names one of exactly those the plugin uses:

- `fm` — an FM operator view's parameters: every one in a view but a key or velocity map's. The host has no
  drawing of its own for the operators: it shows a tile for each parameter, and an envelope for each operator that
  describes one. A plugin that wants an algorithm diagram or an operator table ships them as [widgets](#widgets), as
  Oscairn FM does.
- `envelope` — an envelope (`OSCAIRN_FIELD_ATTACK` … `OSCAIRN_FIELD_RELEASE`,
  `LEVEL_n`/`TIME_n` or `RATE_n`).
- `keymap` — a key or velocity map (`OSCAIRN_FIELD_KEY_LOW` … `OSCAIRN_FIELD_VELOCITY_CURVE`).
- `waveform` — a waveform (`OSCAIRN_ICON_*`).
- `adsr` — a vocabulary widget ([upstreamed](layout-widgets.md#upstreaming-a-widget) from the guide's
  example): an ADSR envelope curve with four draggable handles, bound to the page's
  `OSCAIRN_FIELD_ATTACK`, `DECAY`, `SUSTAIN` and `RELEASE` parameters. When placed, the host draws it as
  a compiled Slint widget; without a `place`, the parameters are drawn as tiles like the `envelope` view.

A host draws a view where the parameter's tile is, beside the tiles; the elements (`knob`, `slider`,
`drawbar`, `switch`, `list`, `patch-jack`, `stepper`, `button`, `range`) are how the host shows a parameter, the rich
views how it shows a whole family of them. A vocabulary view is a widget the host provides: plugins
that used it as a custom widget switch to the name and drop the file
([the upstreaming process](layout-widgets.md#upstreaming-a-widget)).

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

- the file is not JSON, its root is not an object, `format` is not `"oscairn.layout"`, `version` is
  not `1` or `2`, or a version 1 file has a `tabs` block or nested pages;
- `screen` is missing, `screen.mode` is not `full` or `compact`, or `screen.min` has a `width` or
  `height` below one;
- `pages` is empty or missing or holds more than 16 pages, a page has no `elements`, a page has both
  `elements` and `pages`, or a page of the third level has `pages` (a fourth level);
- a page's `knobs` is in a version 1 file or on a page of `pages`, is not a list of 1 to 64 entries, or an entry has a field
  other than `parameter` and `label`, a `label` that is not a string of at most 256 bytes, or a `parameter` that resolves to none;
- `tabs` has a field other than `levels`, a level has a field other than `placement`, a `placement` is
  not `top`, `bottom`, `left`, `right` or `host`, or `levels` has more than three entries or more than
  the file's pages have levels;
- an element's `element` is not one of `knob`, `slider`, `drawbar`, `switch`, `list`, `patch-jack`, `stepper`, `button`,
  `range`, `keyboard`, `led`, `label`, `image`, `table`, `detail`, `view`, `item-picker`, or `widget` or `selection` in a version 2 file;
- a `widget`'s `source` is not a `.slint` file under its layout folder's `widgets/` of plain names, its `component`
  is not a name, its `api` is not a whole number from 1, it lacks a `place` or a `fallback`, it binds more than 128
  `parameters`, `data` is not a list of names, its `selection` is no selection or table on the page, its `knobs` lacks a
  `selection`, has another number of entries than the selection, or names an index past its bound parameters (or not a
  whole number), or its `fallback` is not a control, a `label` or a `view`, or a list of 1 to 128 of them (or one fails as
  that element would);
- a `selection` lacks `id` or `count` (a whole number from 1 to 64), or is inside a `detail`;
- an `item-picker` lacks a valid `id` or `type`, has an invalid `none` or `maxVersion`, reuses a picker `id`
  in the same file, has a malformed `filter`, or names a filter parameter that is not stepped
  (or does not exist); `parameter` and `fallback` are not fields of this element;
- a `parameter` misses a `module` or `index`, is not an object, names `field` that is not an
  `oscairn.ui` field, or does not resolve — no parameter of the plugin has that module, field and
  index, or (with `{i}`) one of the table's rows misses it; more than one parameter has that
  module, field and index; or an `{ "id" }` reference has other members or an id the plugin lacks;
- a `stepper`, a `button` or a `patch-jack` names a parameter that is not a whole-number one, a `button`'s `icon` is not one the
  host draws, or a `range` misses its `high` end, has the same parameter at both ends, or pairs ends of different
  kinds (a key field with a velocity field);
- a `range`'s `learn` is not `true` or `false`, or is `true` on a range that is not of keys or has no `place`,
  or a `keyboard` has no `place`;
- a `patch-jack`'s `groups` is not 1 to 64 entries of a `label` that is not empty and a whole `first`, each `first` after the
  one before it, or its `dead` is not a whole number;
- an `led` lacks a `feed` or a `place`, or is inside a `detail`;
- a `view` names a rich view other than `fm`, `envelope`, `keymap` or `waveform`;
- a `table` lacks `id`, `rows` (a whole number of one or more) or `columns`, two tables or selections of a page share
  an `id`, or a `detail` points to a `from` that is no table or selection on the page;
- an `image` lacks a nonempty `source`;
- any object has a field the format does not define for it, or gives a key twice;
- a `place` is not whole cells, has a `w` or `h` below one, or does not fit `screen.grid`;
- a `visible` rule names a table (or selection) the page lacks, or a row the table does not have.

A valid file is refused, too, when a `widget`'s `data` or an `led`'s `feed` names a feed the plugin does not declare in
`oscairn.widget-data/draft-1` (`feed "<name>" is not one of the plugin's oscairn.widget-data feeds`): the check loads the
plugin and asks for each name.

Each `widget` of a valid file is then compiled and tried by the widget check, the UI's own runtime run as
`oscairn-ui --check-widgets <layout file>` in a child process (5 s for each widget file, 256 MiB of memory,
its stderr kept). It refuses, with a `FAIL:` naming the layout file, the element's JSON path, the widget file and the
component, then the file and line of the problem (`envelope.slint:12: a widget may not run a timer`; for one of
std-widgets' elements, the line that uses it):

- a widget file (or a file it imports) over 16 KiB, a file outside its `widgets/` folder, a link, or one that does
  not compile or does not export `component`;
- one made of an element or calling a function that is not on the allow list
  ([the widgets guide](layout-widgets.md#what-a-widget-may-be-made-of): no timer, popup, text input, focus, drag and
  drop, std-widgets' elements, fonts, URLs, endless animations), or that draws an image from a URL, from outside its
  folder, over 2 MiB, or not a PNG or JPEG of at most 2048 by 2048 pixels (read from its header);
- one that can make more than 1,000 elements, repeated ones counted through every level, or repeats over a count
  not written in the file;
- one whose focus stops (`stops`) are more than 64, outside its rectangle, unlabeled, of a kind other than `value`
  or `adjust`, or name no bound parameter;
- one whose frame, given every input the host gives it (each value changing, long value texts, the cursor on each
  stop), takes more than 33 ms at its place's share of a 1280 by 720 screen on the computer running the check;
- a `widgets/` folder of more than 32 widget files or 2 MiB of other files (images), or with a link in it.

It warns when a widget binds more parameters than it has focus stops (the rest are reached only on the generated
editor), when its `api` is one the host does not draw (its fallback is drawn), when its files write colors of their own
(`#rrggbb`, `red`, `Colors.red`; each is named with its line), and when a change of one bound parameter repaints the
whole widget (nine tenths of its rectangle or more), which is slow on a device. Without an `oscairn-ui` built
with widgets (this build's, or `OSCAIRN_WIDGET_CHECK` naming one) it warns that the widgets were not checked.

The schema below is the same set, machine-readable; the check enforces it directly (and the
resolution, which the schema cannot, because it depends on the plugin's parameters), so a plugin
that passes the check carries only layouts the host can draw.

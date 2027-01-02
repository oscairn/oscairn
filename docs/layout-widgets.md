# Writing a widget

A plugin's layout file ([layout-file.md](layout-file.md)) draws its parameters with the host's controls and views. When
a picture is the plugin's identity (a vowel space, a wavetable's frames, an envelope with handles of its own), the
plugin can ship a **widget**: a [Slint](https://slint.dev) file the host compiles and draws inside its own page, themed,
reachable by the dial and the knobs, on a desktop and on a device alike ([RFC 0051](rfcs/0051-layout-widgets-and-tabs.md)).
The widget is data the host interprets, never code it runs: it reads only its own folder, sees only the parameters it
binds, and a widget that breaks a rule costs at most its own rectangle, which the host fills with its fallback.

Reach for a vocabulary element first (`knob`, `range`, a `view`): those follow every host feature for free. Write a
widget when none of them draws what the plugin is, and import reusable host-provided primitives (`CurvePlot`,
`ZoneMap`, `Drag`, `DragXY`, `StageCard`, `XYPad`, `StepBar`, `VisualGridPicker`, and more) from
`@oscairn/controls-1.slint` — see the [Plugin UI Kitchen Sink](plugin-ui-kitchen-sink.md) for rendered examples and
copy-paste snippets. A whole custom editor is the plugin's own window, a separate
program ([RFC 0048](rfcs/0048-plugin-sdk.md#1-how-a-plugins-ui-runs-on-a-device)).

## Where the files go

```
Layouts/
  sine.json                 a layout file, "version": 2
  widgets/
    envelope.slint          a widget file
    images/knob.png         its images, if any
```

`Layouts/widgets/` serves the plain layouts; a bundle of several plugins gives each its own
`Layouts/<plugin id>/widgets/` beside `Layouts/<plugin id>/*.json`. A widget imports only the host's library and files in
that folder, and draws images only from it (Slint's own `std-widgets.slint` compiles, but its elements are not on the
allow list below, so a widget that uses one is refused). The files ship in the plugin's build, so they move with its version.

## The element

```json
{ "element": "widget",
  "label": "Envelope",
  "source": "widgets/envelope.slint",
  "component": "Envelope",
  "api": 1,
  "parameters": [
    { "module": "Envelope", "field": "attack", "index": 0 },
    { "module": "Envelope", "field": "release", "index": 0 } ],
  "fallback": { "element": "view", "name": "envelope" },
  "place": { "x": 0, "y": 0, "w": 4, "h": 2 } }
```

`parameters` binds the widget's `values[0]`, `values[1]`... in order (at most 128). `fallback` is one control, a
`label` or a `view`, or a list of 1 to 128 of them, each with its own `place`: the host draws it wherever the widget
cannot be drawn (a host built without widgets, one that does not support `api`, a widget refused by the check or by a
limit while drawn), so a widget never leaves a hole. Make it a fallback that still lets the person play the sound. The full format: [layout-file.md](layout-file.md#widgets).

## The contract (widget API 1)

A widget file imports the host's library and exports one component that inherits `OscairnWidget`:

```slint
import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";
export component Envelope inherits OscairnWidget { ... }
```

Declare in your component each name of the contract you use (`in property <[float]> values;`,
`callback set(int, float);`): only a component's own declarations are public, and the host sets and handles only what
the widget declares.

### In

What the host sets; the widget only reads them.

| Property | Type | What |
| --- | --- | --- |
| `values` | `[float]` | each bound parameter's value, normalized 0 to 1, in `parameters` order |
| `texts` | `[string]` | each one's value text, as the plugin writes it |
| `steps` | `[int]` | each one's step count (0: continuous), so a widget can snap |
| `waiting` | `[float]` | where a physical control that has not picked the value up sits (0 to 1), or -1 |
| `data` | `[[float]]` | the latest numbers of each of the element's `data` feeds, in that order ([Data feeds](#data-feeds)) |
| `names` | `[string]` | each bound parameter's name, in `parameters` order (optional: a widget without it keeps working) |
| `focused` | `int` | the focus stop the cursor is on, or -1 |
| `selected` | `int` | the entry chosen of the page's selection the widget shares, from 0, or -1 when it shares none ([A shared selection](#a-shared-selection)) |

The widget's `width` and `height` are the rectangle the host gives it: draw relative to them.

### Data feeds

A widget has arithmetic but not the plugin's laws. Numbers the plugin computes (an envelope's curve through its own segment
law, a filter's response, a wavetable's frame) come as **feeds**: the plugin offers them by name with
`oscairn.widget-data` ([porting guide](plugin-porting.md#data-feeds-for-widgets)), the element names the ones it draws
(`"data": ["curve", "response"]`, at most 16), and the widget reads them as `data[0]`, `data[1]`. What the numbers mean is
between the plugin and its widget.

```slint
in property <[[float]]> data;
for i in 64: Rectangle {
    x: parent.width * i / 64;
    y: parent.height * (1 - root.data[0][i]);
    width: 2px; height: 2px; background: Theme.accent;
}
```

- A feed is empty until the plugin first answers, and a number past its end reads as 0: draw something sensible then.
- The host asks for the feeds while the widget's page is shown: up to 30 times a second while they or the page's values
  change, less often (every 250 ms at most) while they do not. A feed that does not answer in time keeps its last numbers.
- A feed holds up to 4,096 numbers and a widget at most about 1,000 elements, so a repeater over the feed itself
  (`for v in root.data[0]`) is refused by the check. Count to what you draw (`for i in 64`) and index the feed.
- The check gives every feed 4,096 changing numbers, so a widget too slow with its feeds full is refused.
- `oscairn-plugin-check` refuses a layout whose `data` names a feed the plugin does not declare.

Positions that move with the sound (a voice's place on its envelope, a playhead) are not feeds; the channel for them
([RFC 0048](rfcs/0048-plugin-sdk.md#2-the-ui-to-dsp-channel)) is not built yet (#394). `waiting` above is the
physical-control wait indicator, not a plugin feed.

### Out

What the widget calls; the host acts on it.

| Callback | What the host does |
| --- | --- |
| `set(int, float)` | sets bound parameter `index` to the normalized value, as a control's drag does (undo, automation) |
| `begin(int)` | begins a gesture on bound parameter `index`: call it when a drag starts |
| `end(int)` | ends that gesture: call it when the drag ends or is canceled |
| `select(int)` | moves the cursor to a focus stop (a touch on a handle) |
| `choose(int)` | chooses entry `index` (from 0) of the selection the widget shares, for the whole page; one it lacks is dropped |

The host takes `set`, `begin`, `select` and `choose` only while the person is touching one of the widget's `TouchArea`s
or while the host is calling `adjust` or `activate`: a widget never changes a parameter or the selection on its own. A value that is not a finite
number is dropped, and a read-only parameter is never set.

### Called by the host

| Callback | When |
| --- | --- |
| `adjust(int, int)` | a knob turned on an `adjust` stop: the stop, and the steps turned |
| `activate(int)` | a press (ENTER, the dial's push) on a stop |

### Focus stops

Without touch, the dial and the left screen knob move the cursor through the page and, inside a widget, through its
**stops**, in the order the widget lists them; the right screen knob changes the stop's value. A widget lists them in
`out property <[Stop]> stops`; the host draws the cursor around each (a widget draws no cursor of its own, but may
highlight `focused`) and makes each an accessible node named by its label.

| Field | Type | What |
| --- | --- | --- |
| `x` | `float` | the stop's left edge, a fraction of the widget's width (0 to 1) |
| `y` | `float` | its top edge, a fraction of the height |
| `w` | `float` | its width, a fraction of the widget's width |
| `h` | `float` | its height, a fraction of the height |
| `label` | `string` | its name, required: the top bar and a screen reader say it |
| `kind` | `string` | `"value"`: the host steps bound parameter `index` itself; `"adjust"`: the host calls `adjust` |
| `index` | `int` | the bound parameter it names |

With bound parameters, a widget that lists none gets one stop, its whole rectangle, on its first parameter; with no bound
parameters it gets none. The stops may follow the values (a handle's stop where the handle is), and may come and go: the
cursor stays on the parameter it was on. Keep every stop inside the widget at every value; one that is not is refused by
the check, or leaves the last good stops while the widget is drawn. The check warns when it binds more parameters than it has stops. A parameter no stop reaches is
available only on the generated editor.

### A shared selection

Several widgets of a page can show one choice: which operator an FM plugin's operator table and its envelope widget
show. The layout declares it once, as a `selection` element (`id`, `count`, `label`), and each widget that shares it
names it in its `selection` ([layout-file.md](layout-file.md#a-shared-selection)):

```json
{ "element": "selection", "id": "operator", "count": 8, "label": "Operator", "place": { "x": 0, "y": 0, "w": 12, "h": 1 } },
{ "element": "widget", "source": "widgets/envelope.slint", "component": "Envelope", "api": 1, "selection": "operator",
  "parameters": [ /* every operator's envelope, eight values each */ ],
  "knobs": [ /* per operator, the indices into parameters the screen knobs play */ ],
  "fallback": { "element": "view", "name": "envelope" }, "place": { "x": 0, "y": 1, "w": 12, "h": 6 } }
```

- The host draws the selection, once, as a row of numbered buttons where the element is placed (a list past eight
  entries). The cursor reaches it as any control, and a press then the dial, or a touch, chooses, so the choice works
  without touch and without any widget.
- A widget reads `selected` (from 0) and draws the entry chosen: bind every entry's parameters and index into `values`
  by it (`values[selected * 8 + k]`). Its `adjust` stops then change the chosen entry's parameters: a knob on the
  stop calls `adjust`, and the widget sets the parameter of the entry chosen.
- A widget may choose: `choose(n)` in a touch or in `activate` (a press on a stop), so a press on an operator's stop
  can choose that operator. The choice reaches the host's row and every widget sharing it.
- The selection is not a parameter: not saved with the sound, not automated, and no screen knob plays it. A `detail`
  from it (`"from": "operator"`, its controls bound with `{i}`) shows the chosen entry's controls, and the knobs under
  the screen play those first, so they follow the selection. A widget can instead map the chosen entry's parameters
  onto the screen knobs without a detail, with `knobs`: one list per selection entry of indices into its `parameters`
  (`"knobs": [[8, 9], [10, 11], ...]`); the knobs follow the choice, after any detail's controls and before the rest of
  the page's knobs ([layout-file.md](layout-file.md#widgets)).
- The check tries the widget with each entry chosen, as it does with each stop focused.

### Theme

`Theme` is a global the host keeps current with its theme and the device's density. Use it for every color and size
that should follow the theme, and the widget looks right on every theme and screen without work of its own.

The layout's `palette` sets `accent` (`on-accent` follows it), `positive` and `danger` for its widgets, as `#RRGGBB`. A color
under 3:1 against the theme's background or surface is not used on that theme: the theme's own is.

| Name | Type |
| --- | --- |
| `background` | `color` |
| `surface` | `color` |
| `raised` | `color` |
| `border` | `color` |
| `ink` | `color` |
| `muted` | `color` |
| `accent` | `color` |
| `on-accent` | `color` |
| `focus` | `color` |
| `positive` | `color` |
| `danger` | `color` |
| `operators` | `[color]` |
| `stroke` | `length` |
| `hair` | `length` |
| `radius` | `length` |
| `small` | `length` |
| `body` | `length` |
| `title` | `length` |
| `gap` | `length` |
| `pad` | `length` |
| `font-scale` | `float` |
| `spacing` | `float` |
| `dark` | `bool` |

## Limits

The check refuses a widget past the file, image, element, parameter, stop and frame limits below. The host also draws only
the first eight widgets on one page; later ones draw their fallback with a message.

| Limit | At most |
| --- | --- |
| Bytes in a widget file, and in each file it imports | 16384 |
| Widget files in a `widgets/` folder | 32 |
| Bytes of other files (images) in a `widgets/` folder | 2097152 |
| Bytes in one image | 2097152 |
| Pixels in one image (PNG or JPEG, read from its header) | 4194304 |
| Elements a widget can make, repeated ones counted through every level | 1000 |
| Bytes in a text the widget builds (a path's `commands` too) | 65536 |
| Bytes in a value text it is given (a longer one is cut) | 256 |
| Bound parameters | 128 |
| Focus stops | 64 |
| Milliseconds for a frame at the widget's size | 33 |
| Widgets on one page | 8 |

### What a widget may be made of

The check allows only these, wherever they come from, and refuses anything else (a `Timer`, a popup, text input,
focus, drag and drop, a second window, gesture handlers, a `Flickable`, std-widgets' elements):

- `Rectangle`
- `Image`
- `Text`
- `Path`
- `TouchArea`
- the layouts (HorizontalLayout, VerticalLayout, GridLayout) and elements of the widget's own
- the clip property
- the opacity property
- the drop-shadow properties
- the transform properties (rotation, scale)

And it may call only these built-in functions (the compiler's names for them: the math functions, colors, strings,
reading arrays, translations, and what the compiler adds for sizes and layouts):

```
GetWindowScaleFactor
GetWindowDefaultFontSize
DefaultWindowTitle
ImplicitLayoutInfo
ItemFontMetrics
ImageSize
Mod
Round
Ceil
Floor
Abs
Sqrt
Cos
Sin
Tan
ACos
ASin
ATan
ATan2
Log
Ln
Pow
Exp
ToFixed
ToPrecision
ToStringUnlocalized
StringToFloat
StringIsFloat
StringIsEmpty
StringCharacterCount
StringToLowercase
StringToUppercase
StringStartsWith
StringEndsWith
StringReplaceAll
ColorRgbaStruct
ColorHsvaStruct
ColorOklchStruct
ColorBrighter
ColorDarker
ColorTransparentize
ColorMix
ColorWithAlpha
Rgb
Hsv
Oklch
ArrayLength
ArrayAny
ArrayAll
ArrayFindIndex
Translate
PathPointAt
PathAngleAt
```

So a widget may not register a font, open a URL, read the clock, write to the log (`debug`), redraw for ever
(`animation-tick()`, or an animation whose `iteration-count` is not a number of zero or more written in the file), or
grow an array (`push`, `insert`). It may not draw an image from a URL or from outside its folder, link out of its
folder, or repeat over a count not written in the file (`for i in 10` is counted; `for i in some-property` is not, and
is refused). Repeat over the contract's arrays (`for v in root.values`) or over arrays the file writes.

A text may not be built from itself (`s = s + "x"`), and the digits of `to-fixed` and `to-precision` are a number written in
the file: the check bounds every text before the widget runs.

## Testing a widget

- **The check.** Build the UI with widgets (the default: `cmake -S . -B build -DOSCAIRN_UI=ON`, then
  `ninja -C build oscairn_ui`) and run `build/ui-cargo/release/oscairn-ui --check-widgets Layouts/sine.json`: one line for
  each widget, `ok:`, `FAIL:` with the reason and the file and line it is at, and any `warning:`
  ([what it warns of](layout-file.md#what-the-check-refuses)). It compiles the widget with the host's own loader, checks
  what it compiled to, and draws it with every input the host gives it (each value changing, long value texts, the
  cursor on each stop), at its place's share of a 1280 by 720 screen.
- **The plugin check.** `oscairn-plugin-check <plugin> <id> synth|effect` runs the same check on every layout with a
  widget, in a child process, and refuses the plugin when a widget fails ([layout-file.md](layout-file.md#what-the-check-refuses)).
- **On the desktop.** Install the plugin's package (the Library's Install), then open it in a part and its editor
  (Part Edit). The host draws a widget only once its check has passed for that file and this host, and compiles it
  only while the shell is idle (a second without a key, a dial turn or a knob), ahead of its page where it can: until
  then the page shows the fallback and says why under the controls. A plugin loaded from outside the store (a build
  folder, the app's own plugins) is not checked, so its widgets show their fallback.
- **At install and at start.** When a package installs, and once after the shell starts, the host checks the widgets
  that have no verdict yet and says which it refused; those show their fallback.

## Checklist

- Every bound parameter is reachable from a stop, and every stop has a label.
- Colors and sizes come from `Theme` (a fixed picture, such as a wood panel, may use its own).
- A shape covers only what it draws: a path across the whole widget repaints all of it at every change, which a device
  draws slowly. Split it, as the example does with a path for each half.
- Meaning is not carried by color alone: a selected handle is larger or outlined, not only brighter.
- A drag calls `begin`, then `set`, then `end`, also when it is canceled.
- The fallback lets the person play the sound without the widget.
- The widget draws sensibly at any size: Part Edit's pane, a full page, a desktop window.
- A widget that shows one of several entries shares the page's `selection` rather than drawing a choice of its own.

## The example

The SDK's example instrument (`sdk/rust/examples/sine/`) ships this widget, an attack and release editor bound to its
envelope's two parameters, with an `envelope` view as its fallback; the check and the tests load it.

```slint
// SPDX-License-Identifier: MIT
// The example widget of the widgets guide (docs/layout-widgets.md): a small envelope editor. Bound, in the layout's
// order: values[0] the attack, values[1] the release. The attack rises across the left half and the release falls
// across the right half; a handle on each is dragged sideways, and each half is a focus stop, so the dial and the knobs
// reach both without touch.
import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";

export component Envelope inherits OscairnWidget {
    // The contract's names this widget uses, declared here (only a widget's own declarations are public).
    in property <[float]> values;
    in property <[string]> texts;
    in property <int> focused: -1;
    out property <[Stop]> stops: [
        { x: 0, y: 0, w: 0.5, h: 1, label: "Attack", kind: "value", index: 0 },
        { x: 0.5, y: 0, w: 0.5, h: 1, label: "Release", kind: "value", index: 1 },
    ];
    callback select(int);
    callback begin(int);
    callback set(int, float);
    callback end(int);

    property <length> half: root.width / 2;
    property <length> inset: Theme.pad;
    property <length> span: root.half - 2 * root.inset;
    property <length> top: Theme.pad + Theme.small;
    property <length> bottom: root.height - Theme.pad;
    // The peak's x, and where the release ends.
    property <length> peak: root.inset + root.values[0] * root.span;
    property <length> stop: root.half + root.inset + root.values[1] * root.span;

    Rectangle { background: Theme.surface; border-radius: Theme.radius; }
    // A path for each half, so that a change repaints its half and not the whole widget. Each is a stroke wider than its
    // half, because a path is drawn half a stroke inside its rectangle: the two meet at the middle.
    Path {
        x: 0;
        width: root.half + Theme.stroke;
        stroke: Theme.accent;
        stroke-width: Theme.stroke;
        viewbox-width: self.width / 1px;
        viewbox-height: root.height / 1px;
        MoveTo { x: root.inset / 1px; y: root.bottom / 1px; }
        LineTo { x: root.peak / 1px; y: root.top / 1px; }
        LineTo { x: root.half / 1px; y: root.top / 1px; }
    }
    Path {
        x: root.half - Theme.stroke;
        width: root.half + Theme.stroke;
        stroke: Theme.accent;
        stroke-width: Theme.stroke;
        viewbox-width: self.width / 1px;
        viewbox-height: root.height / 1px;
        MoveTo { x: 0; y: root.top / 1px; }
        LineTo { x: (root.stop - root.half + Theme.stroke) / 1px; y: root.bottom / 1px; }
    }
    // The handles: a touch takes the cursor to its stop, and a drag sets the value in one gesture.
    for h[i] in [{ x: root.peak, y: root.top }, { x: root.stop, y: root.bottom }]: Rectangle {
        x: h.x - 8px;
        y: h.y - 8px;
        width: 16px;
        height: 16px;
        border-radius: 8px;
        // The focused handle is larger as well as brighter: meaning not carried by color alone.
        border-width: i == root.focused ? 3px : 0px;
        border-color: Theme.ink;
        background: i == root.focused ? Theme.accent : Theme.muted;
        TouchArea {
            pointer-event(e) => {
                if (e.kind == PointerEventKind.down) {
                    root.select(i);
                    root.begin(i);
                } else if (e.kind == PointerEventKind.up || e.kind == PointerEventKind.cancel) {
                    root.end(i);
                }
            }
            moved => {
                root.set(i, max(0, min(1, root.values[i] + (self.mouse-x - self.pressed-x) / root.span)));
            }
        }
    }
    Text {
        x: Theme.pad;
        y: Theme.gap;
        color: Theme.ink;
        font-size: Theme.small;
        text: root.focused >= 0 && root.focused < root.texts.length ? root.texts[root.focused] : "";
    }
}
```

## Upstreaming a widget

A widget several plugins want can become part of the host's vocabulary, so they no longer ship it themselves.
The process ([RFC 0051](rfcs/0051-layout-widgets-and-tabs.md#upstreaming-a-widget)):

1. **File an issue** proposing the widget, with a description, the plugins that would use it and a sketch or the
   existing `.slint` file.
2. **Key it on standard `oscairn.ui` fields**, never one plugin's parameters: the view's parameters are found by
   their `oscairn.ui` fields (adding fields to `ui.h` in a new draft where needed), like `fm` and `envelope`.
3. **Implement it as compiled Slint** in `ui/slint/widgets/vocabulary/`, with tests. The host embeds the source
   and compiles it at run time through the same widget system as plugin widgets. Add its name to:
   - `VIEWS` in `core/layout/rust/src/lib.rs` (and its handler in the view element arm),
   - `docs/layout-file.schema.json` (the `name` enum),
   - `docs/layout-file.md` (the rich views section).
4. **Plugins switch** their layout to the vocabulary name (a `view` element: `{"element": "view", "name": "adsr"}`)
   in their next version and drop the widget file. A host too old to know the name refuses the layout at install and
   draws the generated editor, as for any unknown view. The host keeps no copy of any plugin's widget.

### Licenses

A plugin's own widget is under the plugin's own license: nothing more is required for the plugin's package, and the
`.slint` file ships as source text that can always be read. Upstreaming a widget into the host's vocabulary needs a
license **compatible with the host's AGPL** (or its author's permission), because the host embeds and ships the source
under its own license ([decided by the owner, 2026-12-13](rfcs/0051-layout-widgets-and-tabs.md#decided-by-the-owner-2026-12-13)).

### How a vocabulary widget works

A vocabulary view element (like `adsr`) creates a Widget entry with the source prefix `oscairn:`. The host's widget
system resolves it to the embedded Slint source (`ui/slint/widgets/vocabulary/<name>.slint`), compiles it at run time
and draws it in the widget layer. No install check is needed: the host trusts its own widgets. The page's parameters
with matching `oscairn.ui` fields are the widget's bound parameters and serve as its fallback (shown as tiles when
the widget cannot be drawn).

### The first vocabulary widget: `adsr`

The guide's example ADSR widget ([above](#the-example)) was the first to go through this process (#629): an
envelope curve with four draggable handles, bound to attack, decay, sustain and release. Plugins that shipped the
same widget as a custom `.slint` file switch to `{"element": "view", "name": "adsr"}` and drop theirs.

## Versions

`api` is the widget API version the widget was written for; the host draws the versions it supports (1 now) and the
fallback for any other. A widget keeps importing the library of its version (`@oscairn/widget-1.slint`). The host pins
its Slint version, and a new host build checks every installed widget again after it starts. A widget several plugins want can
become part of the host's vocabulary ([RFC 0051](rfcs/0051-layout-widgets-and-tabs.md#upstreaming-a-widget)).

Not yet: live positions (#394); the DAW plugin's editor (#304) and a plugin's own desktop window with its layout pages,
which will draw the same widgets (#627).

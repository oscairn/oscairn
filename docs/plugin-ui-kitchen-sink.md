# Plugin UI Kitchen Sink

Visual catalog and copy-paste reference for every host-provided `oscairn.layout` control style and every reusable Slint primitive in `@oscairn/controls-1.slint` ([RFC 0051](rfcs/0051-layout-widgets-and-tabs.md), `#983`).

Every screenshot below is rendered headlessly by the UI test suite (`ui/src/tests/kitchen_sink.rs`) using Oscairn's actual software renderer and theme tokens:

```sh
OSCAIRN_UPDATE_KITCHEN_SINK=1 cargo test --manifest-path ui/Cargo.toml --features widgets --lib kitchen_sink
```

---

## 1. Layout Control Styles (`oscairn.layout`)

Controls in `oscairn.layout` accept an optional `"style"` string field. Omitting `"style"` preserves the existing host default (`"box"` for `switch`/`list`, `"bar"` for `slider`). Every style uses `Theme` tokens (works in dark and light themes) and keeps full non-touch navigation (buttons, encoders, and dial).

### Buttons, Switches & Segmented Lists

![Buttons and Switches](images/kitchen-sink/buttons-and-switches.png)

| Element | `"style"` | Description |
| --- | --- | --- |
| `switch` | `"box"` *(default)* | Standard theme button, filled in the accent color when ON. |
| `switch` | `"pill"` | Tactile sliding pill switch with circular thumb and state label. |
| `switch` | `"led"` | Hardware push-button with glowing accent LED indicator when ON. |
| `switch` | `"rocker"` | Two-position hardware rocker (`O` / `I`) in a recessed bezel. |
| `switch` | `"flat"` | Compact low-profile inline pill toggle. |
| `switch` | `"stop-tab"` | Organ stop-tab toggle with top hinge bar and latched bottom lip. |
| `list` | `"box"` *(default)* | Dropdown field opening the host's value list. |
| `list` | `"segmented"` | Pill-rounded segmented toggle bar (best for 2–5 short choices; falls back to dropdown above 8). |

```json
{ "element": "switch", "parameter": { "id": 1 }, "style": "pill", "place": { "x": 0, "y": 0, "w": 2, "h": 1 } }
{ "element": "switch", "parameter": { "id": 2 }, "style": "led", "place": { "x": 2, "y": 0, "w": 2, "h": 1 } }
{ "element": "switch", "parameter": { "id": 3 }, "style": "rocker", "place": { "x": 4, "y": 0, "w": 2, "h": 1 } }
{ "element": "switch", "parameter": { "id": 4 }, "style": "flat", "place": { "x": 6, "y": 0, "w": 2, "h": 1 } }
{ "element": "switch", "parameter": { "id": 5 }, "style": "stop-tab", "place": { "x": 8, "y": 0, "w": 2, "h": 1 } }
{ "element": "list",   "parameter": { "id": 6 }, "style": "segmented", "place": { "x": 0, "y": 1, "w": 6, "h": 1 } }
```

### Sliders & Vertical Faders

![Sliders and Bars](images/kitchen-sink/sliders-and-bars.png)

| Element | `"style"` | Description |
| --- | --- | --- |
| `slider` | `"bar"` *(default)* | Standard theme `SliderBar` with draggable thumb. |
| `slider` | `"compact"` | Slim inline horizontal capsule bar with proportional fill and no protruding thumb. |
| `slider` | `"bipolar"` | Center-zero horizontal slider filled outward from the midpoint. |
| `slider` | `"vertical"` | Upright vertical fader (auto-sized as a tall control, dragging up/down). |

```json
{ "element": "slider", "parameter": { "id": 10 }, "style": "bar",      "place": { "x": 0, "y": 0, "w": 6, "h": 1 } }
{ "element": "slider", "parameter": { "id": 11 }, "style": "compact",  "place": { "x": 0, "y": 1, "w": 6, "h": 1 } }
{ "element": "slider", "parameter": { "id": 12 }, "style": "bipolar",  "place": { "x": 0, "y": 2, "w": 6, "h": 1 } }
{ "element": "slider", "parameter": { "id": 13 }, "style": "vertical", "place": { "x": 6, "y": 0, "w": 2, "h": 3 } }
```

### Structured Parameter Tables (`"table"`)

For repeating rows of parameters (FM operators, drum pads, mixer channels, mod slots), `oscairn.layout` provides the first-class `"table"` element with `{i}` row templating (1-based). Moving the cursor onto a row selects it for any `"detail"` section or `"visible"` rule referencing that table's `id`:

```json
{
  "element": "table",
  "id": "ops",
  "label": "Operator",
  "rows": 4,
  "columns": [
    { "label": "Level",  "parameter": { "module": "OP{i}", "field": "operatorLevel", "index": "{i}" } },
    { "label": "Ratio",  "parameter": { "module": "OP{i}", "field": "ratio",         "index": "{i}" } },
    { "label": "Attack", "parameter": { "module": "OP{i}", "field": "attack",        "index": "{i}" } }
  ]
}
```

---

## 2. Reusable Host Slint Primitives (`@oscairn/controls-1.slint`)

Any plugin widget (API 1) can import reusable, theme-aware components directly from `@oscairn/controls-1.slint` alongside `@oscairn/widget-1.slint`. Every component is served from host memory, passes `oscairn-widget-check` with zero fixed-color warnings, and uses stationary `TouchArea`s guarded by left-button and `self.pressed` checks (preventing drag oscillation and accidental right-click edits).

```slint
import { OscairnWidget, Theme, Stop } from "@oscairn/widget-1.slint";
import {
    Drag, DragXY,
    CurvePlot, PlotPoint, PlotHandle,
    ZoneMap, ZoneBox,
    ToggleSwitch, LedButton, PillToggle,
    HBar, BiBar, VBar, StageCard,
    XYPad, StepBar, LevelMeter, GrMeter,
    WaveView, StepDial, ModSlot, KeyStrip,
    VisualGridPicker, VisualGridItem
} from "@oscairn/controls-1.slint";
```

### Gesture Helpers: `Drag` & `DragXY`

Use `Drag` (1D horizontal or vertical, relative or absolute) and `DragXY` (2D) as stationary gesture layers over custom graphics:

```slint
Drag {
    width: 100%; height: 100%;
    value: root.values[0];
    vertical: true;
    span: 150px;
    drag-start => { root.begin(0); }
    drag-move(v) => { root.set(0, v); }
    drag-end => { root.end(0); }
}

DragXY {
    width: 100%; height: 100%;
    x-value: root.values[0];
    y-value: root.values[1];
    absolute: true;
    invert-y: true;
    drag-start => { root.begin(0); root.begin(1); }
    drag-move(nx, ny) => { root.set(0, nx); root.set(1, ny); }
    drag-end => { root.end(0); root.end(1); }
}
```

### Graphs & Plots: `CurvePlot` & `ZoneMap`

![Graphs and Plots](images/kitchen-sink/graphs-and-plots.png)

- **`CurvePlot`**: General-purpose interactive curve canvas for ADSR envelopes, multi-stage FM envelopes, Filter/EQ frequency response curves (`fill-baseline: 0.5`), compressor/waveshaper transfer curves, and LFO shapes. Renders aligned stroke + optional fill with `fit: preserve`, rounded joins/caps, optional gridlines, and arbitrary draggable `PlotHandle`s via a stationary plot-level `TouchArea` (static caps: up to **24 points** and **16 handles**).
- **`ZoneMap`**: 2D Key (`0..127`) × Velocity (`0..127`) zone editor over an octave grid (`C0..C8`) with click-to-select and 4-edge dragging (`0 = low-key`, `1 = high-key`, `2 = high-vel`, `3 = low-vel`; static cap: up to **8 zones**).

```slint
CurvePlot {
    title: "ADSR ENVELOPE";
    readout: root.texts[0];
    points: [
        { x: 0.0, y: 0.0 },
        { x: root.values[0] * 0.3, y: 1.0 },
        { x: 0.3 + root.values[1] * 0.3, y: root.values[2] },
        { x: 0.75, y: root.values[2] },
        { x: 0.75 + root.values[3] * 0.25, y: 0.0 },
    ];
    handles: [
        { x: root.values[0] * 0.3, y: 1.0, label: "A", active: true, focused: root.focused == 0 },
        { x: 0.3 + root.values[1] * 0.3, y: root.values[2], label: "D/S", active: true, focused: root.focused == 1 },
    ];
    drag-start(i) => { root.select(i); root.begin(i); }
    drag-move(i, nx, ny) => { /* map nx/ny to root.set(...) */ }
    drag-end(i) => { root.end(i); }
}

ZoneMap {
    min-key: 12;
    max-key: 108;
    zones: [
        { low-key: 48, high-key: 84, low-vel: 75, high-vel: 127, label: "Piano ff", selected: true, color-index: 0 },
    ];
    select-zone(i) => { /* select zone i */ }
    edge-drag-move(z, edge, midi-val) => { /* update low/high key or vel */ }
}
```

### Signal-Chain Cards, Switches & Bar Sliders

![Stage Cards and Controls](images/kitchen-sink/stage-cards-and-controls.png)

- **`StageCard`**: Signal-chain stage container with header bar, active status LED, `selected` accent border, and `@children` content slot.
- **`ToggleSwitch`**, **`LedButton`**, **`PillToggle`**: Tactile switches and buttons for custom plugin overviews.
- **`HBar`**, **`BiBar`**, **`VBar`**: Horizontal, center-zero bipolar, and vertical bar sliders built on `Drag`.

```slint
StageCard {
    title: "FILTER & DRIVE";
    active: true;
    selected: root.selected == 1;
    VerticalLayout {
        padding: 10px; spacing: 8px;
        HBar { value: root.values[0]; label: "Cutoff"; value-text: root.texts[0]; drag-move(v) => { root.set(0, v); } }
        BiBar { value: root.values[1]; label: "Env Amt"; value-text: root.texts[1]; drag-move(v) => { root.set(1, v); } }
        HorizontalLayout {
            spacing: 8px;
            ToggleSwitch { checked: root.values[2] > 0.5; label: "Sync"; toggled(on) => { root.set(2, on ? 1 : 0); } }
            LedButton { on: root.values[3] > 0.5; label: "Drive"; clicked => { root.set(3, root.values[3] > 0.5 ? 0 : 1); } }
            PillToggle { active: true; label: "LP24"; }
        }
    }
}
```

### Instrument Primitives

![Instrument Primitives](images/kitchen-sink/instrument-primitives.png)

- **`XYPad`**: 2D morph / filter / vector pad built on `DragXY` with quadrant grid, crosshair, handle, and live readout.
- **`StepBar`**: Paint-across N-bar step array (arpeggiator patterns, motion sequencers, graphic EQs, harmonic drawbars) with `bipolar` mode, `active-step` highlight, and `drag-start(int)` / `step-changed(int, float)` / `drag-end()` gesture callbacks.
- **`LevelMeter`** & **`GrMeter`**: Peak + RMS + clip-latch level meter and downward gain-reduction meter.
- **`WaveView`**: Sample waveform peak display with dimmed trim regions, loop highlight, and draggable Start (`0`), End (`1`), Loop Start (`2`), and Loop End (`3`) markers.
- **`StepDial`**: Detented rotary switch with discrete stops and labels (e.g. `16' / 8' / 4' / 2'`, filter slope `12 / 18 / 24 dB`).
- **`ModSlot`**: Compact `Source -> Depth (BiBar) -> Target` modulation matrix row with enable indicator.
- **`KeyStrip`**: Mini piano keyboard strip showing and dragging key range (`low-key..high-key`) and `root-key` (static cap: renders up to **48 semitones** / 4 octaves from `min-key`).

### Visual Grid Picker (`VisualGridPicker`)

![Visual Grid Picker](images/kitchen-sink/visual-grid-picker.png)

Tapping a compact preview tile opens a paged modal overlay grid of visual cards (index badge, optional SVG path diagram in a `100x60` viewbox, and label). Tapping any card selects that stepped value and dismisses. Without touch, bind `selected` to the stepped parameter so the dial steps directly and `activate` toggles `open`.

Ideal for FM's 88 algorithm routing diagrams, LA's S1–S7 structures, VA waveforms/filter routings, EP tremolo shapes, and effect topologies:

```slint
VisualGridPicker {
    title: "FM ALGORITHM";
    columns: 4;
    page-size: 8;
    selected: round(root.values[0] * 7);
    items: [
        { index: 0, label: "Alg 1: Serial",   subtitle: "", glyph: "M 15 10 L 42 10 L 42 24 L 15 24 Z ..." },
        { index: 1, label: "Alg 2: Dual",     subtitle: "", glyph: "M 15 10 L 42 10 L 42 24 L 15 24 Z ..." },
        { index: 2, label: "Alg 3: Y-Branch", subtitle: "", glyph: "M 10 10 L 36 10 L 36 24 L 10 24 Z ..." },
    ];
    chosen(idx) => { root.set(0, idx / 7.0); }
}
```

# The Oscairn elements

The controls a plugin's own UI is built from, defined here independently of any toolkit ([RFC 0048, Theming](rfcs/0048-plugin-sdk.md#theming)).
A UI drawn to this spec looks like the rest of Oscairn and follows the person's theme. This spec is MIT, like the rest
of the SDK: anyone may use it in a closed or an open plugin, with any toolkit (Qt, GTK, SDL, their own drawing).

Oscairn ships one implementation, in Slint: `sdk/elements` (its README says how to use it). Its source is MIT. A
binary that links Slint is under Slint's terms (GPLv3, or a Slint license of the author's own; see [Slint
licensing](rfcs/0048-plugin-sdk.md#slint-licensing-for-plugin-uis)). `sdk/elements/src/reference.rs` draws the knob
from this spec as SVG, with no Slint, to show that the spec is enough by itself.

Lengths are logical pixels, which the window scales to the screen. Angles are measured clockwise from the top.

## Tokens

The person's theme reaches a UI as a theme file in the shell's format ([`theme.schema.json`](theme.schema.json); the
shipped ones are in `hosts/common/themes`). It arrives when the UI starts and again whenever it changes. Elements read
these tokens and nothing else; a custom element may use them or ignore them.

**Read from the file.** A file that is not version 7, is larger than 64 KiB, or has a token below that is missing or out
of range is refused whole. The UI then keeps the tokens it has (the defaults at launch: Oscairn Dark).

| Token | From the file | Default |
| --- | --- | --- |
| `background`, `surface`, `raised`, `border`, `text`, `muted`, `accent`, `positive`, `danger` | `colors.*`, required, `#RRGGBB` | Oscairn Dark's |
| `warning` | `colors.warning`, optional | `#A78815` |
| `focus` | `colors.focus`, optional | `accent` |
| `radius` | `radius`, 0 to 16 | 6 |
| `spacing` | `spacing`, 0.6 to 1.6 | 1 |
| `font-scale` | `fontScale`, 0.8 to 1.4 | 1 |

**Derived.** Every implementation computes these the same way:

| Token | Value |
| --- | --- |
| `on-accent` | black when the accent's perceived brightness, √(0.241 r² + 0.691 g² + 0.068 b²) with r, g, b from 0 to 1, is 0.5 or more; otherwise white |
| `corner` | 0 when `radius` is 0, otherwise `radius` + 2: the corner of every element that stands alone |
| `gap`, `pad` | 4 × `spacing`, 10 × `spacing`: the space between elements, and inside a section |
| `small`, `button`, `body`, `title` | 13, 15, 16 and 20 × `font-scale`: type sizes for labels, button text, values and headings |
| `track` | `border` at 55% opacity: a knob's or a fader's empty track |
| `rule` | `border` at 60% opacity: the hairline edge of a section or a pressable element |

**Fixed.**

| Token | Value |
| --- | --- |
| `touch` | 44: the smallest size of any element you press, in both directions |
| `focus-width` | 2: the focus ring's line |
| `hair` | 1: an edge |
| `drag` | 150: the drag distance that covers a knob's whole range |
| `press-alpha`, `press-brighten`, `disabled` | 0.18, 0.15, 0.4 |

**From the device.** `press-feedback` is `overlay`, `tint` or `none`, and it is the device profile's choice rather than
the theme's (the shell's `touch-feedback`). On a desktop it is `overlay`. While an element is pressed, `overlay` draws
`text` at `press-alpha` over it, `tint` draws its fill `press-brighten` brighter, and `none` changes nothing. Hover is
not press feedback: a press must look different from a hover alone.

## Parameters

An element that edits a parameter is bound to one of the plugin's parameters. It reads and writes the value normalized,
0 at the parameter's minimum and 1 at its maximum. The plain value is minimum + normalized × (maximum − minimum),
rounded to a whole number for a stepped parameter. A stepped parameter has maximum − minimum steps. One step is
1/steps of the range for a stepped parameter and 1/100 for any other.

- A pointer drag is one **gesture**: it begins on the press and ends on the release (`params.gesture`), and every value
  in between is a `params.set`. A key, a scroll or an accessibility action sets the value without a gesture.
- The element shows the value as the engine has it. It may show its own edit at once, before the engine answers, and
  then takes the value the engine reports (a plugin may step or clamp it). The value's text is the plugin's
  (`params.text`), never formatted by the element.
- An element bound to a parameter the node does not have is drawn without a value and does nothing.

## Elements

Every element is at least `touch` in both directions where it can be pressed. Its text uses `text`, or `muted` when
it is secondary or disabled; a disabled element's fill is drawn at `disabled` opacity.

**Knob.** From top to bottom: the parameter's name (`small`, `muted`), the dial, and the value's text (`body`). The dial
is a square, at least 1.6 × `touch`, scaled to a 100 × 100 box with the center at (50, 50). The sweep is 270°,
from −135° (the minimum, lower left) through 0° (the top) to +135° (the maximum, lower right). The point at value v is
at angle θ = −135° + 270° × v, at (50 + 40 sin θ, 50 − 40 cos θ).
- The track is the arc of radius 40 over the whole sweep: `track`, 6 wide.
- The value is the arc from the minimum to θ, `accent` (`muted` when disabled), 6 wide; nothing at 0. It is the large
  arc once v passes 2/3.
- The thumb is a disc 0.16 × the dial's side across, in `text`, centered on the point at v.
- Dragging up raises the value by (distance dragged) / `drag`, starting from the value at the press.

**Fader.** An upright slider: the name, the lane and the value's text, at least `touch` wide and 3 × `touch` tall. The
lane runs `touch` / 4 in from its top and bottom; the track is 6 wide (`track`), filled from the bottom up to the value
(`accent`), with a thumb `touch` wide (`raised`, a `rule` edge, a 2-high line in `text`) at the value. A press sets the
value under the pointer, and a drag follows it.

**Button.** A momentary action the UI handles itself, bound to no parameter. It is `raised`, with corners of
min(height / 2, `corner`), a `hair` edge in `rule` and its label in `button` type.

**Toggle.** An on and off parameter, on when its value is 0.5 or more. It looks like a Button that is filled with
`accent` when on, with its label in `on-accent`. Activating it sets the opposite end (0 or 1).

**Selector.** A stepped parameter's choices: it looks like a Button showing the current value's text, with a `›` in
`muted`. Activating it, or Right, takes the next choice and goes round from the last to the first; Left takes the
previous one.

**Meter.** A level from the plugin, 0 to 1: the first number of the latest message on one of its UI channels
([UI channels](plugin-porting.md#ui-channels)), clamped. The track is `track` and the fill rises from the bottom,
`positive` up to 0.75, `warning` above that, and `danger` at 1.

**Tab bar.** A row of Buttons, one of them current (filled with `accent`, its label in `on-accent`; the others in
`muted`), `gap` apart. Left and Right move the current tab.

**Section.** A card that groups elements: `surface`, `corner`, a `hair` edge in `rule`, `pad` inside and `gap` between
its children, with an optional title in `title` type, bold.

**Label.** Text in `body` type, or in `title` and bold as a heading, or `muted` as secondary text. It wraps at word
boundaries.

## Focus and accessibility

These rules let every element work without touch ([RFC 0048, Input on devices](rfcs/0048-plugin-sdk.md#3-input-on-devices)):

- Every element you can operate can take the keyboard focus. It takes it when it is pressed, and it then shows the
  **focus ring**: a `focus-width` line in `focus`, just outside its box (around the dial for a knob). Nothing else draws
  in `focus`.
- With the focus, the keys work like this. A Knob or a Fader: Up or Right goes one step up, Down or Left one step down,
  Page Up and Page Down ten steps, Home the minimum and End the maximum. A Button, Toggle or Selector: Return or Space
  activates it. A Selector also takes Left and Right, and a Tab bar Left and Right.
- Each element tells assistive technology what it is. A Knob and a Fader are sliders, with the parameter's name as the
  label, the plugin's text as the value, increment and decrement actions of one step, and a set-value action that
  takes a normalized value. A Button is a button, a Toggle a switch (checkable, checked when on), and a Selector a
  combo box with its text as the value. A Meter is a progress indicator, a Tab bar a tab list of tabs (the current
  one selected), a Section a group box with its title, and a Label text.
- On a device, the shell's focus map and its `focus`, `activate` and `adjust` calls drive these same behaviors (step 6,
  [#396](https://github.com/oscairn/oscairn/issues/396)).

## A UI as a process of its own

On the desktop, a plugin's UI runs as a program of its own and is a client of the engine's [control
socket](control-protocol.md):

```
my-ui --socket <engine.sock> --node <id> [--theme <theme.json>]
```

- At start it reads the node's parameters (`params.list`), subscribes to `params.changed`, and reads their values
  (`params.get`) and texts (`params.text`). It applies changes for its own node only. After a `session.resync` it reads
  the values again.
- It edits with `params.set` and `params.gesture`, reads its channels with `ui.read` (about 30 times a second, and
  only when it has channels), and sends with `ui.send`.
- It looks at the theme file about four times a second and applies a changed one. A bad file is not used, and the
  last good tokens stay.
- It exits with status 0 when the engine closes the socket (the engine exited or let the UI go) or the window closes.
  The engine then ends any gesture the UI had begun. It exits with 1 when it cannot reach the engine and 2 for wrong
  arguments.

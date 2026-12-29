# Oscairn interface and themes

Oscairn uses one visual language for system navigation, transport, plugin browsing,
prepared sounds, generated parameter editors, dialogs and device panel controls.
A device **layout** describes geometry and bindings. A **theme** describes appearance.
Changing either must not change the audio graph, parameters, MIDI assignments or transport.

## Shared design rules

- Use the semantic roles below, never private color constants in a system component.
- Use an 8-pixel spacing unit, 16-pixel outer margins and 30-pixel desktop controls with a
  keyboard and mouse, 44 pixels with touch ([RFC 0019](rfcs/0019-adaptive-ui.md#input-mode)).
  Hardware layouts retain their measured geometry and scale as a unit. A device's screen is
  laid out at its own size in design units, the pixels of a 7" 1024 x 600 screen; a denser
  screen scales up so 44 units stay at least 6.5 mm across
  ([RFC 0019](rfcs/0019-adaptive-ui.md#screens-of-any-size)).
- Use a sans-serif family. On the desktop, text sizes are fixed by role, not by the box they
  sit in: small 12 (13 with touch), body 14 (16), buttons 13 (15), titles 18 (20), times the
  theme's font scale (`font-scale` in `ui/slint/theme.slint`). A device's panel scales its text with the
  panel. Fit or truncate labels without moving targets.
- Buttons, dropdowns, text boxes and value boxes share the theme's corner radius and outline.
- Use one corner radius and visible borders/focus rings. Keep a text label for every action:
  on screen, or for an icon its tooltip and accessible title.
- Accent marks selection or an action; positive marks active playback; danger marks failures.
  State must also be conveyed by text, position, shape or accessibility state, not color alone.
- A scroll bar (a touch aid on lists and scrollable popups) fills exactly the lane it is given and carries no spacing on
  any side (issue #269). Its width is the theme's `scrollWidth` (default 32). Spacing belongs to the containers: a list leaves
  a tight gap between its rows and the bar, a dialog's or menu's padding is the same on both sides of the list and its bar,
  the Library's columns are apart by the container gap only, and a list at the screen's edge has the bar at the edge.
- A window over the screen (a menu, a question, a form, a picker) is one shared component and follows
  [Sub windows](#sub-windows); no screen chooses its own form for one.
- Distinguish browsing from applying. **Replace instrument/effect** explicitly changes the
  loaded engine; **Use sound** switches a prepared sound. Replacement ends the old slot's
  notes, tails and prepared sounds. It is not a seamless sound transition.
- Keep failed scans and load errors visible and copyable. Preserve a working graph when
  preparation or compatibility checks fail. Never silently choose a different plugin.

The Rust UI reads the theme files and draws every screen from them (ui/src/theme.rs); the JUCE
look-and-feel and semantic palette they came from (the C++ `Theme.h`, the `Panel`,
`Screen` and `PluginBrowser` views) are gone with the JUCE app (#285). First-party and
third-party generated parameter pages inherit the same styling. A vendor's own native plugin
GUI is outside this theme contract; future declarative plugin pages will use these tokens, and
optional plugin branding must leave system navigation/transport consistent.

## Sub windows

Whether a menu, question, form or picker is a panel over the screen behind (dimmed) or takes the whole screen follows the
size class of the screen and the kind of window, never a choice of each window (`ui/slint/subwindow.slint`, #356). The class
is the screen's shorter side in layout units, so a denser screen of the same physical size has the same one: large from
640, medium from 360, small below it. The profile's `screens[].subWindows` says another class for a device.

While a finger or the pointer is down on a button, a top bar icon, a menu row or a list row, it shows the device's press
feedback (#963, `PressOverlay` in `ui/slint/theme.slint`): by default a translucent layer of the theme's text color over it
(`Theme.press-overlay`). The profile's `screens[].touchFeedback` may ask for `tint` (a button's own fill a step brighter) or
`none` (nothing, not even the pointer's hover, which a finger down also is).

| Class | Screens | Panel over the screen | Takes the screen |
| --- | --- | --- | --- |
| large | a desktop window, a tablet | all | none |
| medium | the FANTOM's, the KICK's | menus, questions, short forms, the open apps | pickers (a long list to choose from) |
| small | a phone's, a module's | none | all |

A panel has its title and Close, and a tap beside it closes it. Taking the screen, a window has neither: the top bar says
its title and its Back closes it, as on any screen. EXIT (Escape) closes both forms, and the screen behind is as it was
left. Either form ends at the bar of what the screen's knobs do. The on-screen keys stay along the foot in every class, as
they need the screen's width; the playing keyboard is a drawer along the foot too, or a window of its own on a computer
with windows (#992).

## Install and apply

The Settings app's **Appearance** page ([ui/SETTINGS-APP.md](../ui/SETTINGS-APP.md), the Rust
UI's) lists the installed themes with the one in use marked; choosing one validates it,
applies it throughout Oscairn and keeps the choice; **Install theme…** asks for a theme
folder's `theme.json`, validates the theme and its fonts, copies the files it names into the
user's theme directory, then applies it. (The jump to the old plugin browser's **System
theme** selector and **Plugins** menu is gone with the JUCE app, #285.) Built-in **Oscairn Dark**, **Oscairn
Light** and **Oscairn Classic** are ordinary theme folders shipped with the app: Dark and
Light in the soft style below, Classic in the outlined style the app first had, and **Oscairn
Block** with joined, square sections.

Appearance is a per-user, per-device preference shared by all Oscairn layouts and UI
processes. Other running UI processes pick up a selection within approximately one second;
a reopened UI reads the same selection. The audio engine does not read theme files.
This changes Oscairn system-wide, not the surrounding macOS/Windows/Linux desktop.

Configuration locations:

- macOS: `~/Library/Application Support/Oscairn/`
- Linux: `$XDG_CONFIG_HOME/Oscairn/`, or `~/.config/Oscairn/`
- Windows: the user's application-data directory, under `Oscairn/`
- `OSCAIRN_CONFIG_HOME` overrides the full configuration directory (useful for device images
  and isolated tests).

Installed themes are folders `themes/<id>/`; `appearance.txt` contains the selected ID.
Installation stages a copy and renames it into place; the selection is written through a
temporary file. A different theme cannot overwrite an installed theme ID; give a modified
theme a new ID. If the selected theme is missing or unusable, Oscairn shows an error and
uses the default built-in theme.

### One format

The theme format is the toolkit's business nowhere: named color roles, a radius, a font
scale, font files, a few drawing choices (`style`), the routing views' wire colors and the
splash. The Rust UI reads the same folders and the same `appearance.txt` (the JUCE app that
read them with it is gone, #285). What it reads:

| Field | Rust UI |
| --- | --- |
| `colors` (the nine roles) | all |
| `colors.warning`, `colors.focus` (optional, added 2026-11-14) | a meter past 75% (absent: `#A78815`, a yellow that reads 3:1 on the light theme); the cursor's border (absent: `accent`) |
| `radius`, `fontScale`, `spacing` | all (ui/THEME.md lists what each does) |
| `scrollWidth` (optional) | the scroll bar's width |
| `font.regular`, `font.bold` | all (registered at run time) |
| `style`, `wires`, `splash` | the `style` choices draw the controls; `wires` and `splash` are read and kept but no Rust screen draws them yet |

Nothing in the format was JUCE-specific, so no field was renamed or converted. The Rust UI
takes any key a theme lacks, or cannot use, from the default theme, key by key.

### Built-in themes and instrument builders

Built-in themes live beside the app: `Oscairn.app/Contents/MacOS/themes/` on macOS and
`share/oscairn/themes/` under the install prefix on Linux (`/usr/share/oscairn/themes/`
on Oscairn OS). Each is a theme folder in the same format as installed themes, so the
bundled font is loaded exactly like a theme author's. An instrument builder can replace
or add folders there; the file `default` names the theme a new user starts with. Built-in
IDs are reserved: user themes cannot replace them. If no built-in theme is usable, an
emergency theme with fixed colors and the platform's default font keeps text visible. Project exports do not
change a musician's appearance preference. Theme package distribution/sync will use the
future package system; it is not needed for local theme installation.

### The splash screen

While Oscairn starts and connects to its engine it shows a splash screen: the mark, the name
"oscairn" in the theme's bold font and a line of status ("Starting the engine…", or why it
could not start). It stays exactly as long as start-up takes, never longer. On a device's
panel it fills the screen; on the desktop it is a small window in the middle of the screen.
A theme's `splash` fields change it. A manufacturer can therefore brand start-up without
code: a device profile or product image ships a built-in theme carrying its own splash image
and colors, and names it in `default`.

## Icons

Icons are [Lucide](https://lucide.dev)'s (ISC; see [CREDITS](../CREDITS.md#interface-icons)),
kept as SVG files in `hosts/standalone/icons/` and embedded by the Slint screens (`@image-url`),
so an icon shown on a button has its name as the tooltip and accessible title; a toggle that is
on is filled with the accent, as a text button is. Only plain paths, lines, polylines, circles
and rectangles are used. To add one, copy the file unchanged from the same Lucide release, add
it to `hosts/standalone/icons/` and record its hash in CREDITS. Themes do not carry icons
(fonts, data and a splash image only).

### On-screen keyboards

An input's keyboard (the JUCE `KeyboardPanel` is deleted, #285; the Rust UI's `piano.rs` keeps this design) floats: a window of its own on the
desktop, a sheet along the bottom of a device's screen, never a strip that takes room from a view,
and never opened by itself. Its header holds its title (the input's name), the octave (− and +, the
keys shown between), **Fixed velocity** and **Sustain** as toggles, and **Close** on a sheet. Under
it, a 4-pixel band per part the input plays (at most six rows), in the accent, over that part's
keys and never on them: splits side by side, layers stacked. The keys are drawn from the theme,
never fixed colors: the faces apart on the background and rounded at the front, white keys the
lighter of the text and surface inks softened toward the darker (so a dark theme's keys are not
stark white), black keys the darker, with a lit front edge. A key played there is filled with the
accent as high as its velocity, a sustained one tinted with it, a hovered one faintly with the
text ink, and the input's own note arriving a dot in the positive color: down, velocity and
incoming each look different by shape as well as color. Note names label the C keys in the black keys' ink, lightened.

### Text keyboard

Where a screen has no typing keyboard (the profile's `textEntry`), a text field's focus brings up
the text keyboard (`ui/src/keyboard.rs`, `ui/slint/keyboard.slint`), docked along the bottom of its window: a surface-ink band with a
hairline above it, a line over the keys with the field's text, selection and caret, and rows of
the theme's buttons, each a touch target tall with `denseGap` between them and `denseMargin`
round. Done is in the accent. It uses the theme's colors and no assets of its own.

### Joined buttons

Adjacent buttons that belong together, a choice of one (Performances or Sounds) or a few
toggles of a kind (Favorites, Recent), are joined into one control: they lie side by side
with no gap, only the control's two ends are rounded (by the theme's
`buttons` style) and a hairline lies between segments. The theme draws each segment as any
button, with its `edges`, `depth`, the accent when on and the disabled fade. Each segment stays a button of its own, focusable,
with a title and a tooltip. A segment may be text or an icon; keep text where an icon would be
ambiguous. Joined buttons are not tabs: tabs switch views and follow the `tabs` style.

Oscairn's own mark ([branding](../branding/README.md)) is built in the same way, from the
SVGs `branding/logo.mjs` draws: one in its colors for a dark ground and one for a light ground, for
where the brand shows, and one in a single ink, for where it follows the theme like an icon. The JUCE
shell drew them on its splash screen and in Home's header.
The app bundle's icon is `branding/app-icon-1024.png`.

## Settings pages

The Settings app (the Rust one, [checklist](../ui/SETTINGS-APP.md)) lays out every page
the same way: a list of pages, a column at the left on a wide screen with a mouse, or the list
alone and then the page with Back on a narrow or touch screen; the page's title over a
scrolling area of rows. A row is a label (body, bold) in the left two fifths, at most 280
pixels, the control beside it, and an optional explanatory line under the control in the small
size: muted for what the setting does or why it is as it is, the danger color for a failure.
Narrower than 480 pixels, the label goes above its control. Rows are divided by a hairline.

## Theme format, version 7

A theme is a folder named after its ID, holding `theme.json` ([schema](theme.schema.json))
and the files it names. See the complete Midnight example. Themes contain data, fonts and an
optional splash image only: no scripts, shaders, remote URLs or executable code. Every theme carries its own
fonts, so text never depends on what a device has installed.

| Field | Contract |
| --- | --- |
| `version` | Integer `7` |
| `id` | 1–64 lowercase letters, digits or hyphens; the folder's name; built-in IDs are reserved |
| `name` | Display name, 1–80 characters |
| `font` | `regular` and optional `bold` font files (`.ttf`/`.otf`, ≤ 4 MiB each) and the fonts' `license` text (≤ 64 KiB), as relative paths inside the folder |
| `fontScale` | Optional number, 0.8–1.4; default 1 |
| `spacing` | Optional number, 0.6–1.6; default 1. A scale on the interface's paddings and gaps (not on the size of a control, a touch target or a line's width): 0.6 is tight, 1.6 roomy. A value outside the range refuses the theme, as `fontScale` does |
| `radius` | Optional number, 0–16; default 6 |
| `scrollWidth` | Optional number, 8–48; default 32. The Rust UI's scroll bar is exactly this wide, in design units: the bar carries no margin of its own, the lists' and dialogs' containers space it |
| `colors` | All nine semantic colors below, opaque `#RRGGBB` |
| `style` | How controls are drawn: one choice for each of the eight below |
| `wires` | The routing views' wire colors, opaque `#RRGGBB`: `audio` and `notes` for enabled wires, `disabled` (muted, or off in a scene), `draining` (taking no new notes while held ones ring out, in a seamless change), `unconnected` (no longer fits its plugin's ports), and `control` for control lines (a plugin's param-target lane to a control or a parameter, and a control to the plugins it drives; RFC 0011). Disabled and draining wires are drawn dashed |
| `splash` | Optional: the splash screen (below). `image`, an `.svg` or `.png` file inside the folder (≤ 1 MiB) shown in place of the mark; `background` and `ink`, opaque `#RRGGBB`, the colors behind it and of its name and status line, with at least 4.5:1 contrast. Each is optional; without them the splash shows the built-in mark on the theme's `background` in its `text` color |

| Style | Choices | Draws |
| --- | --- | --- |
| `buttons` | `rounded`, `pill` | Buttons with the theme's radius, or fully round ends (single-line fields round the same way; taller ones use the radius plus 3) |
| `edges` | `none`, `hairline`, `outlined` | Outlines on buttons, fields and cards: none, faint, or the full border color. Keyboard focus is always drawn |
| `depth` | `flat`, `soft` | A small shadow under buttons, slider thumbs and the selected tab |
| `sliders` | `filled`, `line`, `cap` | An accent thumb on a thick track, a thin track with a light round thumb, or with a square cap |
| `tabs` | `folder`, `segmented` | Tabs joined to the view below, or a track with the selected tab lifted out |
| `tabPlacement` | `auto`, `top`, `side` (optional; absent is `auto`) | Where a screen with two levels of tabs (pages, then tabs) puts them: `top`, two strips with the pages over the tabs; `side`, two columns at the left, the pages and then the tabs beside them; `auto`, the screen's context (along the bottom in Part Edit's pane), else whichever of the two leaves the content more room. The person's Tab placement setting goes over it. The Rust UI follows it |
| `tabJoin` | `apart`, `joined` (optional; absent is `apart`) | Neighboring tabs with the theme's gap between them, or joined: no gap and one line between neighbors, so a strip, column or rail reads as one segmented control. The Rust UI follows it |
| `marks` | `square`, `round` | Mute and solo as squares (rounded up to the theme's radius) or circles |
| `sections` | `separate`, `joined` | Cards, tiles and mixer strips with gaps between them, or edge to edge with one line between each and square corners, which uses small screens best |
| `rows` | `left`, `right`, `dot`, `fill` | Where an item's color goes in a list row (the Library, setlists): a short bar at the left or right end, a dot at the left, or the whole row tinted. A tinted row is tinted only as far as primary text keeps 4.5:1 contrast on it, alternate rows less, with a line between rows so neighbors of one color stay apart |

Choices, not code: the host draws every combination, so styles can be mixed (a soft style with
round marks). Which control is used (a pan knob or a slider) is the surface's, not the theme's.

| Color | Meaning |
| --- | --- |
| `background` | Window/panel background |
| `surface` | Lists, editors, display surfaces |
| `raised` | Buttons, selected rows and pads |
| `border` | Control boundaries and unlit indicators |
| `text` | Primary text |
| `muted` | Secondary labels |
| `accent` | Selection, editable values and keyboard focus |
| `positive` | Playing/active state |
| `danger` | Errors and unavailable resources |

`theme.json` is limited to 16 KiB. Unknown fields, malformed colors, unsafe IDs,
out-of-range metrics, paths leaving the folder, linked files, missing licenses, files
that are not TrueType/OpenType fonts and splash images the UI cannot read are rejected before
installation. Only the files a theme names are copied. Fonts and splash images are parsed in
the UI process by the platform's font engine and the loader's own form checks, which are not hardened
against malicious files: install themes only from trusted sources.
Earlier theme versions are no longer read; rename `colours` to `colors` (American spelling
throughout), add `wires` if missing, add `style.rows` (`left` draws rows as version 5 did), and
set `version` to 7 (initial development; version 7 added the optional `splash`). Primary text must have at least 4.5:1 contrast
against background, surface and raised colors. Authors should also check secondary text,
small labels, keyboard focus and selected controls in every supported layout.
Themes deliberately exclude knob assets and other images besides the splash, and custom layout code; richer plugin
pages and assets need separate bounded formats rather than executable theme hooks.

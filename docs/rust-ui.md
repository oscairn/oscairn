# The Rust UI

The owner decided on November 14, 2026 that Oscairn's UI moves to Rust ("Rust direction: yes on
ui and readers") and that the Rust UI replaces the JUCE app screen by screen, as each is ready
("yes want rust to replace juce as each one is ready"). The first screens are the stage ones:
the shell with its top bar, Home, Setlist, Play and Part. Its toolkit is Slint 1.18.1 with
its software renderer, chosen by the Setlist prototype (branch `experiment/rust-setlist`, its
README has the measurements and the toolkit comparison).

This page records the decisions first, then how it is built.

## Decisions

### 1. Who owns the display while some screens are still JUCE

Without an X server only one program can own the display (one DRM master). On a FANTOM-07 the
prototype drawing straight to the display missed 0 audio blocks in a 10 s scroll; the same
scroll under X missed about 650. Three ways were weighed:

- **(a) The Rust shell owns the display; a screen not yet ported gets it handed over to X and
  the JUCE app, and gives it back.** Chosen.
- (b) Both under X until everything is ported: no handover, but every screen keeps the X cost,
  the stage screens too (the Rust Setlist under X still missed about 650 blocks scrolling). Ruled
  out: audio on stage comes first.
- (c) The Rust shell staying alive and only dropping DRM master while X runs, so its state
  survives and the way back is quicker. Slint's KMS backend has no way to let go of the display
  and take it again; adding one is more vendored code for a return that a restart already does
  in well under a second. Not now. (JUCE without X is not an option: JUCE draws only through X on
  Linux.)

How (a) works:

- **The engine runs on its own** (the start script's engine-only start, `oscairn-engine-run`
  with the profile's options), so neither UI program starting or ending touches the audio.
  The JUCE app (deleted, #285) started and owned its engine; the Rust shell on a device only connects to it.
- **The Rust shell** (`oscairn-ui`) draws on the display with Slint's `linuxkms` backend and is
  a trusted client of `/run/oscairn/engine.sock`.
- **What the musician sees:** Home looks the same with the screen either app draws; a tile of a
  JUCE screen opens after a dark screen of 2 to 3 seconds, and its Home button comes back to the
  Rust Home after a dark moment. Audio plays on throughout. That wait is acceptable for Settings,
  the Library and the editors and never needed on stage, where Home, Setlist and Play are
  Rust and draw without X. While a JUCE screen is open it has the X cost as today.
- **No setting switches it:** the Rust UI is the only one on a device (the default since 2026-11-25, the
  owner: "make rust the default now"; the profile's screen `"ui"` option and `OSCAIRN_UI` in the start
  script's environment are gone, #285). Every screen is Rust now: the JUCE app, and the handover to it, went in #285.

### 2. Where it lives and how it builds

- `ui/`: one Cargo package, `oscairn-ui`, with its `Cargo.lock` and a `rust-toolchain.toml` at
  the release `OSCAIRN_RUST_VERSION` in `CMakeLists.txt` pins (the samplepack crate's). One crate,
  not a workspace: one program. Screens are modules of it.
- `ui/vendor/i-slint-backend-linuxkms-1.18.1`: Slint's KMS backend, vendored with a frame cap,
  frame statistics and two display buffers in place of three (with three every frame was painted
  whole on a device), through `[patch.crates-io]`; `ui/vendor/i-slint-renderer-software-1.18.1`: its software renderer, with a
  fix for texts that stopped repainting (#829); `ui/vendor/i-slint-core-1.18.1`: its core, with a dirty region that
  merges its closest boxes (#733). `ui/vendor/README.md` says where they came from and what
  changed.
- Backends: Slint's ordinary windowed backend (winit) on macOS and Linux desktops, so the same
  screens run on a computer; for a device, the cargo feature `kms`: winit on Wayland, as the client
  of [the device's compositor](#the-devices-compositor), and `linuxkms` (no seat daemon:
  `backend-linuxkms-noseat`) straight on the display. `SLINT_BACKEND` picks. The feature `gpu` adds
  OpenGL ES to both ([On the GPU](#on-the-gpu)). (The panel needs no code of the device's in the UI: the engine reads
  it and counts what it does to lists, below.)
- CMake: `-DOSCAIRN_UI=ON` builds it with cargo and installs `bin/oscairn-ui`; off by default,
  as the JUCE options are, because cargo downloads its crates on the first build. The device
  build (`OSCAIRN_ROLAND_FANTOM0`) takes the `kms` feature. ctest's `ui-rust` runs its tests, with
  the engine this build made when there is one.
- The device bundle: `/usr/bin/oscairn-ui`, built by the bundle's Buildroot
  `oscairn` package with `BR2_PACKAGE_OSCAIRN_UI` (on in `oscairn_fantom_bundle_defconfig`). It
  links the bundle's own `libxkbcommon` (Buildroot's package, MIT/X11, new to the bundle, which
  the option selects), opens `libwayland-client` (MIT, selected too) in the compositor, and links `libinput` (MIT), `libudev` (eudev, LGPL-2.1+) and `fontconfig` (the
  fontconfig license), and nothing of a GPU or of X.org; the keymaps it reads are `xkeyboard-config`'s
  (MIT), which the option selects too.
  Its crates are the `oscairn-ui-crates` package: every crate `ui/Cargo.lock` and the other
  locks the image builds from name (`ui/compositor`, `hosts/audio-device`, `core`, the MIDI monitor; 634), each a Buildroot extra download from crates.io checked
  against the lock's own checksum in the package's `.hash`, unpacked as a cargo directory source;
  cargo then runs `--offline` (`OSCAIRN_UI_VENDOR`). Buildroot's own cargo vendoring needs a
  downloaded source archive, which `ui/` in this tree is not. The list and hashes come from
  `os/scripts/ui-crates.py`, run again whenever `Cargo.lock` changes; ctest's `ui-crates` fails
  until it is. Cross-built for the target with the toolchain's compiler as the linker and
  Buildroot's pkg-config. The crates' licenses are in that package's licenses (MIT or Apache-2.0
  mostly; Slint GPL-3.0-only as chosen above).

### 3. The shape of the code

- **One process, the shell, hosting screens as modules** (`home.rs`, `setlist.rs`), each a plain
  model (tested without a window) and the code that shows it.
- **One control-socket client** with a reader thread of its own (the prototype's: a slow answer
  never closes the connection, a lost one is made again each second, the screen says busy or
  lost). Subscriptions (`status`, `graph.changed`) feed the top bar; what the screens ask for
  comes back as events on the UI thread.
- **Nothing is drawn at rest, and only what changed when something does.** Slint's software
  renderer repaints the bounding box of what changed; the models set a property only when its
  shown value changes (a percent, a bar's pixel width), and a list sets only the rows that
  changed. Lists scroll continuously, by the pixel (issue #269).
- **A navigation layer of abstract actions**, the JUCE lists' (`ListCursor`, `ListAction`):
  move a pane's cursor (pane N from the left, or the pane last touched) by some steps, confirm,
  cancel; and from keys also a page and the first or last item. Three sources produce them: touch
  (a tap does what confirming does, and drops the cursor), a computer keyboard (arrows, Page Up
  and Down, Home and End, Return, Escape), and a device's panel: its panel map's `navigate`
  entries say which control does what in a list, the engine counts what they did, and the shell
  reads the totals from the `controllers` push (`navigation`) and acts on the difference. The
  abilities are the same on every device; only the map is the device's.
- **Only the screen shown takes the panel's navigation.** The shell is one process: it reads
  every `controllers` push so its totals stay current, and hands the difference to the screen
  shown alone; while the display goes to the JUCE app it takes nothing, and a new connection
  (the shell started again after a JUCE screen) begins with a fresh baseline, so presses made in
  the JUCE app are never played again in the shell. It tells the engine that lists are on screen
  (`controllers.view` `lists`) on connecting and when it hands the display over.
- **The cursor** is apart from any selection: none until the first move, which shows it on the
  first item shown; a 2 px `focus` border, as the JUCE lists draw it; moving opens nothing; Cancel is Back (below), not a step that drops it first; it drops on a tap and when its screen goes; past the visible items the list turns a
  page.
- **Themes are the JUCE app's** (below): the same folders and the same choice.

## Session setup

What the JUCE app (now deleted) sent the engine when it started and when it reconnected, what each depends on,
and where it is applied now. The rule: what must hold whichever UI runs (engine policy, from the
device profile and the user's settings) is applied by the engine itself when it starts with the
profile, through one shared function; only what is a UI's own is sent by that UI.

| What (request) | From | Where it lives now |
| --- | --- | --- |
| The budget: `budget.set` with `cpu` (the reliability level's share, 0.75 at `instrument`), `memory` (80% of `compute.memory`), `available` (`compute.availableMemory`) and the memory classes (`device`, `system` = `osMemory`, `floor` = `performanceMemory`, `margin` 5%), off when they do not fit | the profile's `reliability` and `compute` | `set_up_session` (hosts/common/rust/src/session_setup.rs), applied by the engine at start with `--device-profile` (hosts/audio/rust) and by the JUCE app to an engine it starts (hosts/standalone/Main.cpp); before, Main.cpp's `started()` alone |
| The always-available apps: `memory.alwaysAvailable` | the profile's `alwaysAvailable` (default `oscairn.performance`, `oscairn.library`), each at its manifest's `memory.reserve` (the Apps folder, hosts/common/rust/src/app_manifest.rs; no built-in app has a manifest since the JUCE Setlist and Settings apps were removed, #285), or nothing for an app inside the UI, whose memory is `memory.shell`'s (#12) | the same |
| The device's package repositories: `packages.setDeviceRepositories`; and the most downloads at once, which has no request | the profile's `repositories`: `list`, `hideOfficial`; `downloads` | the same |
| Capture's buffer: `record.retro` | the configuration folder's `capture` (Settings' choice), else `compute.captureSeconds`, else 120 or 600 s by memory (`read_capture_seconds`, session_setup.rs) | the engine at start; the JUCE app for its own engine (Main.cpp, not for `--snapshot`) |
| The UI's own memory: `memory.shell` (new) | the UI process's resident memory | each UI, on connecting: the JUCE app with its setup (it was part of `budget.set`'s `system`), the Rust shell (ui/src/shell.rs) |
| The Performance last open: `performance.reopen` | the engine's own record | the engine itself at its start, not managed nor with `--startup-performance` (hosts/engine/rust/src/main.rs); the UI too (shell.rs), which keeps what an engine that asked already opened |
| The device's control groups: `controllers.set` | the profile's controls | the engine with `--device-profile` already took them, and it plays external controllers and Mackie Control (from the engine's MIDI inputs, feedback to its outputs) whatever UI runs; choosing a controller is `controllers.choose` |
| What the screen shows: `controllers.view` | the UI's lists, part and page | the UI (the Rust shell's `lists`, shell.rs) |
| The engine's options and environment: the audio device, panel, keys, keyboard (`Profile::configure_audio`, hosts/common/rust/src/profile.rs), `OSCAIRN_RELIABILITY`, the audio cores and worker settings | the profile | the desktop UI for the engine it starts (`engine_arguments`, ui/src/desktop.rs); for the engine alone, os/scripts/engine-args.py and the start script, as before |
| On reconnecting (the JUCE app's `Engine::attach`): `engine.attach` (a managed engine), `record.retro` when the length differs, `controllers.set`, `controllers.view` | the app's own state | the JUCE app, while it existed; the budget, classes and repositories were never sent again, which an engine started with the profile now applies itself |
| Opening an app: `memory.launch`, `memory.closed`; a process app's `apps.connect` | an app that runs as a program of its own, when it is first asked for something | the Rust UI's apps host (ui/src/apps/host.rs), not at start: `memory.launch` with the manifest's `memory.reserve`, or the most the app was measured to use where that is more (`app-memory.json` in the data folder, up to `memory.max`; [RFC 0025](rfcs/0025-resource-budgets.md)), before the app is connected and started (refused, it does not start and the asker is told why; when only the next song, prepared ahead, is in the way, a question over the screen offers **Let the next song go**, chosen with the dial, the knobs, the arrows or a tap, which asks again with `dropNext`), `memory.closed` when it ends; the engine's `app.close` and `app.kill` stop one let go to make room. The shell's own screens reserve nothing. A launch is now let go when the connection that asked it closes without `memory.closed` (a shell killed), as an app's own connections are |

After a Rust-path start (the engine started by the start script with the profile, then the Rust
shell) the engine reports the budget, memory classes, capture and repositories the JUCE-path
start gave. `session_setup_is_the_fantom_07s` (ui/src/tests.rs) checks the real engine against
the FANTOM-07's figures measured on a unit: `cpu` 0.75, `device` 1,040,187,392 B, `floor`
300 MiB, `margin` 49.6 MiB, `available` 200 MiB, the two always-available apps, capture 30 s. The engine applies the setup only with `--device-profile`, which engine-args.py
passes for a profile with a panel (the FANTOM-07 has one).

## Themes

`theme.rs` reads themes in the one format ([design-language.md](design-language.md#one-format)):
built-in folders beside the program (`share/oscairn/themes`, or `themes/` beside it), installed
ones in the configuration folder's `themes/<id>/`, the choice in `appearance.txt`, else the
profile's screen theme, else `themes/default`, else Oscairn Dark. A theme chosen here is the one
the shell shows; the shell reads the choice once a second (a small file; nothing is drawn unless it
changed) and a switch repaints the window once. Every color, the radius, the type scale and the
font family on the Rust screens come from the `Theme` global `theme.rs` fills (`slint/theme.slint`
holds only what shows before that); a key a theme lacks or cannot use is the default theme's.
The resource bars fill with `accent`, then `warning` and `danger`; cursors are a `focus` border.
Without a theme folder on disk (a development build) the themes this program was built with are
used, with the built-in Inter font.

## The top bar carries the chrome

Every screen but Home has Back on the bar, and no screen draws a Back button or a title row of its own (a test reads
the screens' .slint for one). The bar's left side is Back (an arrow), Home and the open apps (below), side by side in the
places a phone has them, then the shortcuts and the title: the path of what is open (the
Performance's name and scene in a field on Play, where a tap is Save As New; "Keys", "Keys › Insert effects › Chorus",
"Parts › Mixer" below it), shortened from the left (`… › `), then its last part shrunk to 70% of the type, then cut. Then
the screen's own actions (the parameter pages' Search, Routing's "+ Plugin", "Parts collapsed" and "Meters", the Mixer's
strip and send pagers), then Undo, Redo, Save and the rest, then the recording mark, the tempo and the meters. "Reload fresh" (`performance.reload`; asked about first when `performance.info` says there are unsaved edits, the loading chip while it runs, the engine's refusal said as a notice) is menu-only: never a button, it is in "More", which a wide bar shows as a button after its actions; on a panel SHIFT with WRITE (`navigation`'s `reload`) does the same from any screen, unless a question is open. "New Performance" (`performance.new`, issue 921) is menu-only too, on the Performance app's screens and the Library's Performances: an empty Performance in place of the open one, unsaved changes asked about first. A narrow bar
folds all the actions to icons and then into one "More" before it cuts anything; Back and the recording mark stay. "More" is
an icon button (the three dots, `ellipsis-vertical.svg`, labeled "More" for accessibility) at the right end of the action
area, directly left of the meters, in the cursor's same order (after the title); the room it gives up goes to the title.
Without touch: Back is the bar's first cursor stop, Home the second, then the open apps and each shortcut (a dimmed icon is no stop), and Cancel (Escape; a device's back button, `cancel` in its panel
map, which the engine counts in `controllers`' `navigation`) is Back in one step from anywhere on a screen, whatever the
screen's cursor or a value being changed is doing; a menu, a keyboard or a dropdown over the screen takes the Cancel
first. The bar is entered with the list's cursor left on its row, for the actions on that row, by the third pane's control
(the FANTOM's CURSOR LEFT, at the last stop, and RIGHT, at the first) or Tab; moving up out of the top of a list enters it too. Back goes one step up the path: out of a screen to the one it was opened from, up a level of the chain or the
sound chooser, closing the Part's list of devices. Each screen has the old header row's height (a touch target and a gap)
for its content.

## The top bar

From the left: Back, Home, the open apps' icon and the shortcuts, on every screen and never moving (#941, #947), evenly
spaced at the bar's gap, or wider where the device profile's `screens[].topBar.iconSpacing` asks (design units, 0 to 64;
the FANTOM-07's is 16, so a finger hits the icon it means, #961): Back where there is nowhere to go back to and Home on Home are dimmed, not left out. The
shortcuts (#942): an icon for each app the person chose in Settings' Top bar page, Performance (a musical note) and
Library unless they chose otherwise (`top-bar.json`'s `shortcuts`, a list of app ids in order; an empty list, none),
each opening its app as the switcher does, the Performance app where it was left, and drawn in the accent color while
its app is shown. Every icon of the bar (these, More, Record, Capture, Undo, Redo and Save) is drawn bare, with
no button around it. Undo, Redo and Save (a floppy disk) are icons at every width (#962), as are the screens' own Play,
Stop, Rename (a pencil) and Delete (a trash can): the Recorder's, and the Library's Audition (Play, Stop while it plays);
each keeps its whole label, Undo's edit included, as its accessible name and in More. Then where the musician is, the open Performance and its
scene (`performance.info`, `graph.get`, asked again on each `graph.changed`), Panic (#960: an octagon with a cross,
`octagon-x.svg`, after the actions and the recording mark, on every screen and never folded into More; a tap or a press
where the bar's cursor has it asks `notes.panic`, as quick settings' All notes off does, and the touch lock does not stop
it), the tempo
(`transport.get`; a tap on it, or a press where the bar's cursor has the stop before its last, opens [the tempo popup](#the-tempo-popup))
and the resource section. Everything right of the Performance has a fixed
width, so a changing figure never moves anything.

A narrow bar gives up, in this order, only as much as it must (`slint/topbar.slint`: the widths of the items are
measured, the stage is chosen by what the Performance's name would be left with): the actions' words (those with an
icon are icons already; then all the actions fold into one "More", a menu of them: the cursor's one stop, a press or a tap
opens it, a disabled action cannot be chosen; the icon button is `Columns.action` wide, at the bar's right end before the meters)
while the name keeps 16 small-type heights of room; then the name's
room goes down to 9 (its text shrinks to 70%, then is cut); then the meters lose their names (CPU, RAM), then half
their bars' length; last, a slow disk's "disk slow" is shortened to "slow". The recording mark and the tempo are never
dropped. In the roomy odd test theme (type 1.39, spacing 1.6) the parts that never give way are wider than 640 or 826
with a slow disk: it overflows there (tested only from 1200 across).

A take recording (the hardware REC button, or any app's) shows between the Performance and the
tempo on every screen: a dot, "REC m:ss" and "disk slow" when the writer is behind, in the danger
color (once: Play has no mark of its own). It is what the JUCE record buttons show (`RecordButtons`), read as
they read it: `record.get` once with the first `status` of a connection (it also says how many seconds the retroactive buffer keeps), then the engine's `record`
topic (a take's state or time changed: at most ten a second while one runs, none at rest), the first take
`waiting` or `recording`, its `frames` over its `sampleRate`. Record and Capture are the last two actions of every
screen's bar, Home's included, as the reference draws them over every app: Record starts a take (`record.start`) or ends
the one recording (`record.stop`); Capture saves the last 30 seconds the buffer keeps (`record.start` from `secondsAgo`,
named for the Performance; off while the buffer keeps nothing). They are icons, and words in More.
A `status` is compared by what the shell reads of it (the inputs and outputs, the failures, the keys held, the audio
device, the memory the workers hold in whole MiB, and the load as the whole percent the bar shows: the engine's per-worker
figures change with every one and are not compared); one that says what the last said asks nothing and draws nothing, a
changed load moves the figure only, and something else changed asks `memory.state` and `transport.get`, at most twice a
second. The tempo follows the `transport` topic.

On the Performance app's screens (Play, Part, the chain, the sound chooser, the parameter pages, the
scene's setup) the bar also has the screen's actions after the Performance's name: "Undo <edit>" and
"Redo <edit>" (`edit.history`, asked on entering a screen and on each `graph.changed`; `edit.undo`,
`edit.redo`), "Save" (`library.save`: over a Performance in the library at once, else the name asked
on the text keyboard; the name on the bar is Save As New) and then the screen's own (`then` in topbar.rs): on Play
"Scene", "Learn" (where the device has knobs to learn, or a MIDI input besides its own keys is connected) and, last, "Edit", which opens the Parts list; on the Parts list,
the Mixer, Controls, Routing and the panel "Play", which goes back to Play. What an action says
(Saved, the engine's refusal) replaces the Performance's name for four seconds. Without touch the
bar has a cursor: the third list pane (`move:2`), Tab, or the dial moving up out of the first row of
Play, Part, the chain or the sounds list; it moves along the name and the actions, Confirm does one,
past the last or Cancel gives the cursor back to the screen. The parameter pages (grid.rs) are
reached by `move:2` and Tab only: they need a hook for the dial.

The resource section shows two meters, CPU over RAM:

- **CPU** is how full the CPU is for the audio: `session.status`'s `cpuLoad`, the audio device
  callback's share of each block's time (JUCE's `getCpuUsage`), the figure the JUCE top bar
  shows beside the tempo. 100% is a callback that takes the whole block: the next one is late
  and the audio breaks up. It is not the whole machine's CPU use.
- **RAM** is the device's memory in use: the profile's `compute.memory` (992 MiB on a FANTOM-07;
  else the budget's `device`) less what the system has available (`memory.state`'s
  `systemAvailable`, Linux's MemAvailable less CmaFree), as a share of it. 100% is nothing left available.
  Shown as "–" where the engine cannot tell (macOS reports 0).
- Each is yellow from 75% and red from 90%, as the JUCE bar colors the load.
- **What shows:** for each of `cpu` and `ram`, `both` (a bar and its percent), `bar`, `percent`
  or `none`. The default is both on every device (the profile's `screens[].topBar` is no longer read for it), and the user
  chooses in Settings' Top bar page (Bar and percent, Bar, Percent, Hidden), which keeps it in the configuration folder's `top-bar.json`
  (beside `appearance.txt`; `OSCAIRN_CONFIG_HOME`, else `~/.config/Oscairn` or
  `~/Library/Application Support/Oscairn`). The page (`settings_look.rs` `TopBarPage`) writes the file
  and the bar shows the choice at once.
- **Fixed width:** the names' column, a bar column when either meter has a bar, a percent column
  when either has a percent; the percent is three fixed digit cells and the sign, so "1%" and
  "100%" take the same room whatever the font. The tests render all sixteen settings with 1%
  and 100%, tempos of 5 and 999.9 and a very long Performance name and check that the section
  and the tempo never move.
- **Cost:** `status` comes at most four times a second; the meters move at most twice a second
  (`memory.state` and `transport.get` are asked only when something besides the load changed), and a property is set only when what it
  shows changes (a whole percent, the tempo's text). The tests check that an update repaints a
  rectangle inside the section and that no pixel outside it changes, and that nothing is drawn at
  rest.

At its right end the bar also has (#68):

- **The MIDI mark,** a dot inside the tempo's width while keys are held on a MIDI input (`session.status`'s `heldNotes`). It is
  what the status already says, so nothing more is asked or counted: a note shorter than a status (a quarter second), a knob
  or a clock does not light it.
- **The time,** only where the profile's `clock` says the device knows it: `rtc` (once the clock has been set) or `network`
  (once a time server has set it). A computer shows none, its own does; no built-in profile says one yet. It is the first thing a
  narrow bar leaves out: it shows only where the title and the actions keep their room. One timer a minute, none without a clock.
- **Quick settings** (`shell/quick_glue.rs`): a touch on the clock or the meters (on the tempo where the bar has room for neither), or
  the bar cursor's last stop, opens a menu
  over any screen: All notes off, Stop (while the transport plays), the output level, the way to [the tempo popup](#the-tempo-popup), its clock, the Audio,
  Controllers and Appearance pages of Settings, and the **touch lock**: the screens take no touch, and of the bar only Back and
  these marks do; the panel's controls all go on. It lasts until quick settings ends it or the UI starts again.
- **The banner of a plugin that failed** (below, Waits) leads to the Parts list: a touch on it, or quick settings' first row.

## The app switcher

`switcher.rs`, `slint/switcher.slint`, `shell/switcher_glue.rs` (#274): the open apps as a list over the screen, the one
used last first, opened by the icon beside Back on every screen's bar, Home's included, and by a panel button whose map says
`navigate` `apps` (a second press puts it away; on the FANTOM it is MENU, which the engine counts itself, as it is not on the panel's bus). The list is `memory.state`'s `recent`,
with `running`'s `reason` and `locked`, read as it opens, after each thing done in it, and with every later `memory.state`.

| Row | Drawn |
|---|---|
| In memory | the app's icon in the accent, its name, "In memory" or "On the screen" |
| Busy (`reason`: the app reserved itself) | the reason as a chip with a steady dot ("Recording") |
| Locked | a padlock and "Locked: stays in memory"; the lock icon button shows locked/unlocked, the x icon button is off |
| Let go by the engine for memory (`letGo`) | the icon without its color, the name in the muted ink, "Closed to free memory" |

Each row's buttons are icon buttons: a padlock (lock/lock-open) for Lock/Unlock, and an x for Close. The "Open apps" header
has a Clear all button (trash icon) that closes every app neither locked nor busy.

Every color is the theme's. A row opens its app: on its own screen, or in its window on a computer; the Performance app on
the screen it was left on while the same Performance is open, else on Play. Lock and Unlock (`memory.lock`, `memory.unlock`)
are only on an app the engine runs as a program of its own: the shell's own apps are the shell's memory. Close is
`memory.letGo`; a busy app is asked about first and then closed with `force`. The app on the screen closed, the shell
goes Home (on a computer its window is hidden).

The switcher suppresses Play's `params.changed` subscription while it covers the screen (#948), so the software renderer
does not repaint Play's region under the semi-transparent scrim.

Without touch: the dial, the first knob and up and down move over the rows; DEC and INC, the second knob and left and
right move to the row's lock and close icon buttons; a press does what the cursor is on; EXIT puts it away. The cursor
starts on the first app that is not on the screen, so opening it and pressing goes back to the app before. The bar is
reached as on every screen: the dial up out of the first item, Home's tiles included.

An app that runs as a program of its own has no screen in the shell yet, so its row says so when opened; and such an app
is in the list only once its host starts it through `memory.launch`, which `apps/host.rs` does not do yet.

## Between the Library and the Performance

One press each way (#275), `switch_library` in `shell/switcher_glue.rs`: a panel button whose map says `navigate` `library`
goes to the Library from any screen, and from the Library to the screen the Performance app was left on (Play, when another
Performance was opened meanwhile). A question or the text keyboard is answered first; with an app in front it brings this UI back.

- **The button is the device's**, chosen in its [panel map](panel-map.schema.json), so there is no setting for it: on the
  FANTOM it is SINGLE TONE, whose own job on that keyboard is choosing a sound and which did nothing here.
- **By touch** the way is the bar's Performance and Library shortcuts (#942), which are there unless the person took them
  out, or the app switcher's icon and the row of the other app, the one the cursor starts on.

## Waits

The rule: **an expected wait shows the loading indicator; the banner is for unexplained faults.** Opening a Performance is a
normal wait (a fraction of a second to a few seconds; 4 to 20 s for a big one on the FANTOM, docs/control-protocol.md,
"Long requests"), so it never reads as a fault.

- **The indicator** is `slint/loading.slint`, one component with a text and an optional progress (0..1; negative: none,
  and the bar sweeps), its thickness and sweep period the theme's
  (`Theme.loading-bar`, `loading-segment`, `loading-period`; a test reads the file for a literal). As the top bar's chip
  (`filled`) it is a yellow pill: `Theme.loading-background` (the theme's `warning` unless a theme restyles it) with
  `loading-text` (`on-warning`, black or white, whichever reads better: a test holds 4.5 to 1 in every theme) in the bar's
  label size, the bar inside it in the text's color; unfilled it is the bar alone (a tile's or a row's foot). Others use it as is (a library opening, a package
  install, an export). It sweeps through `animation-tick()`, so the window redraws only while it exists: the shell makes it
  while a wait lasts and removes it when it ends, and a test holds that no frame follows (`tests/loading.rs`).
- **Where:** the top bar's title area, as a chip at its right edge, "Loading NAME", beside the Performance that is still
  shown (the title's room shortens for it; the chip is at most half of it and its name is cut with an ellipsis, never
  wrapped, and nothing else on the bar moves). On the Setlist the slot being opened, and in the Library the row, also have the
  bar along their foot (the row's old "Opening" text is gone). Nothing covers the screen, nothing blocks Back, EXIT or the dial.
- **What names it** (`shell/wait_glue.rs`): the name the UI itself asked for (the Setlist's slot, the Library's row: not while
  the question about unsaved changes is open, as nothing has been asked of the engine); "Loading the last Performance" for
  `performance.reopen`; "Loading a Performance" when the engine's busy answer names a load another client asked for
  (`data.busy`, then `engine.busy` ends it); "Working" for another long request. The engine's `performance.loading`
  (docs/control-protocol.md, "Long requests") gives the last two loads their name.
- **How far it is:** the same notification counts the plugins loaded, and the chip's bar fills with them. It sweeps while none
  is in yet, while the player's own choice waits behind another client's load (the chip names the player's, the count is the
  other's), and with an engine that tells no count (an older one). The Setlist slot's and the Library row's bars sweep.
- **Busy answers** during a load are never errors: reads and steps are asked again as before (after `client::BUSY_RETRY`,
  100 ms, the Library's and the Setlist's alike: the Setlist's refused load stays "opening" meanwhile), and a screen that shows a refusal
  says "Still opening a Performance. Try again in a moment." (`client::refusal`), not the engine's text. What the UI asks by
  itself says nothing: what it asks on connecting (its memory, `performance.reopen`, the Performance, the counts, the setlists)
  while the engine still opens the last Performance is asked again on `engine.busy`, or for the Library's reads after 500 ms. An edit refused during a
  load is not retried: it would land on the Performance that opens next.
- **The banner** under the bar stays for four cases and says what is happening in plain words, in the danger color so it
  reads as something other than the yellow chip; it takes its own room (the screen starts under it, nothing is hidden) and the
  chip steps aside while it shows: the connection lost, a wait far past its usual (30 s, half as long again as the slowest
  measured load: "Opening X is taking much longer than usual. Wait for it, or restart the instrument if it never ends."), and a request that is no load, no
  install, with no answer after 2 s (reading a setlist: "The sound engine is slow to answer..."); and, after those, a plugin that
  failed ("Rhodes is silent. The Parts list says why."), until the Parts list is opened or the plugin plays again.

## The Setlist

`setlist.rs` and `slint/setlist.slint`, from the prototype, in the owner's layout (2026-11-21): no
sidebar and no footer.

- **The top bar** is the system's, with the screen's two actions: Play, which opens Play, and Edit, which turns the editor
  mode on and off (reached by the bar's cursor, `move:2` or Tab, like any screen's actions).
- **The setlist bar** is one row directly under it, where the Library has its row but a quarter
  taller than a touch target (`Theme.tall-row`, the touch target times `tall-row-scale`). **Previous**
  and **Next** are at its right end, the theme's small button each; the **setlist chooser's stop** (it
  names the setlist open; "No setlist" with none) and the **banks' dropdown** (a setlist's
  `pages` are its banks: the bank's name, or "Bank N" without one, and "n/m") share the rest equally.
  Nothing else is in the bar. The footer's texts: "Set 1 (1/2)" is the banks' dropdown's; "1–9 of 30"
  shows only when a bank has more slots than a view, as a line directly under the last row (where the
  Library has its count); "32 slots" and the name of the slot chosen are gone (the loading chip and
  the slot's own marks say what opens); why a slot did not open, and a refusal, are said in the top
  bar's title for four seconds, where the bar's actions say theirs (`Bar.notice`), on the Setlist and
  on Play.
- **Previous and Next turn the bank**, as on the reference keyboard: the bank before or after is
  shown, nothing is asked of the engine and the slot playing stays the one it was; a song opens only
  when it is chosen. At the first and last bank the button is off (no wrap). With one bank the banks'
  dropdown and both buttons are shown off, so the row never moves.
- **The banks' dropdown** opens the shared menu (`menu.rs`) over the screen: its list with a border cursor, the
  one shown ticked and the cursor on it; the dial moves, nothing is shown until the press (nothing is asked of the engine),
  Cancel closes it unchanged.
- **The setlist chooser** (`setlist/panel.rs`, `slint/setlist_panel.slint`, issue #353) is a panel over the slots, which show
  dimmed at its edges: at the left every setlist, the one open ticked and under the cursor (a press opens it, `setlists.get`,
  and closes the chooser); at the right Go to... ([quick access](#quick-access)) and what is done with the one open: New setlist..., Rename..., Description..., Tags...,
  Color..., Duplicate, Export... (the file chooser, then `library.export`), Import..., Delete... (asked first) and Close. What
  needs a setlist is off with none. Import opens the Library's own file chooser and nothing of the Setlist's; Back from the
  Library is then the Setlist, whose lists are read again. The dial and the arrows walk the list and then the lines at the
  right; EXIT, Back and a tap beside the panel close it. A longer list scrolls continuously, only the rows near its view made.
- **The slots** of the bank shown have all the room under the bar, a view at a time (the setlist's
  grid, or as many list rows as fit), scrolled continuously by the row's pixels (a row may show in part at an edge); the cursor leaving the view scrolls it the least that shows the cursor's row whole, and past the
  bank's end goes on to the next bank. Confirm or a tap opens a slot (`library.load`); a slot
  chosen while one opens waits and opens next, the last chosen winning, as the JUCE engine client
  queues library loads; a load refused as busy (`-32009`, another client's long request) is tried
  again as the next.
- **The neighbors are loaded ahead** (`setlist/ahead.rs`, issue #475), so going to one only switches. After each switch the
  engine is asked for the next slot, then the previous, then outward, up to three each way: slots that open, each Performance
  once. Each `performance.prepare` names one more folder than the last (`directories`, nearest first), so a slot pressed
  meanwhile waits behind one of them at most; asking stops at the first that does not fit beside what plays. An edit that
  changes the neighbors, and a Performance of the setlist opened elsewhere, do the same. The engine decides what it can hold
  and gives the farthest up first; the open Performance never pays for a neighbor.
- **The warm icon**, a small flame in a slot's upper right corner (a list row's right end) in the box's ink or the theme's
  secondary color, says the engine holds that Performance ready; the one playing has it too. It shows what the engine reports
  (`held`, and `performance.warmth` once when the UI connects and whenever `memory.state` says the prepared entries take
  another amount), so nothing is asked at rest. A give-up shows with the next status whose worker memory changed: plugins in
  the engine's own process report none, and theirs shows at the next switch.
- **A slot's color** (its own, else its Performance's) is its whole box, in the grid and in the list,
  whatever the theme's `rows` says; its number, name and note are white on it, black only on a color
  too light for white (`theme::white_first`: white while it is 3 to 1, the large-text threshold). A slot without a color is the theme's
  surface as before, an empty slot the background with nothing in it, a placeholder its name with
  "(placeholder)" under it. The slot playing has its name bold and, without a color, the accent edge
  and the raised fill; on a colored box, a bar of the box's ink set inside its left edge and its
  number on a chip of that ink. The cursor is the focus border, with a hairline of the box's ink
  inside it on a colored box, so neither mark depends on the color under it.
- **The text is a stage screen's**, read from playing distance. A tile's name is the theme's
  `display` size (32) on up to two lines, broken at a word and then cut, under the band the number
  has at the tile's top; a name that does not fit the lines the tile has steps down to 0.8 and then
  0.65 of it (a 4 x 4 grid at the keyboard's scale has one line). A list row's name is one line of
  the `headline` size (26) in a row as high as before: a view holds 9 rows at 1280 x 720 and 5 at the
  keyboard's 1.55 (a bank longer than a view, with its line under the rows). The number is the body
  size, bold; the note (why a slot does not open) the small size, under the name. The bar's dropdowns
  and buttons are the title size.
- **Without touch**, one cursor: pane 0 (E1 on a FANTOM-07) moves it along the setlist bar's four
  stops (five in editor mode, Edit before Previous, which opens the banks screen), pane 1 (E6) over the slots, and each drops the other's. The VALUE dial and Up and Down walk
  through both: up out of the first bank's first slot is the bar's last stop, down past it the slots
  again, and up out of the bar's first stop is the top bar. A stop that is off can hold the cursor;
  a press on it does nothing. **DEC and INC** turn the bank, as Previous and Next do (nothing opens,
  no wrap): the panel map gives them `step`, its own total in `controllers.navigation`; with a menu
  or an overlay over the Setlist, and on every other screen, a step is the `move` it was before.
- **The previous and next song** are not on the screen any more but work as before: Left, Right, Page
  Up and Page Down here, as in the JUCE Setlist (page turners send them), and Play's Previous and
  Next and its page keys (`step_by`, as the JUCE Play asks the Setlist app to). The bank shown follows
  the song stepped to.
- **The slot playing follows the engine's open Performance**, whoever opened it (the Library, Home, a
  program change, a panel action): each `performance.info` the shell asks (at a connection and after
  each `graph.changed`, so nothing more at rest) gives its library `id`, and every slot whose `id` is
  that one is marked playing (a song twice in the setlist is marked twice); none is when it is not in
  the setlist or the Performance is not from the library. Unsaved edits keep the `id`, so the mark
  stays. The slot stepped from (`current`, the one kept in the state file) is the slot chosen here
  while it holds that Performance, else the first slot that does, else none (the next song is then
  the first). While a slot opens here the report of the Performance before it is not followed. The
  screen opens on the bank of that slot when there is one, else on the bank last shown.

- **Editor mode** (`setlist/edit.rs`, issue #353), the top bar's Edit: a tap or ENTER on a slot selects it and opens nothing,
  and the editor bar along the bottom has Add slot (an empty one at the bank's end), Delete (a filled slot is emptied, so the
  others keep their numbers; an empty one is removed), Move and Copy (armed, then the slot to go to, on any bank: Move swaps
  with a taken one, Copy asks before it replaces one), Color, Title and Done. They act on the slot under the cursor, else the
  last one the cursor or a tap was on in the bank shown (a bank turn leaves it behind). ENTER on a filled slot goes on to the
  editor bar; the dial down past the last slot reaches it too. EXIT leaves one step at a time: the banks screen, an armed Move
  or Copy, editor mode. Each filled slot also has a grip and Up and Down (#962), at a list row's right end or a tile's upper
  left: the slot dragged by its grip onto another swaps with it as Move does, and Up and Down swap it with the slot before or
  after, in the bank shown only. The profile's `screens[].reorderControl` picks `drag`, `arrows` or `both`; without it, both,
  and arrows on a device whose screen is not touch.
- **The Performance picker**: an empty slot chosen in editor mode opens the Library over the Setlist, a
  [sub window](design-language.md#sub-windows) that takes a medium screen whole and is a panel on a large one
  (`library/mod.rs` `pick_for_slot`, `LibraryState.popup`): its list, search, Details and sidebar (Favorites, Recent, the
  libraries, the tags) as they are, the Performances alone, none of its own actions, and a press chooses. The slot takes the one
  chosen; Back, EXIT and a tap beside the panel leave it empty. The bank and editor mode stay, and the Library's own tab is
  there again after it.
- **The banks screen**, the setlist bar's Edit in editor mode: the banks at the left, scrolling as the chooser's list does, with
  **+**, **−**, **▲** and **▼** under them (a bank added after the one selected, the selected one deleted, asked first when it holds
  slots, and moved); at the right the selected bank's Name and the display settings, Display (list, scroll, grid), Columns and
  Rows (1 to 8; left and right step them, a press steps up), which are one setting for the whole setlist as the format stores
  them, and Done.
- **An edit** (`setlist/manage.rs`) changes the document `setlists.get` gave (so nothing the screen does not
  show is lost), saves it whole with `setlists.save`, then asks for the setlists and the setlist again and shows it with the cursor
  where the edit left it; a new setlist is a save of a document with no id and one empty bank, a duplicate is `library.copy`, a
  delete `library.delete`; an engine refusal is said in the top bar. The slot stepped from, the one opening and the one waiting
  follow their Performances through the change. Adding a Performance to a setlist from the Library (an action on a
  Performance) stays in the Library.

### Quick access

A Performance of the open setlist called up by its bank and its number (`setlist/recall.rs`, issue #21). A slot's
number, on the screen and here, is its place in its bank, from 1, so it starts again in each bank.

- **Numbered buttons**, where a device has them (its [panel map](panel-map.schema.json)'s `navigate` actions `number`
  and `bank`; the FANTOM's are under its pads): a press opens that slot of the bank shown. BANK makes the next number a
  bank's, which shows that bank and opens nothing; BANK again takes it back. So BANK, 2, 5 is the second bank's fifth
  slot. A Performance that assigns such a button plays it instead, except on a screen with lists.
- They work on every screen, which stays shown. Away from the Setlist and Play the engine is asked first
  (`performance.info`) whether the Performance has unsaved edits: with any, the slot does not open and the bar says so.
  Under a menu, a question or a keyboard, in the setlist chooser and in the setlist's editor, they do nothing.
- **Typed**: the setlist chooser's Go to asks for the number on the on-screen keyboard, open on its digits; with a computer's
  keyboard a digit typed on the Setlist or Play starts it. `5` is a slot of the bank shown, `2.5` (or `2 5`, `2-5`) the second
  bank's fifth slot; Return opens it, Escape does not. This reaches banks and slots past 16.
- The slot opens as one chosen on the screen does: one at a time, the last chosen winning. A number with nothing there
  is said in the top bar.

Not built: a choice per setlist of how numbers are entered, a setlist kept for this while another is edited, pads and
scene buttons as selectors, and Bank Select and Program Change ([RFC 0012](rfcs/0012-sync-external-midi-and-multi-device.md)).

The setlist open and the slot playing are kept in the JUCE Setlist app's own state file (the data
folder's `AppData/oscairn.setlist/state.json`), so either opens where the other left off.

## Play

`play.rs` and `slint/play.slint`: the JUCE Performance app's first view (PlayView.cpp) for the stage.
Home's Performance tile and the Setlist's Play (its top bar action) open it (Cancel goes back to where it was
opened from); Edit, the last action of the top bar, opens the Parts list (below).

- **Shows:** the open Performance's name and scene in the top bar as everywhere; eight scene tiles
  along the top (the one playing filled in the accent with an accent border); below them a strip per
  part, then per bus, each with its name, its sound (the first Instrument in its chain, "No
  instrument" otherwise) and where it plays from (`Any device · C2–C7 · −12`, `Audio in 1`, `Its own
  notes`; a bus: `Bus · its first plugin`) as PartsModel.cpp's `readParts` words them, a level
  fader (the JUCE faders' skew: a quarter of the way up is half the travel), a meter of one or two
  bars (the first channel, and the loudest of the others) along -60 to +6 dB in the three zones,
  mute (M) and solo (S); a strip is dimmed while its part is muted or another part's solo
  silences it. The master (Performance level) is pinned at the right. Previous and Next show at the
  ends of the scene row while the open Performance is the Setlist's slot playing (`performance.info`'s
  `id` against the Setlist's `current`), as the JUCE Play shows them. The strips show as many at a
  time as fit (as many as the screen holds at 110 px each); the cursor past them turns a whole view (the strips are a row across, not a scrolling list).
- **Without touch:** pane 0 (the left knob, E1) moves a border cursor over the scenes, pane 1 (E6)
  over the parts, the dial the pane last touched; a press (ENTER) on a scene selects it
  (`scenes.select`), on a part selects it (the Part screen, below); EXIT drops the cursors, then goes
  back. After the last part come the master and the controls panel's cells. Keys: Left and Right move along the pane last touched, Up goes to the scenes, Down to the
  parts, Home and End the first and last, Page Up and Down are Previous and Next (as in the
  Setlist), Return confirms, Escape cancels. Touch: a scene tile selects, a tap on a strip's name
  selects the part, M and S toggle (the one-press mute on the panel is gone: a press opens the part,
  where mute is a row), a fader
  is touched or dragged (`parts.level`, `master.set`, sent each time it moves a hundredth).
- **From the engine:** `graph.get` (the shell already asks it on each `graph.changed`; with it Play, while it shows, asks
  `assignments.get` and `play.get` for the controls panel), `controls.changed` for levels and mutes moved live (subscribed on opening Play
  and ended on leaving, because it comes up to 60 times a second), and `parts.meters`, asked by a
  100 ms timer that runs only while Play is shown, one request at a time (a slow engine never gets
  a second), and that stops after two seconds of answers with no signal in them (the peaks hold and fall, so a tail is
  seen out) until something wakes it: a status whose keys held or inputs changed, `graph.changed`, `controls.changed`,
  `controllers`, a request the shell sends that may play (`notes.*`, a scene, a level, a value, undo), or a `transport`
  that plays. The shell at rest wakes for nothing and asks nothing (measured against the real engine,
  ui/REAL-ENGINE.md). A note shorter than a status interval (a quarter of a second) that is in no `status` is not
  metered until the next wake; an engine push of the levels would remove that. No new engine request.
- **In Play now** (ui/PERFORMANCE-APP.md): the "+ Scene" tile (`scenes.add`) and, from the top bar's
  Scene action, the Scene screen (`scene.rs`: store, rename, the scope's six kinds, glide, curve,
  launch and its tempo); the master as the last stop of the right pane, a press then the dial moving its fader; the
  "No MIDI device" line with its two links (the keyboard, Dismiss, kept in the JUCE app's
  `keyboard.txt`), shown where the profile offers the on-screen keyboard; a take recording, in the
  top bar only (the JUCE Launcher draws it once over every app).
- **Parameters left alone** (`aside.rs`, a row of the Scene screen under "Parameters and controls"): what no scene
  recalls, for the whole Performance (`sceneUntouched` for plugin parameters and `sceneUntouchedParts` for per-part
  level/pan and sends). Under each part it lists `<part> › Level & sends` (opening switches for `Level & sends`,
  `Level & pan`, and `Sends`) alongside each plugin in that part with "Recalled", "Left alone" or "3 of 12 left alone";
  a press on a plugin opens its groups (the pages its parameters have, and "Not on its pages" for the ones it hides),
  then a group's parameters, a switch each. "All parameters" and "All of <group>" switch everything under them in one
  press, and "Every plugin's output level" every parameter whose role is `level`; a switch over a mixed group leaves the
  rest alone too, and a second press recalls all of it again. The panel names what is left alone, by part and plugin.
  A parameter or part mix control taken back gets its value of now in every scene (the engine's rule), which the message
  line says. Without touch: the dial or left knob moves, a press opens or switches, Cancel goes up a level with the
  cursor where it was. Requests: `params.list` for each plugin, one at a time and again only when its `parameterRevision`
  moves, and `scenes.untouched` with the updated `parameters` or `parts` list. A control (macro) a scene recalls still
  moves its target, left alone or not.
- **Layout** (`slint/play.slint`, reflowing for any window and theme): as PlayView.cpp divides a dense
  screen. The scenes take a touch target's height (more where the theme's type is large) and eight tiles across,
  each name across the tile under its number, shrunk to 70% before it is cut (`FitText`); the knob row takes a
  quarter of the height (the grid's knob tile at most, 70% of it at least) with its tiles side by side and the
  buttons in a column at its right (Performance and the part stacked, the bank button beside them), not a row
  of their own; a knob that plays nothing shows a dash. Under the knob row come the no-MIDI line and Learn's
  line when they apply, then the strips, and a line under them only when it has something to say (the engine's
  refusal, or "Parts 1-6 of 14" when some parts are out of view). A strip's name and sound shrink to 70% before
  they are cut; its marks are a touch target tall, three quarters of that on a short strip. At the FANTOM-07's
  826x465 logical pixels (1280x720 at 1.55) the scenes are 98 wide, the knob row 104 and a strip's fader travels
  131 (before: 38; the tests: at least 72 in every theme at 1280x720 at 1 and 1.55 and 800x480, 36 with one of the
  lines shown; with two at once, only what is left). `PlayState.layout` publishes the areas for the tests.
- **The knob row** (`row.rs`, `knobs.rs`, drawn by the grid's tiles: `grid::row_layout`, `TileRow`): a
  tile for each knob of the profile's screen group (else the first assign group, else a computer's
  four), showing what the engine plays on it. The engine has no request that returns that, so the
  shell resolves it as `core/control/rust/src/session/controller_input.rs` does (`knobs.rs`: the banks, roles from
  names, overrides) from `graph.get`, `params.list` (only the plugins of the part whose own controls
  the knobs follow) and, for a group that is not a screen group, `assignments.get`; the part and the
  group's page are published with `controllers.view` (`part`, `positions`), as the JUCE `Engine::
  setKnobPart` and `setControlPosition` do, and the screen page stays empty (with none a device's
  screen knobs play Play's row). Because the knobs then play, `lists` is false while Play (and a
  parameter page) is shown: the panel's navigate controls (E1/E6) play knobs there, and the dial and
  the cursor keys move the cursor (scenes, the knob row, parts). A part opened from Play is the one
  selected: the Performance/part buttons and the bank button are stops of the row. Learn is the top
  bar's action where the profile has an assign group of knobs (the JUCE condition, a panel with `row:N`
  knobs, holds on no profile) or a MIDI input besides the built-in keys is connected, whose controls need no
  profile (#889): `controllers` says which control moved, a part's level (or its M, a
  second stop on each strip while Learn waits), a scene or a knob is the target (`assignments.set`).
- **The control popup** (`ui/slint/popup.slint`, shell.rs `show_popup`, issue #513): a card over every screen, until 1.5 s after the
  last move, with the name and value of the control (macro) a knob moves; the Start page's "Control popup" turns it off. A knob that has
  not picked the value up yet shows it from its first move (issue #897): the filled handle stays at the value and a hollow one is where
  the knob is (`controllers`' `waiting`), until they meet. A control with one parameter target (not a relative one) shows that
  parameter's own text (`params.text`: Off and On, a choice, 1.2 kHz) in place of a percent, and a stepped one's bar at its step
  (issue #929): the node's `params.list` once at its `parameterRevision`, then `params.get` and `params.text`, one at a time.
  A relative encoder on a stepped parameter moves it one whole step a detent (the engine's, also #929), so the popup's text
  changes with each detent.
- **The controls panel** (`play_controls.rs`, issue #513): a cell for each physical control the Performance assigns, and only
  those, in the order of the profile's control groups and then by number: the control's name, what it plays, its value in the
  target's own words and a bar of where that stands. The label is the target's name (a drawbar parameter's own, "16'"), the first
  target's when a control has several, or the control's own when the target has none. The Performance keeps one choice, "Play view" in
  the top bar's "More" (`play.set`): Mixer (the strips), Controls, or Both side by side; with none made it is Both when it assigns a
  fader and Mixer otherwise. After those the same menu lists the plugin pages the Performance offers ("Drawbars · Organ"), each
  opening Part Edit on its plugin at that page, Back returning to Play; a plugin's page puts itself on that list or takes itself off
  with "On Play" in its top bar (lit while it is on), worked on the list read afresh from the engine. A press on a cell (or a tap) asks for a label of its own, kept with the Performance; a blank one brings
  the automatic label back. The cells follow the master on pane 1's cursor, which goes back up out of the first one; Up and Down go
  by the panel's rows; a panel longer than its place scrolls with the cursor, and has the shared scroll bar. While Learn is on the
  strips show, as they are what it is told to play. Values come by `params.changed` (subscribed only while a cell shows a parameter)
  and `controls.changed`; the meters are not asked while no strips show. A control with one parameter target (not a relative one)
  shows that parameter's own text and stands at its step, here, on the knob row's tiles and in the bar of the screen's knobs, as the
  control popup does (issue #945, row.rs `lone`): each move of the control asks the parameter's `params.get`, then its `params.text`;
  a percent until those come, and always for a control on several targets.
- **Nothing is handed over to the JUCE app from here any more:** Edit is a top bar action and opens the
  Parts list in this UI (the footer's "Edit, knob banks, Learn: Oscairn app" button is gone). Not ported
  either: a part's pan and sends have no control in Play (the JUCE Play has none; the Part screen has
  the pan), and meters past two channels show two bars.
- **Not measured:** the 100 ms meter poll's cost on a unit, and its look at the FANTOM-07's scale.

## Parts list

`parts.rs` and `slint/parts.slint`: page 0 of the JUCE Edit view (PartsView.cpp, PartsModel.cpp's
`readParts`), opened by Edit on Play's top bar (the bar's last action on the list is Play, the Edit /
Play toggle). Not handed over: the whole screen is Rust.

- **Shows:** a row per part, then per bus ("Shared buses" above the first), then each node outside
  the parts that several parts are wired into in Routing: its name and sound (the notes the shared
  budget gave up, `· 3 stolen, 1 cut`, from `parts.meters`), where it plays from (`No device:` before it
  when none of its devices is connected, from `session.status`) with its key range drawn as a bar, its
  chain as one box per plugin (colored by role, faint when off, outlined in the danger color when
  `session.status`'s `failures` name it; a split is one box named after its lanes), a level slider, mute
  (M), and a send slider per bus on parts. A bus says who feeds it, a shared row "Fed by ... in Routing".
  The line under the list says the first failed plugin ("X is silent: why") unless an edit was refused.
  Under the rows: Mixer, Controls, Routing (disabled until those screens exist: pressing says so),
  + Part and + Bus, named "Part N" and "Bus A" as the JUCE view names them (`parts.add`, `graph.commit`), and, while a
  plugin is not on this device, Find missing: which of the repositories' packages bring it, to install
  (`ui/LIBRARY-APP.md` D15). When an installed newer version opens its state (`plugins.compatibilityReport`),
  Use 2.0.0 comes first, asking with what may sound different before `parts.useVersion`, and Find missing
  reads Install 1.0.0 while that version alone is missing (#893).
  The scenes row of the JUCE page is Play's (A1 to A4). A part has no remove here: the JUCE page has it
  on the part's own page, as the Part screen does.
- **Layout:** columns by the room: the controls (level, mute, sends) take up to 60% of the width and
  their sliders shrink to it; with 520 px (times the type scale) left for the part's words they get
  columns (name, plays from, chain), else one column with the chain and input on the second line. The
  rows a view holds fill the height: the screen reads the list's height and a row's pitch from its
  component, so the window, the theme's spacing and the type scale decide (`PartsState.resized`);
  a view is cut from the first row, the cursor's view shown.
- **Without touch:** the cursor has two dimensions as the grid's: the dial goes cell by cell (the
  part, its level, mute, each send), row by row, then through the buttons; the left knob moves along
  the row, the right knob down the rows; arrows likewise; Page Up and Down turn a view, Home and End
  the first and the last. A press on the part opens its Part screen, on a level or a send starts a
  change the dial then makes (a fortieth of the slider a click), a press or Cancel ends it, on mute
  toggles it, on a button does it; Cancel drops the cursor, then goes back to Play. Touch: a tap on the
  words opens the part, sliders drag, M and the buttons tap.
- **Requests:** `graph.get`, `session.status` (on opening, and its notifications), `parts.meters` every
  200 ms while shown (the JUCE view's timer), `controls.changed` while shown; edits `parts.level`
  (level, mute) and `parts.send` (no level removes it), each then `graph.commit`, and `parts.add`. None
  new. A regular expression in a device rule cannot be tried here: such a part is taken as connected.

## Mixer

`mixer.rs` and `slint/mixer.slint`: the mixer page of the JUCE Edit view (PartsView.cpp, `mixerShown`),
opened by the Mixer button under the Parts list; Back, Cancel and the bar's Play leave it. The JUCE
page is strips, so the Mixer is strips: a strip per part, then per bus (a wider gap between), the
master pinned at the right. A strip: name, fader beside a meter bar per channel of the sound, the level
in dB, M and S, pan, a send slider per bus (parts only; every strip keeps the rows so faders line up).
Faders use the JUCE skew (a part's 0 to 1 with -12 dB halfway, the master's 0 to 2); a send taken to
nothing is removed. How many strips a view holds and how many sends a strip shows is what fills the
window (`MixerState.strips-per-view`, `sends-per-view`, set by the component), so the window, spacing
and type scale decide; the header has paging buttons for touch when something is out of view.

- **Without touch:** the cursor is one control of one strip. The dial goes strip by strip, control by
  control (fader, M, S, pan, sends); the left knob along the strips, the right knob up and down the
  strip; Page Up and Down turn a view of strips. A press on a fader, pan or send starts a change the dial
  then makes (a fortieth of the travel a click, held at the ends; a press or Cancel ends it), on M or S
  toggles. Touch: faders and sliders drag, a double tap centers a pan or removes a send.
- **Requests:** `graph.get`, `parts.meters` every 50 ms while shown (the JUCE timer), `controls.changed`
  (levels, mutes, pans, the master); edits `parts.level` (level, mute), `parts.pan`, `parts.solo`,
  `parts.send`, `master.set`, each then `graph.commit`. None new.
- The fader, marks and meter are Play's strip widgets drawn again (`Meter` moved to theme.slint for it;
  Play's own copy in play.slint still stands until that file is next edited).

## Controls

`controls.rs`, `slint/controls.slint`, `menu.rs`, `slint/menu.slint`: the controls page of the JUCE Edit view
(PartsView.cpp, `controlsShown`), opened by the Controls button under the Parts list. A control is a
knob (0 to 1) that drives targets: a plugin's parameter, a part's level, mute or send, another control,
or a morph between two scenes, each with a range (start and end sliders, the end below the start reverses
it), a curve (linear, exponential, logarithmic, S-curve, fader dB, power), Relative and the scenes it works
in. A row per control (name, fader, + Target, Remove), a row under it per target (what it drives, the two
sliders, curve, Relative, Now..., Scenes..., Remove: in one line, or two or three when the width is short).
By scene swaps the rows for a table of every mapping against every scene.

- **Menus** (menu.rs, shared with Routing): the JUCE popup menus are lists over the screen: a row is a
  choice (ticked or not), a submenu or a heading; the cursor starts on the first row that can be chosen and
  nothing is chosen until a press; Cancel goes up a level and closes at the first; how many rows show is what
  fills the height. The screen that opened a menu gets the choice (`chosen`).
- **Without touch:** the cursor is two-dimensional as the Parts list's (dial cell by cell, left knob along a
  row, right knob down the rows); a press on a name asks the text keyboard for the new one, on a fader or a
  slider starts a change the dial makes (a fortieth a click), on a button or Relative does it, on the curve,
  Now..., Scenes... or + Target opens a menu. Touch: sliders drag, the rest tap.
- **Requests** (none new): `controls.set` (live), `controls.add`, `controls.name`, `controls.remove`,
  `controls.targets` (the control's whole list again, as `setTargets` sends it), `params.list` (names and the
  + Target menu), `params.get` (Now...). The JUCE page sends no `graph.commit` after these, and neither does
  this. Now... is a port of `setRangeToPresent` (the C++ control layer's, since deleted).

- **A morph** between two versions of a part's sound (#497) is a control with a name, a fader and Remove: no + Target, and
  its row says of which part. It is made on a plugin's page by the top bar's **+ Morph** (`controls.addMorph`), with a
  layout file and in the generated editor alike. From then on the title says after the plugin's name which version is
  heard and edited, **Morph A** or **Morph B**, or the place between (**Morph 37%**, followed live by
  `controls.changed`), and turning a parameter edits that version. The action, now **Morph**, opens a menu whose title
  says how many parameters differ: Edit A, Edit B, Position (in tenths; the Controls page's fader and an assigned knob go
  between), Copy A to B, Copy B to A (`controls.copyMorph`) and Remove, which keeps what plays.

## Routing

`wires.rs`, `routing.rs`, `slint/routing.slint`: the routing page of the JUCE Edit view (PartsView.cpp,
`routingShown`, and PartsModel.cpp's `readRouting`, `inputsOf`, `layoutRouting`), opened by the Routing button under
the Parts list, a shared row of it, or "Routing..." among a plugin's actions in the chain. The real graph as boxes in
columns by signal flow (the keys and MIDI and each audio input first, the outputs last), its wires between them, and
a panel under it for what is chosen.

- **Drawing:** `wires.rs` is pure (graph.get's JSON to pixels from (0, 0)), a port of the JUCE layout: columns by rank, a
  slot in each column a wire crosses, eight sweeps ordering each column to cross fewer wires, each wire its own place
  on a box's edge, an expanded part a frame whose plugins are laid out the same way inside it, a wire back to an
  earlier column going below everything, control lines (a plugin's lane to a control or a parameter, the control to
  the plugins it drives) routed in right angles around the boxes by a shortest-path search. The JUCE view fits it to
  the canvas with no floor (scale at most 1: at the keyboard's 826x465 its text is a few pixels); here the drawing keeps
  a legible size, the theme's type scale (at least 1), so no text of a box is under the theme's small size, and what
  does not fit the canvas scrolls: a drag (a `Flickable`), or the cursor reaching a place out of view (the dial, the
  left knob and the arrows move it over the places and the view follows to hold the place whole). The header's
  buttons share the line of Back and the title when they all fit, and the panel takes the rows it has (a view of at
  most two fifths of the height, two rows at least), the drawing the rest. The component gets one set of points:
  wires are `Path`s with `fit: preserve` in the pixels of the drawing, boxes sit at the same points, so a wire meets
  its port wherever the window is and wherever it is scrolled (`src/tests/routing.rs` measures every end in rendered
  pixels at five sizes and scales, scrolling the drawing in steps; without `fit: preserve` it fails). The theme's wire properties are used as the JUCE view uses them: `audio` and `notes` for enabled wires,
  `disabled` and `draining` (dashed), `unconnected` for a wire that no longer fits its ports, `control` for the control
  lines; a wire a user drew is thicker; a bus is a line per channel, eight at most; with Meters on a wire that carries
  sound (above -60 dB) takes the level's color: positive, `warning` from -12 dB, `danger` from -3.
- **Panel:** for a plugin: Connect audio to..., Connect notes to..., Keyboard (the keys and MIDI, where the profile
  offers the on-screen keyboard), Connect lane to..., Turn off or on, Remove (or, for a part's
  plugin, Edit first, which opens it in Part Edit, and Part settings), a disabled "Plugin view" when
  it has a window of its own; a row per lane that reaches a control or a parameter with Disconnect; each input with
  sources and a row per source: On, level, M, S, Disconnect (wires drawn by hand), and the channel of notes from the
  keys. For a part: Open part, Expand or Collapse. Cells wrap onto more rows by the width and the rows are paged.
- **Without touch:** the left knob moves the cursor over the boxes (frames, parts, plugins and ends, then the control
  pills, in columns from the left; the arrows cross columns), the right knob over the panel's cells, the dial over the
  buttons, the boxes and the panel in one list; a press chooses (again lets go) or does what a cell says, a slider or
  the channel is changed by the dial after a press; Cancel ends a change, drops the cursor, then goes back.
- **Requests:** `graph.get`, `session.status` (a plugin that failed is outlined), `wires.meters` every 50 ms while
  Meters is on, `params.list`, `window.info`, and `graph.connect`, `wires.disconnect`, `wires.mix`, `wires.enable`,
  `wires.zones`, `graph.enable`, `graph.add`, `graph.remove`, `graph.unmap`, `controls.add`, `controls.source`,
  `controls.targets`, `controls.set`, each edit followed by `graph.commit`. None new. The choice of "Parts collapsed" is kept
  in `routing-view.txt` beside the theme choice, as the JUCE app kept it.

## Part

`part.rs` and `part/page.rs`: one part's settings (PartsModel.cpp's `partFields` in the JUCE app), shown as Part Edit's
PART page (below), opened from Play by selecting the part (a press on it, a tap on its name), from the Parts list or
from Routing. Back returns to the one it was opened from. The page is the parameter page's (`params.rs`) over a layout
file, `layouts/part.json`, and a parameter list the UI makes itself; there is no other list of a part's settings.

- **Settings:** the name, power, Mute, Solo, the sound with Load and Save, Insert effects, Level, Pan, the key and
  velocity ranges (or a lane for each zone), Transpose and Octave, and Remove part (a second press
  removes it); the devices and channel it plays from, its key input, what it receives and its pedals; where it plays to,
  its sends and MIDI out; its voices and its key. A bus or an audio part leaves out what is for notes.
- **Without touch:** as every parameter page: the dial walks the settings, a press starts or ends a change, Cancel ends
  it, then goes back to the column.
- **Requests:** `parts.level` (level and mute), `parts.pan`, `parts.solo`, and `parts.input` for the devices, channel,
  keys, transpose, velocities, voices and the `receive` of each class, sent with the part's input as `graph.get` gave it
  and the one setting changed (a zone that passes everything is dropped and the highest key never goes under the
  lowest, as the JUCE `setZone`; a class at `all` is left out, as a save writes it); `parts.lane`, `parts.midiOut`,
  `parts.output`, `parts.send`, `parts.name`, `parts.remove`, `wires.enable`, `graph.enable` and `harmony.set`. What the
  engine stages is followed by `graph.commit`; level, pan, mute and solo are live and are not. From the engine:
  `graph.get`, `controls.changed`, `session.status` (the inputs and outputs) and `harmony.get`. A refusal is said and the
  graph asked again.
- **Edited marks:** a setting that differs from the Performance as last saved or opened has the parameter pages' edited
  mark. The reference is `graph.get` with `saved`, asked as the page opens and whenever the graph is; the sound is marked
  by the part's `from.modified`. A part added since the save has no reference and no marks but the sound's.
- **Key** (the JUCE app had no control for it; RFC 0033, `harmony.get` and `harmony.set`, asked on
  opening): the part follows the Performance's key (shown named, "Performance's (D Minor)") or has a
  root of its own; with a key of its own a Scale list has the scales' names (a scale with no name shows as
  "Custom (0 2 7)"). Each is `harmony.set` with the part, then `graph.commit`.

### Part Edit (#531)

A part opens (from Play, the Parts list, Routing) as Part Edit: a chain column at the left (`src/edit.rs`,
`slint/partedit.slint`) and the chosen tile's editor in the pane beside it (`src/shell/edit_glue.rs`). The column
lists PART, the chain's plugins in signal order, the sends and "+ Add". With more than one zone, a header ("1 Rhodes":
the zone's number and instrument) stands over each zone's plugins; the dial passes it and a tap does nothing. The two
lanes of any other split are side by side, and three or more are listed in order, each tile named "Lane N". A column
longer than the screen scrolls as the shared lists do (issue #269): the shared scroll bar in its lane beside the tiles, a finger drag
by the pixel (it chooses nothing, and a graph read again or a meter's tick leaves the view there), and the dial keeping the
chosen tile whole by the least scroll. A tile's
stripe has the Parts list's chip colors; its dot is filled while it plays. A plugin that does not play is drawn from
`graph.get`'s `offMode` (issue #477): bypassed (`bypassTrails` or `bypassNoTrails`) is a hollow ring with the signal
line through it, the tile dimmed and "Bypassed · passes through" at the top of its pane; silent off (`silent`) is a
red square, the tile outlined in the danger color and "Off · silent" there. An engine that sends no `offMode` (main)
says only `enabled`, and every off plugin is drawn bypassed, which is what it does in a chain. PART and a send show
the PART page in the pane, a plugin its parameter page; "+ Add" opens the Add menu. The part opens with PART chosen
and the dial in its settings; Back goes from the pane to the column (the dial then walks the tiles, the pane
following, and Confirm goes back in), and from the column to where the part was opened from. The bar's Move up and
Move down (in More where the bar folds) move the chosen plugin one place along its chain: `parts.move` (with the split
and lane inside one) then `graph.commit`, the moved tile kept chosen; the first plugin's Move up and the last one's
Move down are grayed, as both are on PART, the sends and "+ Add". A plugin with a side audio input (#830) has Sidechain
there too: a menu of what feeds that input (`edit::Column::sidechain_menu`), ticked at what does now: None, each audio
input of the device (a pair, or one channel of it) and each other part or bus before its fader, those the plugin feeds
left out. The choice is `wires.disconnect` of what fed it and `wires.connect`, then one `graph.commit`; a source made in
Routing, or an input this device lacks, shows as it is. A plugin's Parameters on the chain screen open Part Edit on that plugin, and Back returns
to the chain. The top bar is "Part N · name" (then the plugin's name), with Routing
(no part switcher: parts are chosen from Play or the Parts list). The pane is the theme's `Pane` (`theme.slint`): it starts on the pixel after the splitter, its content
keeps the margin, and a bar docked to its bottom spans its full width. Tests: `src/tests/part_edit.rs` and
`src/tests/part_zones.rs`.

- **Zones** (`src/part/page.rs`): with more than one zone, PART's Main page has a lane for each over the keyboard and a
  velocity range for each, up to eight zones (more are edited on the chain screen). A change sends that lane whole
  (`parts.lane`). Keys read and are set as they are played: the engine applies the part's transpose before the zones
  see a key. The part's own Range and Velocity then show only when they limit something, and stay while the part is open.
- **Learn** (`src/params.rs`): the target button at each end of a key range (the layout file's `learn`). A press lights
  it, marks that end and lights its key on the keyboard. The next key played sets the end (`session.status`'s
  `heldNotes`, asked every 30 ms only while learning; a key already held is not taken), as does a tap on the keyboard,
  or the dial and a press. A second tap on the button, or Cancel (Back to the column, as from any value being changed),
  leaves the end as it was.
- **Power** (`src/part.rs`): PART's power switches every plugin of the part (`graph.enable` for each, one
  `graph.commit`). Turned on again, only those that played before come back; when that is not known (the app was
  restarted) all do. While all are off PART's tile is hollow, dimmed and named "PART · Off", and its pane says "Off · plugins asleep".
- **"+ Add", Zone** (`src/chain.rs`): "Split at C4" or "Layer", then an instrument. On a part with one zone its chain
  moves into zone 1 of a new split and the instrument goes into zone 2; on a part with zones another is added, split an
  octave above the highest zone's start. One commit holds it all, and a zone the engine refuses is taken back.

### Insert chain, parameter pages and the sound chooser

Three screens opened from the PART page's "Insert effects" and "Load sound" and a plugin's
"Parameters" action, sharing the list component (`slint/part.slint`) through `browser.rs` (the list, its cursor and the
panel; `Nav` turns an action into a press, a dial step, the right knob or back). Their tests are
`src/tests/pages.rs` and `shellpages.rs`.

- **Chain** (`chain.rs`): the plugins in order with "+ Insert plugin here" before each and after
  the last; a press on a plugin lists its actions: Parameters, Turn off or on (`graph.enable`),
  Move earlier or later (`parts.move`), Remove (`parts.removeNode`, then `graph.remove` with
  `userWires: reconnect`, as `removeBox`), and, where `window.info` says the plugin has a window of its
  own, a disabled "Plugin view: not available in this shell yet" (the only part of the Performance app not
  ported: a plugin's own view is drawn into a surface the shell hands it, a separate project). Inserting
  lists the plugins the scanner found and sends `graph.add` (named "Basic Synth", "Basic Synth 2"), then
  `parts.insert`, taking the node out again with `graph.remove` if the insert is refused. Every edit is
  followed by `graph.commit`. A plugin's role word and color class are the reference's `roleOf`, it is faint when
  off and outlined (and named in the message line) when `session.status` lists it as failed. An insert row of the
  part's own chain lists the four kinds of split first (copy: `parts.addSplit`; left / right, mid / side, bands:
  `graph.add` of the Split plugin, and of the Join plugin for the first two, then `parts.addSplit` with their nodes,
  taken out again if it is refused). A split is a row opening its lanes, a band split's crossovers (`params.get`,
  `params.set`, a sixth of an octave a step), Add lane or Add band (`parts.addLane`) and Remove split
  (`parts.removeSplit`, then `graph.remove` of the other lanes' nodes); a lane opens its own plugins (inserted,
  moved and removed with `split` and `lane` in the request) and its settings (lowest and highest key, level, pan,
  mute, solo: `parts.lane` with the whole lane, as `editLane`) and Remove lane (`parts.removeLane`, then
  `graph.remove` of its nodes). Like the reference, none of the removals asks first; Undo (`edit.undo`) takes them back.
  "Scene controls..." opens the Scene screen's "Parameters left alone" at the plugin (above); Back returns to its actions.
  A plugin's actions also have Presets...: `presets.list` for the node, and a press on one is `graph.replace`
  with the plugin's own `path`, `pluginId` and the preset's `uri` (no commit follows: the request commits).
  Groups, the pedal view and a box moved, copied or shared (`chain/boxes.rs`,
  [RFC 0011 step 7](rfcs/0011-performance-ui-and-editors.md#step-7-status)): "Group..." among a plugin's actions asks which
  box the group ends with (`parts.group`); a group is one row of its chain and opens its boxes, its knobs (`controls.set`
  as the dial turns), Add knob (a plugin in it, then a parameter: `parts.groupKnob`), Turn off or on, Move earlier or
  later (whole: `parts.move` with `count`), Rename and Ungroup. A box moved past a group passes all of it. "Pedals" on the
  bar lists the chain as pedals, each with its switch and the footswitch that stomps it; a press stomps (`graph.enable`),
  a group whole in one commit. "Footswitch..." chooses that switch from `assignments.controls`' footswitches and buttons
  (`assignments.set` with the kind `bypass`, stacked beside what else it plays). "Move to a part...", "Copy to parts..."
  and "Share on a bus..." choose the parts, or the bus and how each part feeds it, with "What will change" in the panel,
  and send `parts.moveTo`, `parts.copyTo` or `parts.share` on Apply (no commit follows: the request commits).
  Their tests are `src/tests/chain.rs`, `chain_splits.rs`, `chain_presets.rs` and `chain_boxes.rs`.
- **The plugin scanner** (`scan.rs`): as the JUCE app finds plugins, the helper `oscairn-plugin-scan`
  beside the program run once per plugin file (`--worker FILE`, 5 s, 4 MiB) over `--plugins DIR`
  (else `plugins` beside the program, else `../lib/clap`), CLAP then LV2, started the first time the
  chain is opened, its wire format read with every length checked. It is a helper process, not an
  engine call: no control request. A timed-out helper is killed with its process group.
- **Parameter pages** (`params.rs` on the grid, `grid.rs`, `slint/grid.slint`; ui/GRID.md): host-drawn
  from the plugin's own layout data in `params.list` (widget, priority, group, range, views), as the
  JUCE ParameterGrid: a page per top-level module (the first level of a two-level family of tabs, ui/TABS.md), tabs on a page of more than 24, headings, tiles in
  priority order in two to six columns for the width given, linked runs on one card, an envelope's
  curve above its stages; knobs, sliders, switches, dropdowns, split buttons, ranges and values, each
  with the plugin's own text (`params.text`). `params.get`, `params.set` inside `params.gesture`;
  `params.changed` while shown; the page shown is published with `controllers.view` `screen` for the
  device's screen knobs and withdrawn on leaving. Without touch: dial in reading order over the search, the
  pages, the tabs and the tiles (a page or tab opens on a press; the tiles stop at their end), left knob columns, right knob rows, press selects, dial changes, Cancel backs out.
  The views of the reference are drawn above the tiles (`views.rs`: envelope, key and velocity map,
  LFO, filter; the node or handle a tile sets is marked under the cursor) and dragged by touch
  where the reference drags them; a plugin of more than 24 parameters has the search field above the page
  list (the on-screen keyboard for its text; back from the first tile reaches it). A page higher than its view shows a mark at
  its right edge. What modulates a parameter (lanes, controls and assigned physical controls: `modulation.rs`, from
  `graph.get` and `assignments.get`) is said on its row and its tile. The host has no FM operator view: FM's own layout draws its operators (ui/GRID.md "FM"). The grid framework and the views are in ui/GRID.md.
- **Sound chooser** (`sounds.rs`): `library.query` of kind `sound` (a search typed on the keyboard
  narrows it), and for the one pressed `parts.loadSound`, `parts.fromSound`, `audition.start` and
  `audition.stop`, and `parts.saveSound` (over its Sound, or new with a name typed). The engine's refusals
  (staged edits, the library busy) are said. As the library pane narrows the list: a Filters row opens
  Favorites and Recent (switches), Library (everything, my own, or an installed library from
  `library.libraries`, those with a Sound alone) and Tags (those of the matches with their counts, the chosen first, all of the chosen
  must match), each change asking `library.query` again with `favorites`, `recent`, `source`, `tags`; a Sound's
  row has its tags and description, "Locked", "Does not fit this device", "Auditioning" and a star, its color as
  the theme puts a row's, and its actions add it to the favorites or take it out (`library.favorite`).
  Tests: `src/tests/sounds_filters.rs`.

### Playing keyboard

`src/piano.rs`, opened and closed by the top bar's keys icon (#992), after the shortcuts, which shows only where the profile's `onScreenKeyboard` is true (not on the FANTOM-0, whose keys play), and by Routing (for an input) and Play's no-MIDI hint. On a computer with windows it is a resizable window of its own with five octaves (C1–C6); on one screen (a tablet, the Kick, single-window mode) a drawer of two and a half octaves (C3–F5) along the foot, the screen above it in view. Closing it, by its close box, Close, the icon or a screen change (the drawer only), lets every held and sustained note go. It plays as its input (`notes.send` with `input`; the built-in keys when none), names the parts it plays in its header, keeps the JUCE KeyboardWindow's behaviors (computer keys from middle C, Z and X, Fixed, Sustain, bands per part, the input's held keys lit from `status`'s `heldNotes`, closing with its input)  Without touch: left knob the octave, right knob or dial the cursor over keys then the header buttons, press plays or acts, Cancel drops the cursor then closes. Multi-touch chords on the real display are unverified.

### Text entry

`keyboard.rs`, `slint/keyboard.slint`: the JUCE TextKeyboard (hosts/standalone/TextKeyboard.cpp)
over the screen that asked, with its keys and behavior: the text with its caret, Left, Right,
Clear, Cancel, Done; q to p with 1 to 0 on the symbols layer and Del; a to l; Shift (the next
character) and z to m and the period; the layer key, Caps, space and , - / @. A tap types on
press; Del, Left and Right repeat while held. Where the profile's `screens[].textEntry` is
`keyboard` (the default, a computer) the rows of keys are left out and typed keys, Backspace, the
arrows, Return and Escape do the typing. Added for use without touch: a border cursor on a key
(the dial or left knob steps along the keys, the arrows move across and down, End finds Done, a
press types), the right knob moves the caret. Changed from the JUCE one: the text, Cancel
and Done are in the first row as proportions of the width, not fixed pixels. With a typing keyboard the field
is a short form, a [sub window](design-language.md#sub-windows); the on-screen keys are along the foot.
- **Missing from the engine:** nothing found that the JUCE page uses in process and has no
  request: every setting above has one. (The sound picker and plugin insertion go through the
  JUCE app's own scanner and library views, not tried here.)

## The tempo popup

`tempo.rs`, `shell/tempo_glue.rs`, `slint/tempo.slint` (#471): a [sub window](design-language.md#sub-windows) over any
screen, opened from the bar's tempo or by the panel's TEMPO button, whose first press is also the first tap. Its rows:

- **BPM**: the tempo that plays or, while it glides, the one it goes to, with "Now 97.3" beside it; "Following MIDI clock"
  when a clock leads. - and + and the dial move it by 1, the screen's last knob by a tenth.
- **Tap** and **Type**: a press of Tap or TEMPO is a tap. The tempo is the time over the beats of the last eight, to a tenth;
  a pause of over two seconds starts again. TEMPO's presses are timed by the engine's clock (`navigation`'s `tempoAt`), so a
  slow frame does not move the tempo. Type opens the text entry on its numbers.
- **Change over** and **Curve**: at once, seconds or beats, on the curve `transport.set`'s `ramp` takes. Kept in
  `tempo-change.txt` in the configuration folder, and what a scene's own tempo starts with.

One `transport.set` is out at a time and the newest tempo asked meanwhile follows it; a refusal is said in the engine's words.
A scene sets a tempo of its own in its setup (below Launch: "Sets the tempo", "Tempo", "Tempo changes over", "Tempo curve";
`scenes.tempo`), a control has "Tempo" among its targets, and Settings, MIDI controllers, has "Keep the tempo" (`settings.keepTempo`).
Tests: `src/tests/tempo.rs`.

While a window is over the screen (this one, a menu, a question, the text entry, the open apps) the engine is told that lists
show (`controllers.view` `lists`), so the panel's navigating knobs move in the window even over Play and a plugin's page.

## The bar of what the screen's knobs do

`ui/slint/knobbar.slint`, `ScreenKnobs` in `ui/src/shell.rs`: a bar along one edge of the screen
that names what each of the device's screen knobs (the knobs or encoders beside the display) does on
the screen shown, so the player never has to guess. The profile's top-level `screenKnobs` says how
many there are and which edge the bar sits on (the FANTOM-07's six under the screen, `bottom`; the
Kick's four at the right, `right`); a profile without it shows no bar, as a computer does. It is a
display, not a touch target: the knobs are the device's own, and the dial scrolls the lists with a
border cursor. The screens end where it begins (the shell's `content-bottom` and `content-right`), so
it hides no footer: along the foot it is one compact line of its type (`Theme.footer(true)`), down the
right edge a touch target wide.

The panel maps give the first screen knob the left pane and the last one the right (E1 and E6 on the FANTOM-07), and the rest
none, so where the knobs navigate the bar names those two (`moving_knobs` in `shell.rs`, each screen's `knobs`): `↕` over
rows, `↔` along them, "Value" while a value is being changed, "Info" for a panel beside the list that is longer than its view,
and nothing where the knob moves nothing. A window over the screen has its own (the tempo popup "Tempo" and "Fine", the text
entry "Keys" and "Caret", the piano "Octave" and "Keys"). A parameter page and Play's knob row name what each knob plays and
the value it has now, live; on the generated list the first and the last move the cursor and change its row instead. A layout
file may name its page's knobs itself (`knobs`, [layout files](layout-file.md#pages)). A knob with nothing to do is blank,
never a dash. The bar is drawn from the theme (its surface, rule, muted ink and small type), one style everywhere.

Tests: `src/tests/knobbar.rs` (the profile's count and edge, the bar's rectangle at both placements, the labels per screen and
window at both placements, a parameter page's name and live value, a layout file's own knobs).

## Library

The Library app (`ui/src/library/`, `ui/slint/library.slint`, `ui/LIBRARY-APP.md` is the checklist, 45 rows) is ported
whole and **Home's tile opens it** (the JUCE Library app and the `OSCAIRN_UI_LIBRARY=0` fallback to it were removed, #285). All 45 rows are built (43 ticked, 2 n/a). The first cut:

- **The screen** is the shared list screen (`browser.rs`) under one row below the top bar: the
  kinds (Performances, Sounds, Setlists) as the shared tab family in a strip, the search box (a tap or a press asks for the text on the
  keyboard; the text shows in the box; its cross takes it away; the engine's own match narrows the list and the line under it counts
  the matches) and, at the right, the button that shows the panel. Under the row, the **sidebar** at the left (`slint/library.slint`,
  `src/library/side.rs`: Favorites and Recent, the libraries (All, then My own and each installed library with its count, where they have an item of the tab's kind or the picker's type), the tags with their
  counts, those of the tab shown only (none of the old tab's while the engine reads the new one), then, folded at first and only when
  there are some, **Templates**: the tags of starting points ("init", "template", the package ID an engine's init Sound is tagged with);
  one line each, a touch target tall, the chosen ticked, one tag at a time, the others staying to be chosen in its place (#923); its own scroll bar; its width
  `Theme.sidebar-share`, 29% of the content) and the items at the right: name ("Untitled" without one), tags, "Locked",
  "Auditioning", at the trailing end a warning icon (the engine's `unfit`: the Performance does not fit this device; the reason is the
  panel's, the line under the list's and the row's accessible label; the list answer has no finer level and no missing plugins) and
  then the star, the item's color as the theme puts a row's (a mark at the leading edge by default). A choice in the sidebar applies at once (the engine is asked
  again); only opening a Performance waits for a press, as before. The **panel** (what the item under the cursor is) is hidden at first;
  its button shows it in the sidebar's place and hides it again, for the session. What only the panel said (why a Performance does not fit
  this device, which library it is locked in, a folder indexed in place) is in the line under the list while the cursor is on the row and
  the panel is hidden. Audition and Options are the top bar's actions (Options with the cursor in the sidebar on a tag is the tag's
  menu: color, hide). Three more buttons sit in that row, left of the panel's: **Bubbles** (the sidebar's entries as pills that wrap along a
  line, as the JUCE pane's pills view; arrows go to the neighbor where they point) and **Compact** (the spacing scale's 0.7 step on the gaps of
  rows and entries and a footer line of the type's height; heights stay: an entry a touch target, an item's row `Theme.list-row`, one and a half times the type and its padding), both kept in `library-view.txt` as the JUCE
  pane keeps them; a sidebar section's heading folds it (a press or a touch; the session's). Without touch: the dial walks the row under the top bar (the tabs, the search box, its cross, the three buttons)
  and then the list; left and right (the left knob and the right knob) go between the sidebar and the list; up from the first row of
  either reaches the row; one cursor in one place at a time. The sound chooser (Part screen) keeps its Filters row: it is a picker over
  the Part screen with no room for a column.
- **A row shares its width by priority** (`part.slint` `Row`, a `fluid` row): the name first (it keeps what it needs, at least
  70% of the type, before the tags do), then the tags and states (their natural width, at least a quarter of the row), then
  the description (what is left, muted, only if that is six small-type heights or more); the name is cut only when the row
  has no room (a test: the 42-character name with two tags is drawn whole at 1280x720). Sounds rows are the same rows.
- **The scroll bar** (`part.slint` `Part`, every list of the shared list screen that is longer than its view; `Theme.scroll-bar`,
  `scroll-lane`, `scroll-thumb-min`): a thin bar in its own lane at the list's right edge (the rows are narrower by the
  lane), always shown, its thumb the view's share of the list (at least a touch target long) at the view's place. A touch
  only: a tap on the track or a drag on it asks for the view at that place (`PartState.scrolled`, `Browser::scroll_to`,
  scrolling is continuous, never by page: the offset is any value from 0 to the content less the view, so the last row is always reachable and a row shows in part at an edge; the thumb drags by the pixel, a tap on the track moves one view, a finger drag on the rows, or on the space between two of them (`DragGap`), follows the finger; its lane is a touch target wide, `Theme.scroll-lane`, the visible bar a third of that), drops the cursor
  (scrolling selects nothing), keeps the footer in step, and asks the engine
  for nothing (the list is held whole); it is not a cursor stop.
- **Requests:** `library.query` (`kind`, `limit` 1000, `text`, `tags`, `favorites`, `recent`, `source`), `library.libraries`,
  `packages.installed` and `packages.preinstalled` on opening (the preinstall line is asked again each second only
  while it runs); `library.favorite`, `library.tag`, `library.edit`, `library.copy`, `library.delete`, `parts.fromSound`,
  `audition.start`, `audition.stop`, `audition.get`; `setlists.get` and `setlists.save` for Add to setlist.
- **Opening a Performance** is the JUCE job's chain, `performance.info` (a question about unsaved changes, `notice.rs`),
  `budget.estimate`, `performance.prepare` when it fits beside the open one, `library.load`. The engine answers every
  other request as busy (-32009) while one of them runs, so each step is asked again after 100 ms; the line under the list
  says "Opening X... N s", the row says "Opening", the top bar shows "Loading X" (see "Waits" below), and the screen keeps
  answering the dial. A Performance chosen meanwhile waits and replaces any waiting. A new one ("New Performance" in the top
  bar's "More", or in a Sound's menu for one part that plays it) is the same question, then `performance.new`; asked for from
  another screen, how it ended is said on the top bar. The question left by going to another screen is as canceled.
- **A question over the screen** (`notice.rs`, `slint/notice.slint`): the JUCE app's alert window as a title, a wrapping
  message and buttons down a panel; the border cursor starts nowhere, a press chooses, Cancel closes with no choice.
  A choice that must not be made by a press (`Notice::hold`, erasing everything) is held for three seconds instead, by a finger, Enter or the panel's
  confirm button, and fills as it is; let go early or moved away from, it chooses nothing.
- **Home's Library line** is the reference's ("5 instruments and effects · 24 Performances · 3 Sounds"): the shell asks
  `packages.installed` on connecting.
- Tests: `src/tests/library*.rs` against `library_fake.rs`, a fake engine that answers as the real handlers do
  (`ui/LIBRARY-APP.md` "Verified shapes").

The second cut: a file chooser over the local file system (`files.rs`: Up, a row for each USB drive, folders, files with sizes, Save here, Choose
this folder); installing an archive (`install.rs`: signer, own or locked, which items, the plugin builds, the warning for
code from an unknown source and the refusal for a revoked key, Install anyway); exporting an item and the library
(`export.rs`: edited parts' Sounds, signature or a new key, written beside and renamed over an old file); the Libraries
menu (`libraries.rs`: folders indexed in place, a hidden tag shown again, plugins in the store with builds and removal,
a library uninstalled); the Catalog (`catalog.rs`, `catalog_flow.rs`: repositories read with `packages.list` jobs polled
by `packages.job`, tabs, a package's details and optional parts, install, update and cancel, trust questions); importing parts and scenes
(`import.rs`). Long requests go through `jobs.rs`, each asked again while the engine is busy.

## Settings

The Settings app (`ui/src/settings_app.rs` and `settings_*.rs`, `ui/slint/settings.slint`; `ui/SETTINGS-APP.md` is the
checklist, 54 rows and 8 that are not in the app) is ported whole and **Home's tile opens it**
(the JUCE Settings app and the `OSCAIRN_UI_SETTINGS=0` fallback to it were removed, #285). Appearance writes `appearance.txt` and `themes/` in the configuration folder
(`OSCAIRN_CONFIG_HOME`, else the platform's place), where the JUCE app kept them. It is the shared list
screen under the shared tab family (a strip or a rail by the theme's `tabPlacement`), as the Library is, one page a tab, each
page a `Page` that makes its rows and the panel's lines and takes a press, a menu's choice, a question's answer and the
keyboard's text.

- **Pages and where they show:** Appearance, Top bar, MIDI controllers, Package repositories, Signing keys, Diagnostics and About on every
  profile; **Audio** only where the profile does not fix the audio device (`audio.device` absent: a computer, and the devices
  that leave the choice to the engine), so not on the keyboard, where the engine says `fixed`. A page for hardware a product
  lacks is not there at all (the reference's Bluetooth, network, storage and date pages have no request and are not built).
- **Kept outside the engine, in the configuration folder the JUCE app read** (`OSCAIRN_CONFIG_HOME`, else
  `~/Library/Application Support/Oscairn` or `~/.config/Oscairn`): `appearance.txt` (the theme chosen, replaced whole through a
  temporary file, applied to every screen at once), `themes/<id>/` (an installed theme: Install... on the Appearance page copies
  one in as `Theme::install` does) and `top-bar.json` (what the CPU and RAM meters show, shown at once). Everything else is the
  engine's, by `audio.devices`/`audio.set`, `controllers.inputs`/`choose`/`ignore`, `packages.repositories`, `enableRepository`,
  `removeRepository`, `addRepository`, `packages.list` and `packages.job` (a repository is read first, a root key trusted only
  after the question with its fingerprint), `keys.list`/`keys.make` and `packages.preinstalled` (About's engine version).
- **A page lists again only when the engine says its list changed** (the status's `audioDeviceList`, `audioDevice`,
  `sampleRate`, `bufferSize`, `midiPortList`), never on a timer; a request refused as busy is asked again after 300 ms.
- **No question before a change, as in the reference:** the engine opens the last audio device again if a new one does not open,
  a fixed device cannot be changed, a controller choice is reversible on its row; a repository is removed only after a question
  and a new one is trusted only by its fingerprint.
- Tests: `src/tests/settings*.rs` against `settings_fake.rs`, a fake engine that answers as the real handlers do
  (`ui/SETTINGS-APP.md` "Verified shapes"), and `real_settings` in `src/tests/real_engine.rs`, ignored unless an engine is given
  (`OSCAIRN_REAL_SOCKET`, `OSCAIRN_REAL_PROFILE`).

## Adding a screen

1. **The view:** `slint/foo.slint` with a global `FooState` holding what it shows (its models,
   names) and its callbacks (taps), and a component drawing it from `Theme` only. Import and export
   both in `shell.slint`, place the component under the top bar, shown for its `screen` number.
2. **The model:** `src/foo.rs`, a `Screen` that keeps what it shows, sets a row or property only
   when it changed (`update` in `setlist.rs` does it for a model), and puts what it asks the engine
   in `out` as `(Request, method, params)`. It takes navigation as `act(Action) -> Outcome`, with
   its own `Cursor` per pane; a tap does what Confirm does.
3. **The shell:** a `Screen` value and a `Request` variant in `shell.rs`; route its replies, its
   actions (only while it is shown) and its taps through `on_foo` as `on_setlist` does; a Home tile
   opens it in `open` instead of handing the display over.
4. **Tests** in `src/tests.rs`: headless renders (`Screen::new`, `frame` gives what was repainted),
   against `Fixture`'s fake engine on a socket, and a picture saved to `target/screens`.

## Building, running and testing

- `cd ui && cargo build` (a window, on a computer); `cargo build --release --no-default-features
  --features kms` for a device. `oscairn-ui --socket PATH` against a running engine. The desktop app
  starts it itself (On a computer, below).
- `cargo test` (or ctest's `ui-rust`): every test renders headless through Slint's software
  renderer into a buffer (no window opens), with data and configuration folders of their own;
  `OSCAIRN_ENGINE=…/oscairn-engine cargo test` adds the test against the real engine, started with
  `--audio null`. `cargo clippy --all-targets` is clean.

## The three apps and Home's tiles

The Performance app (Play, Part, the chain, the sound chooser, the parameter pages, Scene, Parts, Mixer, Controls, Routing),
the Library app, the Settings app, the Setlist and the Recorder are in this shell: every tile of Home opens a screen of it, and
nothing hands the display over (the JUCE app's screens and the handover to it were removed, #285). A rail label of one word too wide for the rail at 70% of
the type goes across two lines before it is cut; a list row keeps the theme's padding between its label and its value; the
Catalog's rows are columns (name, version, publisher, state and summary) each shrunk and cut on its own.

An installed app ([RFC 0022](rfcs/0022-apps-and-requests.md)) has a tile among them (issue #359; `home.rs`, `shell/home_glue.rs`),
with its own name and icon (`apps/icon.rs`: up to 64 KB of plain SVG shapes, colored by the theme; anything else in the file and
the shell draws its own app icon). While Home shows, the engine's package records (`packages.json`) are looked at once a second and
read only when they changed, so a tile comes when an install finishes and goes when the package is removed. An app that draws only
elsewhere (its `surfaces` without this product's, `desktop` or `panel`) has none. Opening one starts it, or asks the running one to come forward (`app.open`), and
under the compositor shows the window it has. On a
device that needs [the compositor](#the-devices-compositor): where it does not run (the FANTOM by default), the tile says the app
cannot be shown on this instrument yet, and nothing is started, by the Library's requests to apps (*Add to setlist*) neither. An app that is
damaged, has no program for this system or did not start keeps its tile, marked with a quiet "!", and opening it says why.

Home's own menu (the top bar's "More") has:

- **Move apps:** a press picks up the tile under the cursor, the dial or the arrows carry it, a press puts it down; EXIT puts a
  held tile back where it was, then ends moving, as Back does.
- **Large tiles, Small tiles, List:** how the apps are shown; the one shown is ticked.

The order and the view are kept in `home.json` in the configuration folder, a file of this UI's own that no update touches. An app
installed since comes last, and one that is gone keeps its place for when it is back.

### The launcher

The cards over Home's tiles come from the launcher: an app like any other (RFC 0022), a program of its own that answers
`oscairn.home` ([RFC 0030](rfcs/0030-system-shell-launcher-and-navigation.md) step 2). It describes the cards and the shell draws
them, so any launcher works on any screen. Oscairn's own is `src/bin/oscairn-launcher.rs`, with its manifest `launcher/app.json`,
in the built-in apps' folder (`Apps/` beside the program, else `share/oscairn/apps`); another app that offers `oscairn.home` takes
its place once it is chosen for it on Settings' Apps page. A launcher has no tile.

- **Its card** is the open Performance's: its name, the scene playing, whether it has unsaved changes, and Play, Previous
  scene and Next scene. The cards the installed apps describe in their manifests follow.
- **The request** (`shell/launcher_glue.rs`): `{"seen": REVISION, "cards": [...]}`, the revision of the cards the shell has (0: none)
  and the apps' cards, each with its `app`. **The answer:** `{"revision": N, "cards": [...]}`, N from 1. The launcher holds the
  request until its cards are not those seen, so nothing is asked at rest and a change shows at once; a newer request cancels
  the one held. Home shown again asks anew.
- **A card** (`cards.rs`): `title`, `lines` (2), `values` (4, each `label` and `value`), `actions` (3, each `label`, `action`,
  `argument` and `enabled`), and `app` for an app's own. Four cards at most, as many shown as fit at 300 wide; longer texts are
  cut, and what is not a card is left out.
- **An action** of a card with an `app` goes to that app, if its manifest offers it; `oscairn.open` opens the app its argument
  names; any other goes to the launcher. Without touch the actions are the cursor's stops before the first tile.
- **When it does not answer** (killed, hung, no memory for it) Home is the shell's own plain list of the apps, the person's view
  kept for later, and it is asked again every five seconds Home shows. The host starts one that keeps crashing three times a
  minute at most. It never asks to let the next song go. The engine is another process: the sound goes on. One that has
  not answered yet since it was chosen or the engine came (as at boot) is starting, not gone: Home keeps the person's view.
- On Windows no app runs as a program yet (#167): Home is the tiles, as it is wherever no launcher is installed.

## On a computer

`oscairn-ui` is the desktop app, as it is the device's screen. On a computer (a profile that is not a device's, no
`--socket`) it starts the engine itself (`desktop.rs`): `oscairn-engine` from beside itself (`Contents/MacOS` in the macOS
bundle, the install folder on Linux), on `engine.sock` in a private folder (`OSCAIRN_RUNTIME_DIR`, else `XDG_RUNTIME_DIR/oscairn`
on Linux, else `/tmp/oscairn-UID`), with `--device-profile desktop` (or the `--profile` given) and the engine's own options out
of its command line (`--plugins`, `--play`, `--startup-performance`, `--standalone` and `--standalone-id` (with them the window is the
DAW editor's embedded shell around one plugin, [Running a plugin standalone](plugin-porting.md#running-a-plugin-standalone)) and the
audio options of `oscairn-engine --help`), its output
read into `log/engine.log` beside the socket by a log reader (`logs.rs`, `oscairn-ui --log engine`; [RFC 0038](rfcs/0038-diagnostics-backup-and-reset.md#built-logs-the-screen-and-the-support-file)), and this
program's own stderr into `log/shell.log`. The engine does what the JUCE host did in process: `--device-profile desktop` is the computer's
profile (cores, memory, desktop reliability, every app; no screen, which the UI sizes itself), so the engine applies the session's
setup, the capture length and the compute environment as it does on a device (`applyDeviceProfile`, `set_up_session`), finds the
plugins beside itself (`plugins/`, else `../lib/clap`) and reopens the last Performance (`--play` plays the startup instrument
instead). Slint's winit backend takes the window's scale from the OS.
The engine is watched by the boot supervisor's rules: one that ends unexpectedly is started again (after half a second), and a
fourth end within a minute gives it up, with the shell's banner (calm, not an alarm) saying so; quitting, after the quit question
(Save, Don't Save, Cancel; `shell.rs` `quit_requested`; the system's logout asks the same by SIGUSR1), stops it with SIGTERM
(SIGKILL after five seconds). A build with no engine beside the program has nothing to start: it says so and ends with status 1.
One instance owns the engine: it holds `engine.sock.lock`. A second launch (not on macOS when launched from the Finder or `open`,
which focuses the running app) finds the lock held, or an engine answering on the socket, and connects to that engine without
starting or stopping one; the engine then ends with the instance that started it.
On macOS `oscairn-ui` is the bundle's main executable (`CFBundleExecutable`), so there is one Dock icon and menu bar by
construction; the engine inside the bundle has no Dock icon (`LSUIElement` in `hosts/engine/Info.plist`).
`hosts/standalone/tests/desktop_rust_ui.py` (ctest `desktop-rust-ui`) runs the real `oscairn-ui --no-window` (a hidden flag: the
supervision alone, ended by SIGTERM) against the real engine on the null device: `--version`, the engine's socket answering, its
log (null device alone, no MIDI port), the quit stopping the engine and leaving the log's end in `Logs/`, its log readers killed with nothing
stalled or ended, a killed engine started again and the error on the disk, an engine given up after
the fourth end (status 1), a second launch finding the engine and starting none, and no engine beside the program (status 1).

### Desktop: still to do

The window structure first (the owner, 2026-11-25: "make sure the things that are missing are on
the todo list, including window structure"); none of this is built:

1. **Separate windows**, each resizable and responsive, in place of one Rust window (#25). A computer starts in multi-window
   mode (the owner, 2026-12-13): Home is a window of its own and each app opens in another, one per app (Performance with all
   its screens, Library, Setlist, Settings, Recordings), from Home's tiles and the macOS Window menu (Settings from the app
   menu's Settings..., Command-comma); a second request brings the open window forward on the screen it is on, the close box or
   Back from the app's first screen hides it, and the top bar's Home brings Home's window forward. Another app's screen asked
   for in a window (the Setlist's Play) shows in that app's window. Each window is a `Shell` with an app and an engine
   connection of its own (`windows.rs`; `shell.rs` keeps an app per window), so menus, pickers and questions are over the
   window that asked; the quit question is over Home's, brought forward. An app window brought forward (or, on macOS, clicked)
   tells the engine its app is in front again (`apps.front`); a hidden one stops following `status` until shown. `--single-window` keeps every app a screen in one
   shell, as a device does. Not yet: the playing keyboard and a detached Performance tab in windows of their own. The JUCE
   app's Plugins and appearance and Recordings windows are gone (#285); the Rust Settings has theme choice and install, but
   not the plugin folders to scan (`plugin-folders.txt`) or the demo graph's slot editor.
2. **Plugin editor windows**: a plugin's own GUI. The Rust UI opens it through `window.show` (#408); the
   JUCE Parts view that opened it (`showPluginWindow`) is deleted (#285).
3. **The app with a window, tried**: not yet checked with a window: that the Rust window takes keyboard focus and shows
   one Dock icon, that Cmd-Q reaches the quit question (`macos.rs` hooks the app delegate's `applicationShouldTerminate:`
   to ask it), and the banner after an engine is given up.
4. **Native scaling verified** on a Retina and a non-Retina display, and a window moved between
   them (lib.rs sets `SLINT_SCALE_FACTOR` only from a profile's screen); not yet checked.
5. **Resizable and responsive**: every Rust screen at small and large window sizes, and its least
   size. Each computer window is titled with its app and has a least size of 900 by 620 (the JUCE main window's least;
   `windows::dress`); every app's first screen and the Performance app's Parts, Mixer and Routing are drawn at it in the
   tests (`least-*.png`). A device's window sets neither. Larger sizes not yet looked at screen by screen.
6. **Menus**: the JUCE menu bar (removed, #285) had: Performance (Save, Save As New,
   Export, Color, Save to Folder, Open Folder), Edit (Undo, Redo), View
   (layouts, input mode), Plugins, Appearance (themes, Manage themes), Apps (Recordings). The Part menu (Update from
   Library, Save Sound, Save Sound As New) went with the JUCE views (#285). On macOS the Rust UI has
   Settings... in the app menu, Edit (Undo, Redo) and Window (Close, Minimize and the windows); the other menus are not built.
7. **File dialogs** for import and export: the JUCE app's `juce::FileChooser`s (Save to Folder, Open
   Folder, Export) are removed (#285).
8. **Drag and drop**: neither UI takes dropped files yet (no `FileDragAndDropTarget` in the JUCE
   app); decide what a drop does (a Performance, a Sound, a library, a sample).
9. **Keyboard shortcuts**: Cmd-Z and Shift-Cmd-Z (Control off a Mac) are Undo and Redo again, where the screen's top bar offers them (`shell.rs` `shortcut`); the menus' keys are not (#285). The Rust UI also has Escape for Back and the playing keyboard's keys.
10. **The Mac's audio and MIDI device choice**: the Rust Settings app's Audio and MIDI controllers
    pages (settings_audio.rs, settings_controllers.rs; the JUCE AudioPage.cpp was the reference) are not yet
    tried on a computer with the Rust UI as the interface.
11. **Multiple monitors**: each window's place and size are kept in `windows.json` in the configuration folder
    (`places.rs`), and a window no display shows is brought back when it takes the focus. Not yet tried with two displays.
12. **Screens still JUCE**: none; the JUCE app is deleted (#285). Recordings is the Rust Recorder app (`recorder.rs`,
    #284); the Plugins window's folders to scan (above) have no Rust page yet. (The JUCE Groovebox was removed, #358.)
13. **Quitting**: the Rust UI asks "Save changes before quitting?" itself, over Home's window (`shell.rs` `quit_requested`):
    from Home's close box, and on macOS from the app's Quit.

## In a DAW

The DAW plugin's editor ([RFC 0047](rfcs/0047-daw-plugin.md#ui)) is this UI in a window of the DAW's: the crate is a library
(`lib.rs`) with the program on it (`main.rs`), and `embed.rs` (feature `embed`, which the plugin has without a windowing backend)
gives a DAW's main thread an `Editor` to make, put in a window, size, show, hide and drop.

- **A thread for each editor**, with a Slint platform of its own (one window, a buffer, 60 frames a second at most, asleep at
  rest). The shell's state is the thread's own, so editors are apart, and nothing the UI does holds up the DAW. Another thread's
  answer (a plugin scan) goes back through `shell::poster()`: Slint has one event loop for a process, and here it is not ours.
- **A view for each system** shows the picture and hands on the pointer and the keys: an NSView (`embed/mac.rs`), a child HWND
  (`embed/win.rs`) and an X11 window on a connection of its own (`embed/x11.rs`).
- **The end is waited for**: dropping the editor ends its thread and its connection (`Client::stop`) and takes the view out of the
  window. A plugin scan it began may run on, so the module stays loaded.
- **Not there**: the clipboard, other pointer shapes, and Undo by a key, which is the DAW's. Plugins' own `.slint` widgets are
  checked by `oscairn-widget-check`, which ships beside the plugin's binary (the DAW is not this program, `embed.rs` `CHECKER`);
  on Windows there is no checker yet, so their fallbacks show.
- **Thin wrapper** (#954): the editor is `embedded` (profile flag), a single-Performance wrapper with no Home, App Switcher,
  Setlist, Recorder or device settings. The top bar has Back (when inside a sub-screen), Performance and Library shortcut icons,
  the title, and the More menu (Performance actions only, no Record/Capture). Escape on Library goes to Play; Escape on Play
  stays on Play. Standalone and device modes are unchanged.
- **Tests**: `embed/tests.rs` with no window; ctest `plugin-clap-gui`, a host that opens the built Oscairn.clap's editor in an
  NSWindow never on the screen, or on an Xvfb.

## The device's compositor

`ui/compositor` is `oscairn-compositor` (#263), a small Wayland compositor on
[Smithay](https://github.com/Smithay/smithay): on a device it has the display (DRM, in memory the
processor paints, or [on the GPU](#on-the-gpu)) and the touch screen, mouse and keyboard (libinput), and shows the UI and
other programs' windows. It is a package of its own, Linux only, installed as `/usr/bin/oscairn-compositor`
by the same option as the UI.

- **How it starts.** The start script runs `oscairn-compositor --rotation DEGREES [--gpu] -- oscairn-ui ...`. It
  opens the display, starts the UI as its client over a connection it made beforehand, and ends when
  the UI ends, with the UI's status. Its status 69 says it could show nothing: no display it may use,
  no picture from the UI within 8 seconds (`OSCAIRN_FIRST_FRAME_SECS`), or the display lost. The start
  script then runs the UI straight on the display, as before there was a compositor.
- **Where it runs.** On the images with the common session (`qemu-aarch64`, `imx8mm-evk`) always. On the
  FANTOM only with `OSCAIRN_COMPOSITOR=1` in `etc/default/oscairn-engine` or the environment: neither its
  cost to the audio nor its touch has been measured on a unit.
- **An app** is any Wayland client of `$XDG_RUNTIME_DIR/wayland-0` (`/run/oscairn/wayland-0`, a folder only
  root can open) with an xdg-shell window; the apps the UI starts (`ui/src/apps/host.rs`) inherit its name
  as `WAYLAND_DISPLAY`. It gets the screen below the UI's top bar, and comes to the front with its first
  picture, once: a window it opens later, or takes away and opens again, comes to the front by itself only over
  its own, and otherwise waits as a tile on Home. When it ends, the UI is there again.
- **The way back, without touch too.** EXIT on the panel (the Super key on a computer's keyboard), or a
  press on the top bar, brings the UI back; the app stays open as a tile at the end of Home, which
  brings it to the front again. A panel button mapped to `apps` brings the UI back with the
  [app switcher](#the-app-switcher) open. The panel's other navigation reaches the app in front as keys.
- **What the UI and it say to each other** goes over a private socket the UI inherits
  (`OSCAIRN_COMPOSITOR_FD`, JSON, `ui/compositor/src/control.rs`): the top bar's height, the frame rate,
  which window is in front, a key; and back, the open windows, each with the process that opened it (as the kernel
  says, not the app). By that, in the process group the UI started an app in, an installed app's own tile brings its
  window to the front, and the app in front is ended after the others when memory runs out. No app has the socket.
- **Clients are not trusted.** At most 32 windows and 32 clients; a client that breaks the protocol or cuts
  its shared memory short is ended, and the rest run on. Of a hidden window's requests for a next frame the
  latest 32 wait for it to be shown; older ones are answered at once, so none pile up.
- **Not there yet:** popups are dismissed as they open, subsurfaces and buffer scales are not drawn, a
  sheet over the asker (RFC 0022) and X11 programs have no place, and no installed app draws a window yet:
  #390 brings the first plugin interfaces and the measurements on the FANTOM.

`cargo test` in `ui/compositor` runs real Wayland clients against it with memory as the display (on Linux;
elsewhere only the painting and the messages are tested); `cargo test --features gpu` runs some of them again with the
display drawn by OpenGL, Mesa's software device standing in for a GPU, and checks that it draws what the processor paints. `os/build.sh test` starts a second program on a
QEMU image and checks that it shows below the top bar and that the UI comes back.

## On the GPU

A board whose GPU has a driver in Mesa and the mainline kernel can draw the UI and apps with it (#911, #915): RK3588
(Mali-G610, `panthor`), Raspberry Pi 5 (`v3d`), i.MX 8M (`etnaviv`), x86. No profile asks for it yet, and it
has run on no such board. The UI straight on the display ran in QEMU on 2026-12-25, whose virtual display has no GPU driver,
so that OpenGL is refused and the session goes back to software (with the refusal taken out for the test, it drew Home
through OpenGL). The compositor on the GPU has run only in its tests, on Mesa's software device.

- **In the image only where the profile says so.** `"gpu": true` on the profile's first screen needs
  `BR2_PACKAGE_OSCAIRN_UI_GPU` (CMake's `OSCAIRN_UI_GPU`, the cargo feature `gpu`) with Mesa's GBM, EGL and
  OpenGL ES, and the GPU's drivers in Mesa and the kernel. Without it the program has no OpenGL and links no `libgbm`, and
  `os/scripts/check-image-profile.py` fails an image where the two disagree. A FANTOM-0 build with it is refused.
- **How it runs.** The session starts [the compositor](#the-devices-compositor) with `--gpu` (its cargo feature `gpu`
  too): it draws each frame with OpenGL ES into buffers the display shows (GBM), turned as the panel is, and starts the UI
  with `SLINT_BACKEND=winit-femtovg`, drawing with FemtoVG over OpenGL ES. It offers clients linux-dmabuf (version 4,
  whose feedback names the display's device), so the UI's and an app's pictures stay on the GPU and are drawn from there,
  never read back by the processor; one in shared memory is uploaded. A client's buffer the GPU cannot take is refused,
  and one that fails as it is drawn ends that client. `ui/compositor/src/gpu.rs`.
- **The way back to software.** Where the display has no GPU driver, or its OpenGL is drawn on the CPU (llvmpipe), the
  compositor says so and paints in memory as without `--gpu`, the UI in software. Any end but a clean one (an error or a
  crash in the driver, no first frame within 8 seconds) sends the session back to the compositor without `--gpu` until the
  session starts again. By hand, `SLINT_BACKEND=linuxkms-femtovg` still runs the UI straight on the display with OpenGL
  (`SLINT_BACKEND=linuxkms` goes on to the software renderer in the same process when OpenGL does not start); the session
  no longer does. An app is never given the shell's KMS backend (`ui/src/apps/host.rs`, `given`).
- **Not there yet:** every frame is drawn whole and waited for, and shared memory is uploaded whole; nothing is measured.

## On a device: the run recipe (not yet run on a unit)

1. Build the bundle (`os/fantom-bundle.sh`): it carries `usr/bin/oscairn-ui` and its libraries,
   with the start and stop scripts and the JUCE app of the same tree.
2. Unpack it as any bundle; nothing is copied in by hand.
3. Start: `./oscairn-fantom-start` (the Rust UI); stop with
   `./oscairn-fantom-stop`. `SLINT_KMS_FRAME_STATS=1` in `etc/default/oscairn-engine` is not passed
   on; for frame statistics run `oscairn-ui` by hand through `start-chroot.sh` with it set.
4. Measure, with ST Final playing and keys held, as the prototype's runs: the engine's deadline
   misses and silenced blocks (`oscairn-engine-timing`) and `oscairn-ui`'s CPU (`/proc/PID/stat`)
   over 10 s of moving the cursor on Home and through a long Setlist (the dial held turning; a view
   turns each nine or so slots), and at rest; the top bar at rest and updating (CPU of the shell
   with nothing touched: the meters move twice a second); resident memory
   (`/proc/PID/smaps_rollup`).
5. By hand: a tap lands where it is drawn (the touch rule); the VALUE dial, E1 and E6, ENTER and
   EXIT move, confirm and cancel on Home and the Setlist; confirming Settings hands the display
   over and its Home comes back: time both ways from the keeper's lines in `oscairn-fantom.log`
   (whole seconds) or a stopwatch.


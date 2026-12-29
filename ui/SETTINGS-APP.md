# The Settings app: inventory and checklist

(The JUCE shell and the C++ control layer were deleted in RFC 0049 step 5. The C++ names below are the record of
what was ported; the live request handlers are the Rust ones under `core/control/rust/src/rpc/`.)

Owner's decision (2026-11-15, `.trail/learnings/2026-11-15-port-a-whole-app-to-the-jacob.md`): an app moves to the Rust
shell as a whole and Home's tile opens it only when every screen of it works. The order he gave: the Performance app,
the Library app, "after those apps do the settings app too". This file is the Settings app's checklist, in the form of
`ui/LIBRARY-APP.md` and `ui/PERFORMANCE-APP.md`, whose "Owner requirements" are binding on every screen here too (a
theme for everything, no touch needed, reflow for any size, nothing at rest costs a request or a redraw, the UI never
waits on the engine, one cursor at a time, tabs are the shared family). A row is ticked `[x]` in the commit that builds
it, with its test.

Sources: the JUCE Settings app, `hosts/standalone/apps/settings/` (deleted in #285; see the tree before that change) (`Pages.cpp` the one list of pages, `Frame.cpp`,
`AudioPage.cpp`, `MidiControllersPage.cpp`, `RepositoriesPage.cpp`, `SigningKeysPage.cpp`, `TopBarPage.cpp`,
`AboutPage.cpp`, `SettingsApp.cpp`, `README.md`), what they use (`Theme.cpp` and `Theme.h`, `SigningKeys.h`,
`Profile.h`, `PluginBrowser.cpp`'s theme chooser), RFCs 0024 (device profiles, the audio device and the controller
ports), 0031 (repositories), 0006 (signing), 0022 (the Settings app), 0036, 0037, 0039 (pages named and not built),
`docs/control-protocol.md`, and the handlers of `core/control/rust/src/rpc/` (then `json_rpc.cpp`), read for every request below.

## State

Written 2026-11-16, branch `rust-settings` from `rust-library` (bca03b01). Home's Settings tile opens the Rust app (the JUCE app and the
`PORTED`/`OSCAIRN_UI_SETTINGS` switch were removed in #285). All 54 rows are built and ticked, and the rows of the new
page P (Packages, P1 to P5) too; the tile flipped later.
The Start page (St1, a boot choice the JUCE app has no page for) was added later on branch `ds/issue-Q273`.
See the last section.

## What the reference is

The JUCE Settings app is a program of its own (`oscairn.settings`, manifest `system` alone). Its pages, in the order
the list shows them (`Pages.cpp`): Audio, Package repositories, Signing keys, MIDI controllers, Top bar, About; each
page has `applies` (a profile test) and every one of these six is `everywhere`. Five more are named by RFCs and are
`notBuilt` (never shown, no class, no request in the engine): Appearance, Installed content, Storage, Network,
Bluetooth, Date and time (`Pages.cpp:34-43`). **The reference has no Appearance page**: where a player chooses a theme
today is the JUCE Performance window's "Plugins and appearance" (`PluginBrowser.cpp:15`, `:33`), which calls
`Theme::apply` and `Theme::install`. The owner's brief makes Settings the place for it, so the Appearance page here is
built from that code and from `Theme.cpp`, and is recorded as such (rows A*).

The frame (`Frame.cpp`): a list of pages and the page chosen, scrolling; wide with a mouse the first page is chosen at
once, narrow the list is a page of its own with a back button. Here the pages are the shared tab family on the shared
list screen (the Library's way), `tabPlacement` of the theme putting them in a strip or a rail.

## The three kinds, and where each page shows

Kinds: **U** universal (every Oscairn device and desktop), **D** per desktop OS (only a computer has it), **H** per
hardware target (only a given instrument has it). A page shows only where the device profile says it applies
(`ui/src/profile.rs`); hardware a product does not have is not shown at all.

| Page | Kind | Shown on |
|---|---|---|
| Appearance | U | every profile |
| Top bar | U | every profile |
| MIDI controllers | U | every profile |
| Package repositories | U | every profile |
| Signing keys | U | every profile |
| Backup | U | every profile (RFC 0038; not in the reference) |
| Update | H | a profile whose `install.update` is `bundle-swap` (RFC 0028, #219; not in the reference) |
| Apps | U | every profile: which app answers an action two or more offer (RFC 0022 step 3) |
| Start | U | every profile |
| Diagnostics | U | every profile |
| About | U | every profile |
| Audio | D, and H where a device chooses | every profile: it holds the capture length (`capture.buffer`, issue #19), which every profile has; where `audio.device` is fixed (the keyboard's profile, the engine says `fixed: true`) the device shows read-only and the rate, size and capture length stay |

The reference shows Audio on every profile (and says "Fixed by the device profile" on the keyboard); the owner's
rule (a page appears only where it applies) keeps it there, for the capture length, with the fixed device read-only. Nothing in the reference is H: the pages the owner's
examples name (the panel, the audio routing, pedals, the boot behavior, Bluetooth) have no page, no request and no
file in the JUCE Settings app; they are listed under "Not in the Settings app" with what exists instead.

## How to read a row

**Ref** is where the reference does it (`apps/settings/` unless a file is named). **Request** is what it sends, with
the parameters as the real handler takes them, or the file it reads and writes; **No touch** is how it is done with
the dial, the knobs under the screen and the buttons only: the border cursor moves, a press confirms, Cancel (the
hardware EXIT button) backs out of an edit, then of the page. Touch always works as well. **Cut** `1` is what a player
changes most (appearance, the top bar, controllers, the audio device where there is one); `2` is the rest.
Status: `[x]` built and tested in the Rust shell, `[ ]` not yet, `n/a` the reference has no such thing or the
difference is recorded in the row.

## S. The frame

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| S1 | 1 | U | Home's Settings tile opens the app (the line "Audio, controllers, keys"); its bar says `Settings`, then the page; Back goes Home; the tile hands over as before until the switch | `SettingsApp.cpp`; Home `Main.cpp` | none | press the tile; Cancel on the first level goes Home | [x] src/shell/settings_glue.rs `PORTED`, `OSCAIRN_UI_SETTINGS`; tests/settings_shell.rs `the_tile_opens_the_rust_app_only_when_it_is_switched_on` |
| S2 | 1 | U | The pages as the shared tabs (a strip or a rail by the theme's `tabPlacement`), in the order Appearance, Top bar, MIDI controllers, Audio, Package repositories, Signing keys, Backup, Apps, Start, Diagnostics, About (the reference's order with Appearance, Backup, Apps, Start and Diagnostics new, the player's most used first) | `Pages.cpp:25-44`, `Frame.cpp:131-218` | none | the dial or the left knob walks the tabs then the rows, a press on a tab shows it | [x] src/settings_app.rs, slint/settings.slint; tests/settings.rs `the_pages_are_the_profiles_tabs`, `a_tab_shows_its_page_by_touch_and_by_the_dial` |
| S3 | 1 | U | Which pages show for the profile (the table above); a page for hardware the profile lacks is not there | `Pages.cpp:19-24`, `Frame.cpp:117-121` (`shownPages`) | profile | - | [x] `Id::applies`, `Profile::audio_fixed`; tests/settings.rs `the_pages_are_the_profiles_tabs` (every built-in device profile has Audio, the keyboard's too: the capture length applies to all; tests/settings.rs `the_capture_buffer_is_reached_on_a_device_that_fixes_the_audio`) |
| S4 | 1 | U | Every page's reads and writes are asked without waiting: the screen answers the dial while a request is out, a request the engine refuses as busy (`-32009`) is asked again, a listing that fails is said under the page ("could not be read: why") | `Engine::job` (`README.md` "Adding a page" 2) | all | - | [x] `Screen::reply` (busy: again after 300 ms), every page's listing error; tests/settings.rs `a_busy_engine_is_asked_again`, `a_fixed_device_is_shown_so_and_cannot_be_changed`, `a_refused_choice_is_said_under_its_port` |
| S5 | 1 | U | Nothing at rest costs a request or a frame: a page lists again only when the status says its list changed (`audioDeviceList`, `midiPortList`), never on a timer | `AudioPage.cpp:104-108`, `MidiControllersPage.cpp:145-148` (a 250 ms timer there) | `status` notification | - | [x] tests/settings.rs `a_page_asks_when_shown_and_nothing_at_rest`, tests/settings_shell.rs `at_rest_it_costs_no_request_and_no_frame` |
| S6 | 1 | U | Reflow at 1280x720 scale 1, the keyboard's 826x465 logical (1.55), 800x480 and large windows; long names shrink to 70% before they are cut | owner | none | - | [x] tests/settings_shots.rs `pictures_of_the_settings_app`: every page in 3 windows (826x465 logical, 1280x720, 800x480), 3 themes and 2 profiles, rows and cursor checked, pictures in target/screens/settings-*.png |
| S7 | 1 | U | The path in the bar reads `Settings › Page` (and the open sub-list); the page's own actions are the bar's | `Frame.cpp:178-186` | none | - | [x] `Screen::path`; tests/settings.rs `a_tab_shows_its_page_by_touch_and_by_the_dial`, tests/settings_second.rs `a_theme_is_installed_from_its_folder` |

## A. Appearance (new in the Rust app: the reference's page is `notBuilt`)

The choice and its install are `Theme::apply` and `Theme::install` (`Theme.cpp:329-352`), reached from
`PluginBrowser.cpp:15`. The choice is the configuration folder's `appearance.txt` (a theme's id; empty: the profile's
theme, then the built-in default), the installed themes are folders `themes/<id>/` beside it; both are shared with the
JUCE app, which watches `appearance.txt` once a second (`Theme::timerCallback`), so a change here shows in a JUCE
screen and the other way round.

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| A1 | 1 | U | The installed themes listed by name (the built-in folder, then the installed one; a folder whose name is not its id, one that fails to parse, or an installed one with a built-in's id, is left out) with the one in use marked | `Theme.cpp:353-361` `installed`; `PluginBrowser.cpp:33` | files: built-in `themes/` and `<config>/themes/*/theme.json` | rows of a list | [x] src/settings_look.rs `installed`; tests/settings.rs `the_installed_themes_are_listed_with_what_each_sets` |
| A2 | 1 | U | Choosing one applies it at once to every screen (they lay out again for its spacing, font scale, tab placement and styles) and stores it: the theme is read and checked first (fonts, files, sizes), then `appearance.txt` is replaced atomically with the id; a theme that cannot be read says why under the list and nothing is written | `Theme.cpp:329-331` `apply`, `:28-57` `write`; `PluginBrowser.cpp:15` | file `<config>/appearance.txt` | press on a row | [x] `Appearance::pick`; tests/settings.rs `choosing_a_theme_shows_it_and_keeps_it`, `a_theme_that_cannot_be_used_is_said`; tests/settings_shell.rs `a_chosen_theme_is_the_shells` |
| A3 | 1 | U | What the theme under the cursor sets, in the panel: its name and id, spacing, font scale, tab placement, button, tab and row styles, corner radius (a preview of the look before applying is not in the reference: the choice applies at once and is chosen again to undo it) | `Theme.h` `ThemeData`; owner's list | files | the right knob scrolls the panel | [x] the panel (`Appearance::info`), tests/settings.rs `the_installed_themes_are_listed_with_what_each_sets`; the reference has no preview of the look: n/a, the choice applies at once |
| A4 | 1 | U | With no choice made the theme in use is the profile's `screens[].theme`, else the built-in default; the list marks it as in use | `Theme.cpp:322-327` `defaultId`, `:367-372` `reload` | files, profile | - | [x] tests/settings.rs `the_installed_themes_are_listed_with_what_each_sets` |
| A5 | 1 | U | The theme chosen that cannot be used (removed, broken) falls back to the default and the page says why, as `Theme::error()` | `Theme.cpp:367-372`, `Theme.h` `error()` | files | - | [x] tests/settings.rs `a_theme_that_cannot_be_used_is_said` |
| A6 | 2 | U | Install a theme from a folder or its `theme.json`: read and checked as `load`, a built-in's id refused, the files it names copied into a staging folder renamed into place (an id already installed must be identical), then applied | `Theme.cpp:332-352` `install`; `PluginBrowser.cpp` `themeButton_` | files; the shell's file chooser | the file chooser (Library's) | [x] `Appearance::install`, the shared chooser (`library/files.rs`); tests/settings_second.rs `a_theme_is_installed_from_its_folder`, `a_theme_that_cannot_be_installed_is_refused` |
| A8 | 1 | U | Tab placement (RFC 0051, #622), the page's last row after the themes: Automatic (the default: the theme's placement, else the screen's context, along the bottom in Part Edit), Top, Side or Bottom, which wins over both on every screen; stored at once and shown at once in every window | none (new) | file `<config>/tab-placement.txt` (`automatic`, `top`, `side`, `bottom`; anything else reads as Automatic) | a press on the row, then the choices, as St1 | [x] `Appearance` (src/settings_look.rs), `settings::tab_placement`; tests/settings.rs `the_tab_placement_is_chosen_and_kept`, tests/tab_placement.rs |
| A7 | 1 | U | A change of theme from outside (the JUCE app, another shell) is followed by the page: its list marks the new one | `Theme.cpp:367` | file read once a second (`theme::follow`) | - | [x] `theme_followed` (src/theme.rs `follow`, which no longer applies a theme already shown); tests/settings.rs `a_theme_chosen_elsewhere_is_marked_when_the_shell_shows_it` |

## T. Top bar

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| T1 | 1 | U | CPU: how the top bar shows it, Bar and percent (the default) / Bar / Percent / Hidden, with the line "How full the CPU is: the share of each audio block's time the engine takes." | `TopBarPage.cpp:8-31` | file `<config>/top-bar.json` `cpu` (`bar`, `percent`, `none`; Bar and percent leaves the key out, and an old `device` or no value reads as it) | press, then the choices | [x] `TopBarPage`; tests/settings.rs `the_top_bar_choices_are_stored_and_shown` |
| T2 | 1 | U | RAM, the same choices, "How much of the device's memory is in use." | `TopBarPage.cpp:32-34` | `top-bar.json` `ram` | the same | [x] the same |
| T3 | 1 | U | A change is stored at once (the file made, its folder created, replaced whole); when it cannot be written the page says "Not saved: PATH cannot be written." in the danger color | `TopBarPage.cpp:36-44` | `top-bar.json` | - | [x] tests/settings.rs `the_top_bar_says_why_it_was_not_saved` |
| T4 | 1 | U | Shortcut 1, 2, ...: the top bar's shortcuts after the open apps (#942), in order, each None or one of the shell's own apps (Performance, Library, Setlist, Recordings, Settings), and one row more than are chosen while an app is left; Performance and Library at first. An app chosen again moves to its new place; None takes one out. "Icons on the top bar after the open apps, in this order: each opens its app where it was left. Choosing an app already in another place moves it here." | none (new) | `top-bar.json` `shortcuts`, a list of app ids (left out while it is the default; `[]`: none) | press, then the choices | [x] `TopBarPage`; tests/settings.rs `the_top_bar_shortcuts_are_chosen_in_order_and_stored` |
| T4 | 1 | U | The bar changes at once (the reference: the next time the Rust Home opens) | `docs/rust-ui.md` "What shows" | `shell::show_settings` | - | [x] `Ctx::meters`; tests/settings.rs `the_top_bar_choices_are_stored_and_shown`, tests/settings_shell.rs `a_choice_is_a_menu_over_the_screen` |

## P. Apps (kind U)

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| P1 | 1 | U | A row per action two or more apps offer (the shell's own Setlist among them), its value the app chosen or "Ask each time"; one faint row "Choices: None to make" when there is none; the panel lists the apps that offer the row's action | RFC 0022 "Third-party apps" | file `<config>/apps.json` (`defaults`), the apps' `app.json` | rows of a list | [x] Moved to the Package Manager's Installed view (#991): one row a package `packages.installed` reports, its parts (RFC 0050) listed under it in the panel and never a row of their own; libraries `library.libraries` lists are no longer merged in, which listed a package's init library as a package that then could not be removed. src/library/catalog_flow.rs `Catalog::in_view`, `installed_map`; tests/library_catalog.rs `a_packages_parts_live_under_it_and_go_with_it`; src/library/catalog_flow.rs unit test `a_packages_parts_are_listed_under_it_never_as_packages_of_their_own` |
| P2 | 1 | U | A press lists "Ask each time" and each app that offers it, the one chosen ticked; a choice is kept at once (the file read again and only that action changed, so this page and the Library's chooser never write over each other's choices); one that cannot be written says "Not saved" and why in the danger color | RFC 0022 "Outcome" | `apps.json` | press, then the choices | [x] Moved to the Package Manager (#991), the same questions and requests: src/library/removal.rs (ported from the Installed page), reached by Uninstall on the panel's button, the bar, or a press on an installed row; the package's own ID is sent, its parts go with it. src/library/removal.rs unit tests; tests/library_catalog.rs `a_packages_parts_live_under_it_and_go_with_it`, `a_canceled_or_refused_removal_removes_nothing`; tests/settings_shots.rs `pictures_of_the_package_manager` |

## D. Audio (kind D; H where the device chooses; on every profile, a fixed device read-only)

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| D1 | 1 | D | The devices listed when the page opens: outputs, inputs where the engine opens inputs, each with its sample rates and buffer sizes; the open one chosen in each list; "Reading..." until then | `AudioPage.cpp:41-65`, `:67-77` | `audio.devices {}` | rows | [x] src/settings_audio.rs; tests/settings.rs `the_audio_devices_are_listed` |
| D2 | 1 | D | Output device: a choice among the outputs; disabled when there is one, when the profile fixes it, while a change is out | `AudioPage.cpp:51-52`, `:117-118` | `audio.set {output}` | press, then the list | [x] tests/settings.rs `each_audio_choice_is_one_request`, `a_fixed_device_is_shown_so_and_cannot_be_changed` |
| D3 | 1 | D | Input device: the row is there only when the engine lists inputs; "The audio inputs' device." | `AudioPage.cpp:45`, `:121-122` | `audio.set {input}` | the same | [x] tests/settings.rs `each_audio_choice_is_one_request`, `the_audio_devices_are_listed` (no row without inputs) |
| D4 | 1 | D | Sample rate of the open output, "Samples a second. A new rate restarts every plugin at it, keeping its sound." ("48000 Hz") | `AudioPage.cpp:46`, `:53-56` | `audio.set {sampleRate}` | the same | [x] tests/settings.rs `each_audio_choice_is_one_request` |
| D5 | 1 | D | Buffer size of the open output with its time ("128 samples (2.7 ms)"), "Smaller answers your playing sooner; larger is safer from dropouts." | `AudioPage.cpp:47`, `:57-60`, `:101-103` | `audio.set {bufferSize}` | the same | [x] tests/settings.rs `each_audio_choice_is_one_request` |
| D6 | 1 | D | The line under Output says where the device came from: "Chosen here; it opens again at the next start." (`user`), "Set when the engine started, by this device's profile or its options." (`profile`), "The system's default device." (`default`), "No audio device: started with --audio null." (`null`), "Fixed by the device profile: its channels are wired to this device." (`fixed`), and the engine's `notice` first (a choice passed over), in the danger color | `AudioPage.cpp:8-15`, `:110-116` | `audio.devices` `source`, `notice`, `fixed` | the right knob scrolls the panel | [x] tests/settings.rs `the_audio_devices_are_listed`, `a_fixed_device_is_shown_so_and_cannot_be_changed` |
| D7 | 1 | D | While a change is out every choice is disabled and the row says "Opening it..." (output, input) or "Restarting the audio device..." (rate, size); a second change is ignored | `AudioPage.cpp:80-88` | `audio.set` (30 s limit there; asked without waiting here) | - | [x] tests/settings.rs `while_a_change_is_out_the_page_waits` |
| D8 | 1 | D | A change refused, or a device that did not open (the last one plays again): the engine's reason is said under what was changed, in the danger color, and the devices are listed again as they are | `AudioPage.cpp:89-98` | `audio.set` error `-32005` | - | [x] tests/settings.rs `a_device_that_does_not_open_leaves_the_last_one` |
| D9 | 1 | D | The page lists again when the status says the device list, the device, its rate or its size changed (here or elsewhere) | `AudioPage.cpp:104-108` | `status` `audioDeviceList`, `audioDevice`, `sampleRate`, `bufferSize` | - | [x] tests/settings.rs `a_new_rate_is_shown_when_the_status_says_it_changed`, tests/settings_shell.rs `the_status_reaches_the_page_shown` |
| D10 | 1 | D | The listing fails: "The devices could not be read: why" under Output | `AudioPage.cpp:115` | `audio.devices` error | - | [x] tests/settings.rs `a_fixed_device_is_shown_so_and_cannot_be_changed` |
| D11 | 1 | D | **Protection against a bad choice**: the reference asks no question and has no timed revert; the engine opens a new device and, if it fails, opens the last again and refuses with the reason (D8); the profile's fixed device cannot be changed (D2); one change at a time (D7). Matched exactly, no looser path | `AudioPage.cpp`; `control.h:170-173` | `audio.set` | - | [x] no question, no timed revert: tests/settings.rs `a_device_that_does_not_open_leaves_the_last_one`, `a_fixed_device_is_shown_so_and_cannot_be_changed`, `while_a_change_is_out_the_page_waits` |

## C. MIDI controllers (kind U)

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| C1 | 1 | U | Each MIDI input listed by name, with the controller profile that plays it and an Ignore switch; "No MIDI input is connected" when none | `MidiControllersPage.cpp:61-69`, `:100-127` | `controllers.inputs {}` | rows | [x] src/settings_controllers.rs; tests/settings.rs `each_port_has_its_profile_and_an_ignore_switch` |
| C2 | 1 | U | Profile of a port: Automatic ("Automatic (first that fits)"), None, each profile that fits, and "Each of these, by MIDI channel" where several fit (identical controllers); the current choice selected | `MidiControllersPage.cpp:92-115` | `controllers.choose {input, profiles:[ids]}` or `{input, automatic:true}` | press, then the list | [x] tests/settings.rs `a_ports_profile_is_chosen_from_a_list` |
| C3 | 1 | U | Ignore a port: everything it sends is left out; the profile choice is disabled while ignored | `MidiControllersPage.cpp:116-124` | `controllers.ignore {input, ignored}` | press toggles | [x] tests/settings.rs `ignoring_a_port_leaves_out_what_it_sends` (the Ignore switch is the row after its port's profile) |
| C4 | 1 | U | The line under each port says what it is: "Played by X (and the others chosen, by MIDI channel): its controls join.", "Read as Mackie Control by X.", "Left out: X sends the same on another port.", "No controller profile fits it: it plays notes as any MIDI input does.", "No profile: it plays notes as any MIDI input does.", "Ignored: everything it sends is left out." | `MidiControllersPage.cpp:15-26` | `controllers.inputs` `use`, `playing`, `ignored`, `profiles` | the right knob scrolls the panel | [x] tests/settings.rs `each_port_has_its_profile_and_an_ignore_switch` |
| C5 | 1 | U | A change is applied by the engine at once (kept, and the ports played by it); controls are disabled while it is out; a refusal is said under its port in the danger color and the ports are listed again | `MidiControllersPage.cpp:71-91` | `controllers.*` error `-32005` | - | [x] tests/settings.rs `a_refused_choice_is_said_under_its_port` |
| C6 | 1 | U | The page lists again when the status says `midiPortList` changed (inputs came or went, a choice changed elsewhere) | `MidiControllersPage.cpp:145-148` | `status` `midiPortList` | - | [x] tests/settings.rs `the_ports_are_listed_again_when_the_status_says_so`; tests/settings_shell.rs `the_status_reaches_the_page_shown` |
| C7 | 1 | U | The listing fails: "The inputs could not be read: why" | `MidiControllersPage.cpp:139-140` | `controllers.inputs` error | - | [x] tests/settings.rs `a_refused_choice_is_said_under_its_port` |
| C8 | 1 | U | **Protection against a bad choice**: none asked in the reference (a choice is kept by the engine and reversible on the same row); the shell's own panel is not a MIDI input, so no row here can turn it off. Matched exactly | `MidiControllersPage.cpp` | - | - | [x] no question is asked: tests/settings.rs `a_ports_profile_is_chosen_from_a_list`, `ignoring_a_port_leaves_out_what_it_sends` |
| C9 | 1 | U | A Clock out switch per MIDI output, after the inputs: on, the output sends the transport's tempo, Start, Stop and Song Position (the engine sends them together, RFC 0012); a press is one `transport.set {clockOutputs: [...]}` of the outputs' device rules (as a part's MIDI out picks them), shown as the engine keeps them; the output list comes in `status` `midiOutputs` | `Session` (`transport.set` `clockOutputs`) | `transport.get` `clockOutputs`, `transport.set {clockOutputs}`, `status` `midiOutputs` | press toggles | [x] src/settings_controllers.rs; tests/settings.rs `a_clock_out_switch_turns_an_output_in_the_clocks_set`, tests/settings_controllers.rs `outputs_read_the_status_and_the_clocks_set` |
| C10 | 1 | U | Keep the tempo (#471), the last row, with no port connected too: on, opening another Performance keeps the tempo that plays; faint until the engine says which it is, a refusal said beside it | none (new) | `settings.keepTempo {}`, `settings.keepTempo {keep}` | press toggles | [x] tests/settings.rs `keep_the_tempo_is_turned_on_the_last_row` |

## L. Ableton Link (kind U; RFC 0012 step 3, RFC 0039)

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| L1 | 2 | U | A switch per network interface, all off at first; the loopback is "This device's own apps"; one chosen that is not there now stays listed and says so | RFC 0039, "Per interface" | `link.get`; `link.set {interfaces}` | press toggles | [x] src/settings_link.rs; tests/settings.rs `link_is_turned_on_per_interface` |
| L2 | 2 | U | Share start and stop: a switch, off | RFC 0012 | `link.set {startStopSync}` | press toggles | [x] tests/settings.rs `link_is_turned_on_per_interface` |
| L3 | 2 | U | Others connected: how many, read when the page opens, once two seconds after a change, and by a press; nothing at rest | `link.get` `peers` | `link.get` | a press reads again | [x] tests/settings.rs `link_is_turned_on_per_interface`; tests/settings_shell.rs `every_page_by_panel_moves_is_idle_at_rest` |
| L4 | 2 | U | The panel says that Link has no password and anyone on the network can change the tempo; a refusal is said in the danger color, an engine without Link is one faint row | RFC 0039, "Unauthenticated services are labeled so" | - | - | [x] tests/settings.rs `link_is_turned_on_per_interface`, `an_engine_without_link_says_so` |

## R. Package repositories (kind U)

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| R1 | 2 | U | Each repository by name with its address, the fingerprint of its root key, and what it is ("Oscairn's own: it can be turned off, never removed", "This device's: ...", "turned off: the Catalog reads nothing from it") and its On switch | `RepositoriesPage.cpp:11-22`, `:166-188` | `packages.repositories {}` | rows | [x] src/settings_repos.rs; tests/settings_second.rs `each_repository_is_a_row_with_its_fingerprint` |
| R2 | 2 | U | Turn a repository on or off; listed again as the engine kept it, a refusal said under it ("Not changed: why") | `RepositoriesPage.cpp:166-181` | `packages.enableRepository {address, enabled}` | press toggles | [x] tests/settings_second.rs `a_repository_is_turned_on_and_off` |
| R3 | 2 | U | Remove (a repository the user added only), asked first: "Remove NAME?" "What you installed from it stays. Its root key is no longer trusted for repositories." (Remove, Cancel); a refusal "Not removed: why" | `RepositoriesPage.cpp:183-203` | `packages.removeRepository {address}` | two choices | [x] the bar's Remove...; tests/settings_second.rs `a_repository_is_removed_after_the_question` |
| R4 | 2 | U | Add a repository by its address: typed on the keyboard; only `https://` is taken ("Not an https address: a repository is added by its https:// address, such as https://packages.example.org. To install from a file, use the Library's Install... > File.") | `RepositoriesPage.cpp:108-113`, `:143-150` | none | the on-screen keyboard | [x] the bar's Add... or the last row; tests/settings_second.rs `only_an_https_address_is_added` |
| R5 | 2 | U | Read first, so only a repository that verifies is added: listed as a package job, asked about every 100 ms until it ends; "Reading ADDRESS..." then "Adding ADDRESS..." | `RepositoriesPage.cpp:79-106` | `packages.list {source}` -> `{job}`; `packages.job {job}` | - | [x] tests/settings_second.rs `a_repository_is_read_before_it_is_added` |
| R6 | 2 | U | A root key not trusted yet is offered by its fingerprint: "Trust this repository?" "It calls itself \"NAME\", signed by the root key whose fingerprint is XXXX XXXX XXXX XXXX. Trust it only if its publisher gave you that fingerprint." (Trust, Cancel); "Not added: its root key was not trusted." on Cancel | `RepositoriesPage.cpp:107-130` | the job's `error` "not a repository this device trusts", `rootKey`, `claimedName`; the key's ID is the first 16 hex of the SHA-256 of its 32 bytes (`signing.cpp:61`) | two choices | [x] `key_id` (its SHA-256 checked against published vectors and the real engine's IDs); tests/settings_second.rs `a_keys_id_is_what_the_engine_says`, `a_root_key_is_trusted_only_when_the_player_says_so` |
| R7 | 2 | U | Trusted: `packages.addRepository` trusts the key and lists it, the repository is read again for its name, then kept under the name its root claims; one that still does not verify is taken out again, key and all | `RepositoriesPage.cpp:131-146`, `:94-98` | `packages.addRepository {address, key, name}`, `packages.removeRepository` | - | [x] tests/settings_second.rs `a_root_key_is_trusted_only_when_the_player_says_so`, `a_repository_that_does_not_read_is_not_kept` |
| R8 | 2 | U | Errors: "Not read: why", "Not added: why"; the Add row and the address field are disabled while a job is out; Cancel on the field goes back to the Add button | `RepositoriesPage.cpp:79-146` | the requests | Cancel | [x] tests/settings_second.rs `a_repository_that_does_not_read_is_not_kept`, `a_repository_is_read_before_it_is_added`, `only_an_https_address_is_added` |
| R9 | 2 | U | **Protection**: the key of a new repository is trusted only after the question with its fingerprint; a repository that does not verify is not kept (R7); a repository added over http is refused by the app though the engine takes it. Matched exactly | `RepositoriesPage.cpp` | - | - | [x] tests/settings_second.rs `a_root_key_is_trusted_only_when_the_player_says_so`, `a_repository_that_does_not_read_is_not_kept`, `only_an_https_address_is_added` |

## P. Packages (kind U; the reference's `notBuilt` "Installed content" independent, RFC 0006)

Since #991 the Installed and Available pages are one **Packages** page, and what they listed is the Library's
**Package Manager** (LIBRARY-APP.md D4 to D7): the page's three rows (Available packages, Installed packages, Updates
with their count) each open it on that view, and Back returns to Settings. The page keeps Restore packages (P7) and
the install the Plugins page asks for (P6). P1 to P5 below say where each item now lives.

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| P1 | 2 | U | Everything installed in one list, by name whatever the case (the id where two share a name), no heading rows: every package `packages.installed` reports, and any library only `library.libraries` lists. Each row is one package: its name (`name`, else its id), the word for its kind (Plugin, Samples, Library) and its version; what an archive held is not listed apart, and the count under the list is of items. A long name is cut with an ellipsis in its row, whole on the panel, which says the kind, id, version, a library's item count and the publisher (the repository it came from, or a file; the handler reports no trust flag, so none is shown); the list scrolls with the dial and the panel cursor, and at rest it asks nothing and draws nothing | `notBuilt` (`Pages.cpp:34`, "Installed content"); RFC 0006 | `packages.installed` `{packages}`; `library.libraries` `{libraries}` | rows; a press opens a row's detail (P3) | [x] src/settings_installed.rs; tests/settings_second.rs `the_installed_is_one_list_by_name`, `every_installed_row_is_reached_and_nothing_at_rest`, `a_refused_installed_request_is_a_failed_row` |
| P2 | 2 | U | Remove... on every row: the question opens at once ("Remove NAME?", "Checking what uses it...", Cancel alone), `packages.removal` is asked and its answer words the questions (Cancel before it asks nothing more; one that cannot be read says why, with OK). Something uses it: "Used by: NAME (N items), N of your own" with Cancel / Remove anyway; else the plain Remove? / Cancel. Then, when it has dependencies nothing else uses: "Also remove what nothing else uses?", each with its size, Keep them / Remove them too / Cancel. Then one `packages.uninstall` (`evenIfUsed` after Remove anyway, `withUnused` the ids after Remove them too; a plugin package by its `version`), and the lists are read again, 200 ms apart for at most 5 s, until the package is gone; a refusal (the open Performance uses it, say) is shown as the engine words it and the row stays | RFC 0006, RFC 0009; docs/control-protocol.md | `packages.removal {id,version?}`; `packages.uninstall {id,version?,withUnused?,evenIfUsed?}` | the bar's action; the questions' choices | [x] tests/settings_second.rs `a_package_nothing_uses_is_removed_after_the_question`, `a_used_package_names_what_uses_it_and_offers_its_unused_dependencies`, `a_removal_is_followed_until_the_package_is_gone`, `canceling_a_remove_removes_nothing`, `a_refused_removal_says_why_and_the_row_stays`, `the_remove_question_opens_before_the_engine_answers`; tests/settings_shots.rs `pictures_of_the_installed_page` |
| P3 | 2 | U | A package's detail on confirming its row: id, version, publisher and key fingerprint, license, the platforms or size if `packages.installed` reports them, and which installed libraries or Performances name it as a dependency, if the protocol gives it | RFC 0006 | the answer to `packages.installed` | a press on a row | [x] Moved to the Package Manager's panel (#991): the row under the cursor's name, version, repository and signature, tags, summary, Included parts, then its facts. src/library/catalog_flow.rs `detail`; tests/library_catalog.rs `the_panel_shows_the_package_and_its_action` |
| P4 | 2 | U | **Available** (after Installed): what the enabled repositories offer, read once when the page is shown and on the bar's Refresh, nothing at rest. Each enabled repository is read as settings_repos.rs reads one (`packages.list` is a job, asked about every 100 ms until it ends, one after another; a repository that fails to read shows the usual failed row with the engine's words and the rest still lists), joined with what is installed: one alphabetical list by name (the id when two share one), each row its name, the word for its kind as the Installed page writes it, the version the engine would install as the Library's Catalog picks it (catalog.rs `offers`: the newest stable one this device can install, not yanked or withdrawn; else the newest, the row faint and the panel saying why), and a state word: "Installed" when it is installed, "Update from X" when an older version X is installed, nothing when it is not installed. The kind is `packages.installed`'s `kind` for what is installed; a listing carries none, so otherwise it is read from the version's `types` (only plugin builds: Plugin; only asset files: Samples; else Library). A row's install and update are P5 | docs/control-protocol.md `packages.repositories`, `packages.list`, `packages.job`, `packages.installed` | rows | [x] Moved to the Package Manager's Available view (#991), narrowed by repository, tag and search; the Packages page's Updates row counts the updates. src/settings_available.rs (the page), src/library/catalog_flow.rs; tests/settings_second.rs `the_packages_page_opens_the_package_manager`, tests/library_catalog.rs `the_search_repository_tag_and_view_narrow_together` |
| P5 | 2 | U | **Install and update from the Available page**: a row that is not installed gets Install, one with an older version installed gets Update, as a top bar action on the row under the cursor, asked first ("Install NAME VERSION?" with that version's size and the offering repository's name when the listing gives them; nothing until confirmed). Then the Library's own install (catalog_flow.rs `install_params`, `install_ended`, `trust_params`, which the Catalog uses too): `packages.install {source,id,version,acceptUnsignedCode,replace}`, its job asked about every 100 ms until it ends; code this device does not trust asks the Catalog's question, and its answer trusts the keys for plugins (`trust.list`, then `trust.set`) and installs again, or installs accepting unsigned code; a different build already here is not offered for replacing (the Catalog does that); the row says "Installing NAME VERSION..." while the job runs, with the bytes as they arrive, every row is faint and the bar has Cancel install (`packages.cancel`); optional parts are the engine's own choice here (the last install's, or all), chosen one by one in the Library's Catalog; on success both lists are read again (the repositories and what is installed), what the job lists as installed — the package it chose, its version and the notes — is shown, and a dependency the install brings is the engine's business; a refusal or a failed job is the engine's words, a job already running (reason `busy`) says so. | docs/control-protocol.md `packages.install`, `packages.job` | the bar's Install/Update; the question's choices | [x] Installing from a listing is the Package Manager's (LIBRARY-APP.md D6). The page's install machinery stays for P6 and P7 (`SettingsApp::bring`). tests/settings_second.rs `untrusted_plugin_code_asks_and_trusting_installs`, `an_install_says_its_bytes_and_is_canceled` and the rest of its install tests; tests/settings_shell.rs `the_install_prompt_marks_an_unknown_publisher_on_the_shell` (through the Package Manager) |
| P6 | 2 | U | **Plugins** (after Available; #893): the plugin versions sounds were saved with that are not installed or have a newer installed one, each row its name, version, how many sounds and "Sound unchanged", "May sound different" or "Not installed", the publisher's own words on the panel. A press opens what can be done: Upgrade all (N), Review & pick (a switch per sound, then Upgrade chosen), Install the missing version (looked for in the repositories, then installed on the Available page), for a read-only library Use the newer version for it (a switch, taken back the same way) and Update it (the Available page), and Remove the old version when nothing uses it (a switch). Nothing changes before a question that says what may sound different; the job says how far it is, and each sound that did not move says why. After an install on the Available page that newly leaves sounds at an older version, "Sounds saved with an older version" offers Review upgrades / Not now | RFC 0043; docs/control-protocol.md | `plugins.compatibilityReport`, `plugins.upgradeItems`, `versions.job`; `packages.lookup`, `packages.job` | rows, switches; Back goes up a level | [x] src/settings_plugins.rs, src/settings_available.rs; tests/settings_plugins.rs |
| P7 | 2 | U | **Restore packages** on the Packages page's bar, only while a restored backup names packages that are not here: a question first (what is installed and its size, and what the repository it came from does not have or is not on), then each installed as P5 installs one, one after another: only from the repository it came from, at the backup's version, or the one the engine would install when that is not offered. One that fails is named and the others go on; one canceled or declined ends it. Forget them empties the list | RFC 0038, "Restoring" | `system.restorePackages {forget?}`; `packages.install` | the bar's action; the question's choices | [x] src/settings_available.rs; tests/settings_second.rs `a_restored_backups_packages_are_installed_from_where_they_came`, `a_restored_package_comes_back_at_its_own_version`, `a_restored_package_that_fails_does_not_stop_the_others`, `a_restored_backups_packages_can_be_forgotten` |

## K. Signing keys (kind U)

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| K1 | 2 | U | The keys listed by name with their fingerprint (16 hex digits in groups of four); "No keys yet" when none | `SigningKeysPage.cpp:23-50` | `keys.list {}` | rows | [x] src/settings_keys.rs; tests/settings_second.rs `the_keys_are_listed_by_fingerprint` |
| K2 | 2 | U | Make a signing key: its name typed ("Its name, which only you see: letters, digits, '.', '-' and '_'. The private key stays on this device."), the key made and listed | `SigningKeysPage.cpp:12-20`; `SigningKeys.h:22-39` | `keys.make {name}`; `keys.list` | the on-screen keyboard | [x] tests/settings_second.rs `a_key_is_made_from_a_name`; tests/settings_shell.rs `a_name_is_typed_and_a_refusal_is_a_question` |
| K3 | 2 | U | A name the engine refuses is shown ("No key made" and why) | `SigningKeys.h:32-35` | `keys.make` errors `-32602`, `-32005` | - | [x] tests/settings_second.rs `a_key_is_made_from_a_name`; tests/settings_shell.rs `a_name_is_typed_and_a_refusal_is_a_question` |
| K4 | 2 | U | The listing fails: "The keys could not be read: why" | `SigningKeysPage.cpp:54` | `keys.list` error | - | [x] tests/settings_second.rs `the_keys_are_listed_by_fingerprint` |

## Bk. Backup (kind U; new in the Rust app, RFC 0038 steps 6 and 7)

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| Bk1 | 2 | U | Back up: a folder chosen in the shell's own chooser (an earlier backup's to bring it up to date), then how far it is in percent, a Cancel row, and what was written and left out | RFC 0038 | `system.backup {folder,profile}`; `system.backupJob` every 300 ms; `system.backupCancel` | rows | [x] src/settings_backup.rs; tests/settings_backup.rs `a_backup_is_a_folder_chosen_and_a_wait`, `jobs_are_canceled_and_failures_said` |
| Bk2 | 2 | U | Include signing keys: a switch, off; the passphrase is typed (shown as typed: the keyboard hides no text), at least 8 characters | RFC 0038, "Secrets" | `system.backup {passphrase}` | the on-screen keyboard | [x] tests/settings_backup.rs `signing_keys_go_with_a_passphrase` |
| Bk6 | 2 | U | Encrypt everything: a switch, off; on, the signing keys are included and the passphrase is asked for. An encrypted backup asks for its passphrase to be read, once for its review and its restore; a folder whose backup has another one is said, and nothing is changed | RFC 0038, "Secrets" | `system.backup {passphrase,encrypt}`; `system.restoreRead {passphrase}`; `system.restore {passphrase,keys}`; `system.backupJob` reason `encrypted` | rows, the on-screen keyboard | [x] tests/settings_backup.rs `everything_is_encrypted_with_a_passphrase`, `an_encrypted_backup_is_opened_once`, `a_wrong_passphrase_is_forgotten_with_its_backup` |
| Bk3 | 2 | U | Restore: a backup chosen, then its review (what it holds, the packages not here, the keys it trusts, the repositories it adds, another model's settings), switches for replacing settings and for the signing keys, asked before it starts, and "Restart Oscairn to finish" | RFC 0038, "Restoring" | `system.restoreRead`; `system.restore {folder,profile,settings,passphrase}` | rows, the question | [x] tests/settings_backup.rs `a_restore_is_reviewed_then_confirmed`, `a_backup_without_keys_asks_no_passphrase` |
| Bk4 | 2 | U | A wrong passphrase: Try again, Restore without the keys or Cancel | RFC 0038, "Secrets" | `system.backupJob` reason `passphrase` | the question | [x] tests/settings_backup.rs `a_wrong_passphrase_can_be_typed_again_or_left` |
| Bk5 | 2 | U | At the start, the shell's own settings and themes of a restore are taken before the first frame; the engine takes the rest | `core/package/rust/src/backup/apply.rs` | `<data>/.restore` | - | [x] src/settings.rs `take_restored`; tests/settings_backup.rs `a_waiting_restores_settings_are_taken_at_the_start` |

## B. About (kind U)

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| B1 | 2 | U | Oscairn's version (the release) | `AboutPage.cpp:9`, `:15` | build constant | rows | [x] `About`; tests/settings_second.rs `about_says_what_this_is`; the release comes from `OSCAIRN_RELEASE` in the cargo build's environment (ui/CMakeLists.txt, not built here) |
| B2 | 2 | U | Source: the first 12 characters of the commit, with the address of the tree at it, or "Development build" with "Built from a working copy, not a release's commit." | `AboutPage.cpp:10`, `:16` | build constant | - | [x] tests/settings_second.rs `about_says_what_this_is` |
| B3 | 2 | U | The engine's version ("Reading..." then the release; "Unknown" and why in the danger color when it cannot be read) | `AboutPage.cpp:11`, `:18-27` | `packages.preinstalled {}` `release` | - | [x] tests/settings_second.rs `about_says_what_this_is` |
| B4 | 2 | U | The license, AGPL-3.0-or-later, in its words, and where the texts are | `AboutPage.cpp:12`, `:19-21` | none | the right knob scrolls the panel | [x] tests/settings_second.rs `about_says_what_this_is` |
| B5 | 2 | H | Roland's system: on a device whose profile says `rolandNextBoot` (the FANTOM-07's is the only one) and whose engine answers `system.rolandNextBoot {}` as supported (its start names the file its boot script honors), the last row "Roland's system", Off or Next power-on. Off: asked first, "Start Roland's system next time?" "Roland's system will start at the next power-on. Turn the power off and on to start it." (Start Roland next time, Cancel), and only then `{set:true}`; Next power-on: a press takes it back (`{set:false}`). No restart is offered: no request reaches a reboot from the engine's chroot (docs/fantom-0.md, "Starting at power-on"). A refusal: "Not changed: why" | none (owner, 2026-11-26) | `system.rolandNextBoot {set?}` -> `{supported,set}` | press, then the question's choices | [x] src/settings_keys.rs `About`; tests/settings_second.rs `rolands_system_next_time_is_asked_first` |
| B6 | 2 | H | Licenses: on a device image (its build made `/usr/share/oscairn/licenses`), the row after License opens the list of every package on it, "Source code" (the written offer) first, each with its version and license; a press shows its license texts whole. An index that cannot be read: "The licenses could not be read: why" | none (RFC 0035, "License compliance") | `index.json`, `texts/` | the dial and Confirm; Cancel goes back a level, to the row it came from | [x] src/settings_licenses.rs; tests/settings_second.rs `the_licenses_are_read_without_touch`, `licenses_that_cannot_be_read_are_said` |
| B7 | 2 | U | Factory reset (RFC 0038, #205): the last row, Off or Next start, when the engine answers `system.reset {}`. Off: "Factory reset?" (Reset settings, Erase everything, Cancel); Erase everything asks again, "Erase everything?" (Cancel, and "Hold 3 seconds to erase", which is held, not pressed). Next start: a press takes it back (`{set:"none"}`). A refusal: "Not changed: why" | none | `system.reset {set?}` -> `{pending}` | press, then the questions' choices; the last is the panel's button, or Enter, held | [x] src/settings_keys.rs `About`; tests/settings_second.rs `a_factory_reset_is_asked_first_and_everything_twice`, tests/settings_shell.rs `a_factory_reset_by_the_dial_alone`, tests/overlays.rs `a_held_choice_hears_the_finger_down_and_up` |

## Dg. Diagnostics (new in the Rust app: RFC 0038, #147)

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| Dg1 | 2 | U | Versions, storage (free, and by kind in the panel), how many recent problems and missed blocks | new | `packages.preinstalled`, `record.storage`, `session.status`; the logs and the data folder, read off the UI thread | rows | [x] src/settings_diagnostics.rs; tests/settings_diagnostics.rs `the_page_shows_versions_storage_and_counts` |
| Dg2 | 2 | U | Recent problems, the newest first, "12 minutes ago" or "an earlier start", each whole in the panel | new | the ring `problems` and `Logs/system.log` | a press opens the list, Cancel leaves it | [x] `problems_are_listed_with_when` |
| Dg3 | 2 | U | Missed blocks of the last 24 hours, by plugin and minute | new | the same | the same | [x] `misses_are_shown_by_plugin_and_minute`, `a_miss_of_an_earlier_start_or_an_earlier_day_is_not_counted` |
| Dg4 | 2 | U | Debug logging, until the restart | new | `debug` in the rings' folder | a press | [x] `debug_logging_is_turned_on_and_off` |
| Dg5 | 2 | U | Create support file: its parts with their sizes, all on but the open Performance; every file read on the screen; saved with the file chooser, a file there asked about | new | `session.status`, `packages.installed`, `graph.get`, `performance.info` | a press on each | [x] src/support.rs; `the_support_file_has_no_secrets_and_no_performance`, `a_part_turned_off_is_absent`, `every_file_is_read_before_it_is_saved`, `a_file_there_is_asked_about`, `a_name_is_not_a_path_and_a_refusal_is_said`, `without_an_engine_the_logs_are_still_saved`, `a_link_among_the_logs_is_not_followed`, `the_document_is_the_open_performances`, `an_engine_that_does_not_answer_is_not_waited_for`, `the_shell_puts_the_file_together_with_an_engine_and_without` |

## U. Update (kind H; new in the Rust app: RFC 0028, #219)

On a device whose profile's `install.update` is `bundle-swap` (the FANTOM-07's). Six rows that never move: Version, Check
online, Check USB drive, Install update, Go back, Next power-on. Everything is `system.update` (docs/control-protocol.md).

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| U1 | 2 | H | How things stand: the version that runs, the next power-on's, one that was not kept and why, and, before anything is tried, why nothing can be installed yet (the user's content still inside the system, #220) | RFC 0028 | `system.update {do:"status"}` as the page opens | rows | [x] src/settings_update.rs; tests/settings_update.rs `what_cannot_be_installed_is_said_before_it_is_tried` |
| U2 | 2 | H | Check online or a USB drive: the release found stands on Install update; "Nothing newer", with why each file on the drive was not taken | RFC 0028 | `{do:"check"}`, `{do:"look"}` | a press on the row | [x] `an_update_is_found_online_asked_first_and_waited_for`, `an_update_is_found_on_a_drive` |
| U3 | 2 | H | Install, asked first, from where it was found. While any of this goes on its row says so over the shared loading bar and the others are faint; no warning. Then "turn the power off and on"; no restart is offered, as for B5 | docs/rust-ui.md, "Waits" | `{do:"download"}`, `{do:"usb"}`; `{}` every 300 ms until it is done | press, then the question's choices | [x] the same |
| U4 | 2 | H | Go back to the version before the last update, asked first | RFC 0028 | `{do:"previous"}` | press, then the question's choices | [x] `the_version_before_can_be_gone_back_to` |
| U5 | 2 | H | A failure in the engine's or the updater's words; an updater that is not there is said, never waited for | - | `-32005`; `state.error` | - | [x] `an_updater_that_is_not_there_is_said` |

## St. Start (new in the Rust app: the reference has no such page; `N6`'s boot choice moves here)

| # | Cut | Kind | Item | Ref | Request or file | No touch | Status |
|---|---|---|---|---|---|---|---|
| St1 | 2 | U | What Oscairn opens to at start, the row "Opens to": Home (the default), Setlist, Performance or Library; the choice is stored at once, start.txt replaced whole by `write_atomic`, and the shell reads it after the splash (`shell.rs start`, on a boot that does not hand the display over) and `go`s to the screen — Home sends nothing | `N6` (the boot choice was the start script's); the pages the choice opens are this shell's (Setlist, the Performance app's Play, the Library) | file `<config>/start.txt` (`home`, `setlist`, `performance`, `library`; anything unknown reads as Home) | a press on the row, then the choices, as T1 | [x] `Start` (src/settings_look.rs), `settings::start_page`; tests/settings.rs `choosing_a_start_page_keeps_it` (reached by the dial) and `the_shell_opens_to_the_start_page_setting` (src/tests.rs) |
| St2 | 2 | U | The control popup (issue #513), the row "Control popup": a card above every screen with a physical control's name and value while it moves, hidden 1.5 s after the last move; on by default, a press turns it over and stores it at once, control-popup.txt replaced whole by `write_atomic`; the shell keeps `controls.changed` subscribed while it is on | none (the JUCE app has no popup) | file `<config>/control-popup.txt` (`on`, `off`; anything but `off` reads as on) | a press on the row | [x] `Start` (src/settings_look.rs), `settings::control_popup`, `ControlPopup` (slint/popup.slint); tests/settings.rs `the_control_popup_switch_is_kept`, src/tests/popup.rs |
| St3 | 2 | U | The on-screen keyboard (#992), the row "On-screen keyboard": the top bar's keys icon and the playing keyboard it opens; by default the profile's `onScreenKeyboard` (on where the device has no keys of its own), a press turns it over and stores it at once, on-screen-keyboard.txt replaced whole by `write_atomic`; off, every window's icon goes and an open keyboard (drawer or window) closes, its notes let go | none (the JUCE app always offers its keyboard) | file `<config>/on-screen-keyboard.txt` (`on`, `off`; anything else reads as the profile's) | a press on the row | [x] `Start` (src/settings_look.rs), `settings::on_screen_keyboard`; src/tests/piano.rs `the_on_screen_keyboard_switch_hides_the_icon_closes_the_keyboard_and_is_kept` |

## N. Not in the Settings app

What the owner's scope examples or an RFC name that the JUCE Settings app does not have, with no request to build
it on (`core/control/rust/src/rpc/` has no `network.*`, `bluetooth.*`, `drives.*`, `time.*` or `updates.*` handler; the engine is not
changed here). None is shown.

| # | Item | Why not | Status |
|---|---|---|---|
| N1 | Network (RFC 0026, 0039) | `notBuilt` in `Pages.cpp:41`, no request | n/a |
| N2 | Bluetooth (RFC 0036) | `notBuilt` (`#if OSCAIRN_BLUETOOTH`), no request; a product without it must not show it | n/a |
| N3 | Date and time (RFC 0035) | `notBuilt`, no request | n/a |
| N4 | Storage (RFC 0037) | `notBuilt`, no `drives.*` request | n/a |
| N5 | Installed content (RFC 0006): the packages installed, withdrawn ones, removal | `notBuilt`; the Library's Libraries menu has the plugin store and uninstalling (LIBRARY-APP.md D) | page P |
| N6 | The panel, the audio routing, pedals and keys of a given instrument, boot behavior, window scaling | no page in the JUCE Settings app; routing and levels are the Performance app's Mixer and Routing; the profile fixes the panel; the boot choice is the Settings' Start page (St1), which the JUCE app has no page for | n/a |
| N7 | The capture buffer's length (`<config>/capture`) | read by the engine's start (`SessionSetup.cpp:11`); no Settings page writes it | n/a |
| N8 | The trust store (`trust.list`, `trust.set`, `trust.remove`) | `Control` has it; no Settings page lists it (RFC 0037 puts it in Settings later) | n/a |

## Items without a request

What the JUCE Settings app does that is not an engine request, and what the Rust shell does instead (it can only use
the control socket and its own files; the engine is not changed):

- **The chosen theme** (`appearance.txt`), **the installed themes** (`themes/`), **the top bar's choice**
  (`top-bar.json`), **the start page's choice** (`start.txt`, St1) **the control popup's switch** (`control-popup.txt`, St2) and **the on-screen keyboard's** (`on-screen-keyboard.txt`, St3): files in the configuration folder
  (`OSCAIRN_CONFIG_HOME`, else `~/Library/Application Support/Oscairn` or `~/.config/Oscairn`), shared with the JUCE
  app where it reads them; the shell reads and writes them with `std::fs` (A1-A7, T1-T4, St1-St3). `Theme::apply` writes
  through a temporary file (`Theme.cpp:50-54`); so does the shell, and `write_atomic` for the choice files.
- **The theme install's file chooser** (A6): JUCE's `FileChooser`; the shell's own, over `std::fs`
  (`library/files.rs`).
- **A key's ID from its public key** (R6): `signing::keyId`, the first 16 hex digits of the SHA-256 of the 32 raw bytes
  of the key; no request gives it for the root key of a repository job (the repositories list does give `id`), so the
  shell computes it.
- **Oscairn's version and source commit** (B1, B2): JUCE compile definitions (`OSCAIRN_RELEASE`,
  `OSCAIRN_SOURCE_COMMIT`); the shell takes them from the environment of the cargo build, else its crate's version.
- **The page list and which pages apply** (S3): the app's own `Pages.cpp` and the profile; the shell has the profile.
- **The app's window and the shell's show request** (`SettingsApp.cpp`): a separate process there; one screen of the
  shell here.

## Verified shapes: the real handlers against docs/control-protocol.md

Read in the handlers of `core/control/rust/src/rpc/` (then `json_rpc.cpp`; its line numbers are not kept) and asked of the real engine (built in this worktree,
`--audio null`, the keyboard's device profile, every folder private to the worktree, a socket in a private folder in /tmp: nothing of
this Mac's audio or MIDI was opened or changed). The test fake (`ui/src/tests/settings_fake.rs`) answers as these do: a request
carries the fields its handler takes and no others (`fields` refuses an unknown one with -32602 "Unknown or duplicate parameter
field"), and the errors have the words the real engine gave. A request from the Rust shell is a client of the socket, not an app
(`apps.connect`), so no permission rule applies to it (`permitted`, json_rpc.cpp:589-616).

| Request | Takes | Answers (and what it leaves) |
|---|---|---|
| `audio.devices` (:1307-1334) | none (`{}`) | `{outputs:[{name,sampleRates:[n],bufferSizes:[n]}],inputs:[same],output,input,sampleRate,bufferSize,source,fixed,notice}`; `source` is `user`, `profile`, `default` or `null` |
| `audio.set` (:1307-1334) | any of `output`, `input`, `sampleRate` (an **integer**: `integer(v)`), `bufferSize` | as `audio.devices`; `{}` changes nothing and answers the list; a choice not offered is `-32602` with what is offered; a device that fails to open is `-32005` and the last one plays again |
| `controllers.inputs`, `.choose`, `.ignore` (:1910-1945) | none; `input` and one of `profiles` (ids, empty for none) or `automatic:true`; `input`, `ignored` | `{inputs:[{name,profiles:[{id,name}],automatic,chosen:[id],playing:[id],use,ignored}]}`; the same list after a change |
| `keys.list`, `keys.make` (:1124-1135) | none; `name` | `{keys:[{name,id,key}]}`; `{name,id,key}` |
| `packages.repositories` (:1071) | none | `{repositories:[{address,name,key,id,origin,enabled}]}`; `origin` `official`, `device` or `user` |
| `packages.enableRepository`, `.removeRepository`, `.addRepository` (:1078-1092) | `address`, `enabled`; `address`; `address`, `key`, optional `name` | `{accepted:true}` |
| `packages.list`, `packages.job` (:1038-1049, :1094-1122) | `source`; `job` | `{job}`; `{job,state,error,repository,name,claimedName,rootKey,serial,packages,package,version,installed:{added,skipped,notes,code}}`, `state` `running`, `done` or `failed` |
| `packages.preinstalled` (:1063-1070) | none | `{state,release,error,job,packages}`; Settings' About reads `release` |

What the real engine did that the doc or the handler's reading does not say, or differs from the doc:

- **A new sample rate shows later than the answer to the `audio.set` that asked for it.** On the null device (the only one
  that could be tried) `{sampleRate:44100}` from 48000 answered `sampleRate` 48000, `audio.devices` and `session.status` asked at
  once and for the next seconds said 48000, and the engine's log said "audio now at 44100 Hz" later still, at the next
  `audio.set` (a buffer size's) the answer had 44100. Requests sent in quick succession saw rates that lagged by one change
  (a set to 48000 answered 44100, the previous request's). A buffer size's answer is right at once. The doc says "As
  `audio.devices`, after applying it" and "A change reaches `status` subscribers as `audioDevice`, `sampleRate` and
  `bufferSize`". The page shows the answer and lists again when the status changes, so it shows the new rate once the engine
  has it; the fake answers so (`pending_rate`), and the harness checks the row against the engine after the status. Whether a
  real device lags the same way could not be tried.
- An error for a choice not offered is `-32602` (an `invalid_argument` the handler does not catch as `runtime_error`), not
  `-32005`: the null device says `--audio null fixes the audio device: null` for any output or input, and `999 is not a buffer
  size null offers (64, 128, 256, 512)`. `-32005` is for a device that does not open (the doc's `Broken did not open: ...`).
- `audio.set {output:"null"}` (the device already open) makes `source` `user`: the choice is kept in the data folder's `audio.json`.
- With `--audio null` (the harness) the null device is `fixed: true` and lists one output, rates 48000, 44100, 88200 and 96000 and
  sizes 64 to 512, no inputs; its rate and size can still be chosen.
- `controllers.inputs` lists only connected inputs; with no MIDI device (`--audio null` has none) it is `{inputs:[]}`.
  `controllers.choose` and `.ignore` of a name not connected are accepted and kept (`{inputs:[]}`); an unknown profile is `-32602`
  "No controller profile is named nonesuch"; neither or both of `profiles` and `automatic` is `-32602` "Give the profiles, or
  automatic: true".
- `keys.make` refuses a name with `-32602` "a key's name is letters, digits, '.', '-' and '_', at most 64, not starting with '.'" or
  "there is a key named X already", and `{}` "Expected a string".
- `packages.list` while another listing runs is **`-32007`** "a package job is running; wait for it to finish" with
  `data.reason` `busy` (a `logic_error`), not the `-32009` of a long request: the reference shows it as "Not read: ..." and so does
  the Rust page. A listing that cannot reach its address ends `failed` with "not a usable repository: cannot fetch
  repository.json: cannot reach https://127.0.0.1:1/none/repository.json: Could not connect to the server." after a few seconds.
  An unknown job is `-32602` "no package job 99".
- A root key not trusted is a failed job whose `error` begins "not a repository this device trusts: its root key is ID; trust
  that key for repositories to use it" (repository.cpp:365) and which carries `rootKey` and `claimedName`; the ID is the one
  `signing::keyId` makes (the first 16 hex digits of the SHA-256 of the 32 bytes of the key), which the shell computes itself
  for the question (it was checked against the real engine's own IDs: key 6a7eceba...0841 is 6a2dd1acf4d4e23c, and a key
  made by `keys.make` 30fa7828...1ed2 is 89074b634c0de731).
- `packages.enableRepository` of an unknown address is `-32602` "no repository X on this device"; `packages.removeRepository` of the
  official one is `-32602` "the official repository can be turned off but not removed"; `packages.addRepository` with a key that is
  not 64 lowercase hex digits is `-32602` "a repository's root key is 64 lowercase hex digits".
- Not asked of the real engine, so the fake's wording for them is the handler's reading or invented, and said so here: an output or
  input device not offered on an engine that does not fix its device ("X is not an output device"), a rate not offered (modeled on the
  buffer size's), and the whole trust path of a repository (no repository server can be reached from the harness).

## Where it stands

55 rows: S 7, A 7, T 4, D 11, C 8, R 9, K 4, B 4, St 1, plus the new page P's 5 rows (P1 to P5); first cut 36 (S, A except A6, T, D, C), second cut 19 (A6, R, K, B, St);
by kind 44 universal, 11 desktop-OS (the Audio page) and none hardware-specific; plus 8 rows of N, all n/a. Later: B5 (2026-11-26), hardware-specific (the FANTOM's Roland's system next time); B6 (2026-12-22), universal (factory reset).

2026-11-16: all 54 are built and ticked, against a fake engine that answers as the real handlers do, and the real-engine harness
(`real_engine/settings.rs`, ignored by default, run only against an engine built in the worktree with its own folders and
`--audio null`) has run every page twice, once with the keyboard's profile and once with a computer's, with no finding of the
Rust side. The first cut and the second were built together, in one commit, because the pages share the frame; the
checklist is the record of which rows are which. Home's Settings tile still hands the display to the JUCE app: the owner's rule is
that the tile flips when the whole app is judged working on the device.

What the real engine could not show, said here and not hidden: with `--audio null` the audio device is fixed, so choosing an
output or input device was exercised only against the fake (and its refusal against the null device's own words); no MIDI input
exists, so a port's rows and menus were exercised only against the fake (the harness checked the empty page and the
engine's refusals); no repository server can be reached, so the trust question, the add and the removal of a key that does not
verify were exercised only against the fake (the harness checked that an unreachable address is "Not read: ..." and that nothing
is kept); and what a real audio device does with a sample rate (the null device's answer lags, see above) was not seen. The
shell's `kms` build, the CMake change that gives About its release and commit, and a run on the keyboard were not done.

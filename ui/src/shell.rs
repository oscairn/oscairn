// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell: one connection to the engine, the top bar it feeds, and the screens. Runs on the
//! UI thread; the client's events reach it through the event loop.
//!
//! What it asks the engine and when: on connecting, `subscribe` to `status`,
//! `graph.changed`, `controllers` and `record`, `memory.shell` (its own memory; the rest of the session's setup is the
//! engine's, docs/rust-ui.md "Session setup"), `performance.reopen` (the Performance last open, asked at its
//! start), `performance.info` and `graph.get`; the first `status` of a connection asks `record.takes`. A `status` (at most 4 a second) that says what the
//! last said (its load as a whole percent, the figure the bar shows, is compared, not the fraction) costs nothing:
//! no request, no screen asked, no frame. One that changed moves the meters at most twice a second and then asks
//! `memory.state` and `transport.get`; each `graph.changed` asks `performance.info` and `graph.get` again; a `record`
//! notification (a take's state changed, at most 10 a second, none at rest) is the top bar's recording mark. Nothing else wakes it at rest.
//! While Play is shown it also subscribes to `controls.changed` and asks `parts.meters` every
//! 100 ms (one at a time); leaving Play ends both.

use crate::client::{Client, Error, Event, BUSY};
use crate::home::{self, Home};
use crate::nav::{self, Action};
use crate::chain;
use crate::controls;
use crate::keyboard;
use crate::lamps;
use crate::library;
use crate::recorder;
use crate::settings_app;
use crate::menu;
use crate::panel;
use crate::notice;
use crate::mixer;
use crate::params;
use crate::part;
use crate::parts;
use crate::piano;
use crate::sounds;
use crate::play;
use crate::routing;
use crate::profile::Profile;
use crate::scene;
use crate::setlist;
use crate::topbar::{self, Level, Meter, MeterSettings};
use crate::{Bar, BarAction, GridState, HomeState, ControlsState, KeyboardState, MenuState, MixerState, RoutingState, PartState, PartsState, PianoState, PlayState, SetlistState, Shell, TileData};
use serde_json::{json, Value};
use slint::{ComponentHandle, Model, SharedString, VecModel};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod apps_glue;
mod edit_glue;
pub mod home_glue;
mod launcher_glue;
mod own_glue;
mod library_glue;
mod quick_glue;
mod recorder_glue;
mod settings_glue;
mod switcher_glue;
mod tempo_glue;
mod wait_glue;

pub use settings_glue::theme_followed;
#[cfg(test)]
pub use settings_glue::{settings_files_dir, settings_folders};

/// What each request is for, so its answer goes where it belongs.
pub enum Request {
    Subscribe,
    /// memory.shell: this UI's own memory, which the engine reserves for it.
    Shell,
    /// apps.front: the app now in front, so the engine knows which was used last.
    Front,
    Reopen,
    /// performance.info, asked by Reload fresh: are there unsaved edits to ask about.
    ReloadCheck,
    /// performance.info, asked by a numbered button away from the Setlist and Play: are there unsaved edits it would lose.
    RecallCheck(usize),
    /// performance.reload: the open Performance rebuilt from its saved files.
    Reload,
    Info,
    Graph,
    Transport,
    /// The tempo popup's: transport.set (true), or transport.get as it opens (false).
    Tempo(bool),
    /// The control popup's one parameter (issue #929).
    Popup(PopupAsk),
    Memory,
    /// memory.lock, memory.unlock or memory.letGo from the app switcher: the apps it closes.
    Switcher(Vec<String>),
    /// record.get: whether a take is recording and for how long, and how many seconds Capture keeps.
    Record,
    /// record.start or record.stop from the top bar's Record and Capture: the answer says whether it was done.
    RecordDo(&'static str),
    /// Something done from quick settings: only a refusal is said.
    Quick,
    /// What undo and redo would now do: edit.undo or edit.redo, pressed (true), or edit.history, read (false).
    History(bool),
    /// library.save, from the top bar.
    Save,
    /// performance.info, asked when the window is closed: are there unsaved changes to ask about.
    Quit,
    /// library.query's total of Performances (false) or Sounds (true), for Home's Library line.
    Library(bool),
    /// controllers.view: whether lists are on screen, so the panel's navigate controls navigate.
    View,
    /// session.status, asked as the playing keyboard opens.
    Keys,
    /// notes.send from the playing keyboard: nothing to read in the answer.
    Notes,
    /// panel.lamps, from `light`.
    Lamps,
    /// window.show from Part Edit (#1020): surface any refusal on the visible bar notice.
    ShowWindow,
    Setlist(setlist::Request),
    Play(play::Request),
    Part(part::Request),
    Parts(parts::Request),
    Mixer(mixer::Request),
    Controls(controls::Request),
    Routing(routing::Request),
    Chain(chain::Request),
    Sounds(sounds::Request),
    Params(params::Request),
    Scene(scene::Request),
    Panel(panel::Request),
    LibraryApp(library::Request),
    SettingsApp(settings_app::Call),
    RecorderApp(recorder::Call),
}

/// What the control popup asks of the one parameter its control sets: the node's params.list (at its parameterRevision),
/// the value (params.get), the value's text (params.text).
pub enum PopupAsk {
    List(u64, u64),
    Value(u64, u32),
    Text(u64, u32),
}

/// A parameter's id, minimum, maximum and whether it is stepped, as the control popup keeps them.
type PopupRange = (u32, f64, f64, bool);

impl Request {
    /// The engine taking long over it is shown: the musician waits on it.
    fn waited_on(&self) -> bool {
        match self {
            Request::Reopen | Request::Reload => true,
            // A plugin loaded with its samples.
            Request::Chain(r) => r.waited(),
            Request::Routing(routing::Request::Add | routing::Request::SpliceAdd) => true,
            Request::Setlist(r) => setlist::Screen::waits(r),
            Request::LibraryApp(r) => library::Screen::waits(r),
            Request::SettingsApp(c) => settings_app::Screen::waits(c),
            _ => false,
        }
    }
}

pub const METER_INTERVAL: Duration = Duration::from_millis(500);

/// How long the screens' meters keep being asked after the last signal: a tail dies away in less (they hold and fall),
/// and after it the polling stops until something that may make a sound wakes it (`wake_meters`).
const QUIET_AFTER: Duration = Duration::from_secs(2);

/// What the top bar shows now, so only a change reaches the window.
#[derive(Clone, Default, PartialEq)]
struct Shown {
    performance: String,
    scene: String,
    tempo: String,
    cpu: Meter,
    ram: Meter,
    recording: Option<topbar::Recording>,
    audio_device: String,
    /// The audio engine's rate, which Home's Settings tile's line states plainly.
    sample_rate: u64,
    performances: Option<u64>,
    sounds: Option<u64>,
    /// The plugin packages installed, which Home's Library line counts.
    plugins: usize,
    /// The open Performance has unsaved edits (`performance.info` `unsaved`): the edited mark on Play's title (#531).
    edited: bool,
}

/// The screen shown under the top bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Home = 0,
    Setlist = 1,
    /// The Performance's scenes, parts and meters (play.rs).
    Play = 3,
    /// A part's insert chain (chain.rs), opened from the PART page.
    Chain = 5,
    /// The sound chooser (sounds.rs), opened from the PART page.
    Sounds = 6,
    /// A plugin's parameter pages (params.rs), opened from the chain or Part Edit.
    Params = 7,
    /// The playing scene's setup (scene.rs), opened from Play's bar.
    Scene = 8,
    /// The parts and buses of the Performance (parts.rs), opened from Play's Edit.
    Parts = 9,
    /// Every part and bus side by side (mixer.rs), opened from the Parts list.
    Mixer = 10,
    /// The controls and their targets (controls.rs), opened from the Parts list.
    Controls = 11,
    /// The real graph and its wires (routing.rs), opened from the Parts list.
    Routing = 12,
    /// The Library app (library/), opened from Home.
    Library = 13,
    /// The Settings app (settings_app.rs), opened from Home.
    Settings = 14,
    /// Every control of the device, defaults and custom (panel.rs), opened from the Parts list.
    Panel = 15,
    /// The Recorder app (recorder.rs), opened from Home.
    Recorder = 16,
}

/// The screens of a DAW's editor (#954): no Home, Setlist, Recorder or Settings, which are the standalone app's.
fn embedded_screen(screen: Screen) -> bool {
    !matches!(screen, Screen::Home | Screen::Setlist | Screen::Recorder | Screen::Settings)
}

pub struct App {
    /// The window this app is: 0 the main one (Home's in multi-window mode), then each app's (windows.rs).
    id: usize,
    ui: slint::Weak<Shell>,
    client: Arc<Client<Request>>,
    /// The engine's socket, and the way to the UI thread, for the apps' host (apps_glue.rs).
    socket: PathBuf,
    post: apps_glue::Post,
    /// The apps installed from packages, for Home (home_glue.rs).
    installed: home_glue::Installed,
    /// The app that describes Home's cards (launcher_glue.rs).
    launcher: launcher_glue::Launcher,
    /// The host of apps that run as programs of their own, made when one is first asked for; dropped, it stops them.
    #[cfg(unix)]
    apps_host: Option<crate::apps::host::Host>,
    /// The plugin page's own screen while it runs (own_glue.rs), and how many were asked for.
    own: Option<own_glue::Own>,
    own_asked: u64,
    device_memory: u64,
    shown: Shown,
    /// What the bar of the screen's knobs says now (issue #473), as last set: only a change is written.
    knobs: Rc<slint::VecModel<SharedString>>,
    last_meters: Option<Instant>,
    /// A new connection whose engine has not yet said whether it takes the screen for lists.
    view_unknown: bool,
    /// The app last told to the engine as in front (apps.front).
    front: Option<&'static str>,
    /// The last status that was acted on, by what the bar and the screens read of it: an identical one costs nothing.
    last_status: Option<Value>,
    /// A changed status whose meters wait for the next METER_INTERVAL.
    pending_status: Option<Value>,
    /// The last status without its load: what changed in it besides the figure the bar shows.
    last_other: Option<Value>,
    /// RAM and the tempo are asked again at the next meters: the status said something besides its load.
    state_stale: bool,
    /// Since when the meters of the screen have answered nothing but silence, and whether their polling is stopped.
    quiet_since: Option<Instant>,
    meters_asleep: bool,
    meter_every: Duration,
    /// How many seconds the retroactive buffer keeps (record.get's `retro`): Capture is off when none.
    retro: f64,
    /// The transport is playing (the `transport` topic): the meters are asked while it does.
    playing: bool,
    /// The transport follows a MIDI clock.
    midi_clock: bool,
    /// Quick settings (quick_glue.rs): what each choice of its menu does while it is open, and the touch lock,
    /// which lasts until it is ended or the UI is.
    quick: Vec<quick_glue::Quick>,
    /// True when Screen::Play's open menu is the Master strip Output Mode picker (#1013) rather than Play view.
    play_output_menu: bool,
    locked: bool,
    /// The plugins that failed and that the Parts list has not been opened for, by node and name: the banner's.
    failed: Vec<(u64, String)>,
    /// What tells this device the time, and the timer to the next minute.
    clock_source: crate::profile::Clock,
    clock: slint::Timer,
    /// An ask for what undo names was dropped while one was out: asked again when it answers.
    history_again: bool,
    flush: slint::Timer,
    /// performance.info, graph.get or edit.history refused while the engine was busy: asked again at the next meters, or once
    /// the engine says it is over.
    stale: bool,
    /// Other reads and this UI's setup refused as busy (#920): asked again once the engine says it is over (`busy_over`).
    refused: Vec<Request>,
    watchdog: slint::Timer,
    /// What the player waits on, and what is wrong (wait_glue.rs).
    wait: wait_glue::Wait,
    screen: Screen,
    /// The device's compositor, when this UI is its client.
    #[cfg(unix)]
    compositor: crate::compositor::Compositor,
    home: Home,
    tiles: Rc<VecModel<TileData>>,
    /// The panel's navigation totals as last read.
    totals: nav::Totals,
    /// The panel's button lamps the screen shown keeps lit (`light`).
    lamps: lamps::Lamps,
    setlist: setlist::Screen,
    play: play::Screen,
    part: part::Screen,
    /// Part Edit's chain column (#531), beside the Part screen and a plugin's page.
    edit: crate::edit::Column,
    parts: parts::Screen,
    mixer: mixer::Screen,
    controls: controls::Screen,
    routing: routing::Screen,
    /// A menu over the screen that asked for it (menu.rs).
    menu: Option<(Screen, menu::Menu)>,
    /// The app switcher, open over the screen (switcher.rs), and the busy app its question is about.
    switcher: Option<crate::switcher::Switcher>,
    closing: Option<String>,
    /// The Performance app's screen as it was left for another app, while the same Performance is open: the switcher goes back to it.
    left: Option<Screen>,
    chain: chain::Screen,
    sounds: sounds::Screen,
    params: params::Screen,
    scene: scene::Screen,
    panel: panel::Screen,
    library: library::Screen,
    settings: settings_app::Screen,
    recorder: recorder::Screen,
    /// A question over the screen that asked it (notice.rs).
    question: Option<(Screen, notice::Notice)>,
    /// The install modal is open (#986): the active step it last followed, the first row the dial left it on.
    install_view: Option<(usize, i32)>,
    /// The question up is "Reload fresh?".
    reload_asking: bool,
    /// The screen that opened the Library for one thing, which its Back goes to.
    library_from: Option<Screen>,
    /// Apps that open only if the next song is let go: the ID, the name and the engine's reason; and whether the question up is the first's.
    app_offers: std::collections::VecDeque<(String, String, String)>,
    app_offer_asking: bool,
    /// Tests: the memory memory.shell says instead of this process's (a test binary holds every test's windows: far more than a shell).
    memory_override: Option<u64>,
    /// Whether the plugin scanner has been started (the first time the chain is opened).
    scan_started: bool,
    /// The on-screen keyboard, open for the screen that asked for text.
    keyboard: Option<(Screen, keyboard::Keyboard)>,
    /// The on-screen playing keyboard (piano.rs): a drawer over the foot of whatever screen opened it, or in its window.
    piano: Option<piano::Piano>,
    /// The profile offers the playing keyboard (`onScreenKeyboard`): the top bar's keys icon shows (#992).
    screen_keys: bool,
    /// The desktop's keyboard window (#992), made the first time it opens and kept hidden after, with its theme's timer;
    /// whether the open keyboard is in it rather than a drawer over the screen.
    piano_window: Option<(Shell, slint::Timer)>,
    piano_popped: bool,
    /// Ends a note the playing keyboard's cursor started.
    piano_tap: slint::Timer,
    /// The graph as last read, for the playing keyboard's bands.
    last_graph: Value,
    /// The control popup (issue #513): whether it is on (the Settings' "Control popup", on by default), the
    /// first `controls.changed` after subscribing (it carries every control and must not pop up), and the timer
    /// that hides the popup 1.5 s after the last move (the issue's number).
    popup_on: bool,
    popup_first: bool,
    popup: slint::Timer,
    popup_id: u64,                    // the control it shows
    popup_waits: Option<(u64, f64)>,  // the control the knob moved last plays but has not picked up, and where the knob is (0 to 1)
    popup_touches: Option<u64>,       // the engine's count of moves when last heard (None: not since connecting)
    /// A popup control's one parameter target (issue #929): it shows that parameter's text, asked once at a time, again
    /// when the control moved meanwhile; each node's parameters (min, max, stepped) at its parameterRevision.
    popup_param: Option<(u64, u32)>,
    popup_again: bool,
    popup_ranges: std::collections::HashMap<u64, (u64, Vec<PopupRange>)>,
    /// Octave/transpose (#982): the last known shifts, for change detection (popup) and the bar pill.
    octave_shift: i64,
    transpose_shift: i64,
    /// Whether `controls.changed` is subscribed now.
    subscribed_controls: bool,
    /// Play's controls panel has params.changed subscribed.
    play_params: bool,
    /// The profile's textEntry is onScreen: the keyboard shows its keys.
    text_on_screen: bool,
    /// Repeats Del, Left and Right while one is held.
    repeat: slint::Timer,
    /// Where Play was opened from, which Cancel goes back to.
    play_from: Screen,
    /// Where the Part screen was opened from (Play or the Parts list), which Back returns to.
    part_from: Screen,
    /// Where a plugin's page was opened from (the chain, or Part Edit), which Back returns to.
    params_from: Screen,
    /// Where the Scene screen was opened from (Play, or the chain at a plugin's scene controls), which Back returns to.
    scene_from: Screen,
    /// Asks for the meters while Play is shown, and only then.
    meters: slint::Timer,
    /// Runs while a range's end is learned (params.rs): which keys are held is asked.
    learning: slint::Timer,
    /// The open Performance's library ID (performance.info), which the setlist's slot playing is compared with.
    performance_id: String,
    performance_name: String,
    /// What undo and redo would do (edit.history), named on the top bar's buttons.
    history: topbar::History,
    /// The top bar's actions as shown, and the stop the cursor is on (the Performance's name is
    /// stop 0 when shown, then each action): None while the screen has the cursor.
    bar_list: Vec<topbar::Act>,
    /// The tempo popup (tempo.rs), while it is open.
    tempo: Option<crate::tempo::Popup>,
    /// Whether lists are shown as the engine was last told, or as it was on connecting (`show_view`); None: not connected.
    view_lists: Option<bool>,
    /// The title of the sub window that takes the whole screen, as the bar has it (`show_sub`); None: none does.
    sub_shown: Option<String>,
    /// The title's options as last set on the bar.
    shown_path: Vec<String>,
    bar_at: Option<usize>,
    /// The top bar's shortcuts (#942), app ids in order: the user's `top-bar.json`.
    shortcuts: Vec<&'static str>,
    /// The bar is too narrow for its actions and shows one "More", a menu of them (`Bar.more`).
    bar_more: bool,
    /// The menu open is the bar's "More": a choice is an action of `bar_list`.
    bar_menu: bool,
    /// The "+ Add" menu of Part Edit is open: what each of its choices adds.
    edit_adds: Vec<crate::edit::Add>,
    /// A plugin "+ Add" chose is being inserted: its node is chosen when the graph has it.
    edit_adding: bool,
    /// The plugins "+ Add" or Routing "+ Plugin" added, the latest first (shortcut: this session only, not kept across restarts).
    recent_plugins: Vec<String>,
    /// What the universal plugin picker (#1010) will do with the chosen plugin.
    plugin_pick_for: Option<library_glue::PluginPickTarget>,
    bar_rows: Rc<VecModel<BarAction>>,
    /// Clears what the last action said.
    notice: slint::Timer,
    /// The text keyboard is open for Save (true: Save As New).
    saving: Option<bool>,
    /// The window was closed (or the desktop app is quitting): where the question about unsaved changes is.
    quit: Quit,
    /// A DAW plugin's editor: one Performance, no Home, Setlist, Recorder, App Switcher or device settings.
    embedded: bool,
    /// The Oscairn-shell standalone (RFC 0048 step 11): embedded, with Settings' Audio and MIDI pages.
    standalone: bool,
    /// The standalone has not yet opened its plugin's own page: the first graph with an instrument opens it.
    open_plugin: bool,
}

/// The window closed: the Performance read, "Save changes before quitting?" asked if it has some, and its save, before the UI ends.
#[derive(Clone, Copy, PartialEq)]
enum Quit {
    Idle,
    Reading,
    Asking,
    Saving,
    Done,
}

/// The windows' apps: 0 is the main window's, then each app window's (windows.rs); each a client of the engine of its own.
const WINDOWS: usize = crate::windows::COUNT;

#[cfg(feature = "widgets")]
thread_local! {
    /// The widgets' idle tick (`App::widget_tick`).
    static WIDGET_TICK: slint::Timer = slint::Timer::default();
}

thread_local! {
    static APPS: [RefCell<Option<App>>; WINDOWS] = const { [const { RefCell::new(None) }; WINDOWS] };
    /// The app now running (what `with_app` set), for what it starts to run later: a timer, a thread's answer.
    static CURRENT: Cell<usize> = const { Cell::new(0) };
}

/// The measurement probe (`widget-probe` builds only, never a product's; #734): Part Edit on the first part whose chain
/// holds plugin `plugin`, its page in the pane, as choosing its tile in the column does; then its page `page` (from 0)
/// once the page knows its pages. The node, once Part Edit is open on it.
#[cfg(any(test, feature = "widget-probe"))]
pub fn probe_edit(plugin: &str, page: Option<i32>) -> Option<u64> {
    let mut opened = None;
    with_app(0, |a| {
        let holds = |node: u64| a.last_graph["nodes"].as_array().into_iter().flatten().any(|n| n["id"].as_u64() == Some(node) && n["plugin"]["id"].as_str() == Some(plugin));
        if a.screen == Screen::Params && a.edit.chosen().is_some_and(|t| t.node != 0 && holds(t.node)) {
            if let Some(page) = page {
                a.on_params(|p| p.show_page(page));
            }
            opened = a.edit.chosen().map(|t| t.node);
            return;
        }
        let parts: Vec<u32> = a.last_graph["parts"].as_array().into_iter().flatten().filter_map(|p| p["id"].as_u64()).map(|i| i as u32).collect();
        let Some(tile) = parts.into_iter().find_map(|part| crate::edit::tiles(&a.last_graph, part).into_iter().find(|t| t.node != 0 && holds(t.node))) else { return };
        a.play_open_node(tile.node);
    });
    opened
}

/// Runs `f` on window `id`'s app, if it is made, and then shows the title of a window over the screen that takes all of it
/// (issue #356) and the bar of what the screen's knobs do (issue #473) as they now stand.
pub(crate) fn with_app(id: usize, f: impl FnOnce(&mut App)) {
    APPS.with(|a| {
        if let Some(app) = a[id].borrow_mut().as_mut() {
            let before = CURRENT.replace(id);
            f(app);
            app.own_sync();
            app.show_sub();
            app.show_view();
            app.show_knobs();
            CURRENT.set(before);
        }
    })
}

/// Runs `f` on the parameter page of window `id` for a touch on it, which the idle compile of a widget waits for as it
/// does for a key or a knob.
fn touched(id: usize, f: impl FnOnce(&mut params::Screen)) {
    #[cfg(feature = "widgets")]
    crate::widgets::input();
    with_app(id, |a| a.on_params(f));
}

/// The window whose app is running now.
pub(crate) fn me() -> usize {
    CURRENT.get()
}

/// A timer's callback for the app that starts the timer.
pub(crate) fn later(f: impl Fn(&mut App) + 'static) -> impl FnMut() {
    let id = me();
    move || with_app(id, &f)
}

/// Something for a UI thread to run.
pub(crate) type Job = Box<dyn FnOnce() + Send>;
type Post = Arc<dyn Fn(Job) + Send + Sync>;

thread_local! {
    /// The way to this UI thread where it is not the one of Slint's event loop: an editor's (embed.rs).
    static OWN_THREAD: RefCell<Option<Post>> = const { RefCell::new(None) };
}

/// This UI thread's jobs are run by what `post` hands them to, not by Slint's event loop.
#[cfg(feature = "embed")]
pub(crate) fn runs_by(post: impl Fn(Job) + Send + Sync + 'static) {
    OWN_THREAD.with(|o| *o.borrow_mut() = Some(Arc::new(post)));
}

/// The way for another thread to run something on this UI thread, asked for on it.
pub(crate) fn poster() -> impl Fn(Job) + Send {
    let own = OWN_THREAD.with(|o| o.borrow().clone());
    move |job| match &own {
        Some(post) => post(job),
        None => _ = slint::invoke_from_event_loop(job),
    }
}

/// The Performance app's screens, which carry the top bar's actions (undo, redo, save).
fn has_actions(screen: Screen) -> bool {
    matches!(screen, Screen::Play | Screen::Parts | Screen::Mixer | Screen::Controls | Screen::Routing | Screen::Chain | Screen::Sounds | Screen::Params | Screen::Scene | Screen::Panel)
}

/// The screens that follow levels and mutes moved live (controls.changed).
fn live(screen: Screen) -> bool {
    matches!(screen, Screen::Play | Screen::Params | Screen::Parts | Screen::Mixer | Screen::Controls)
}

/// Whether `controls.changed` is subscribed: while a live screen shows, or while the control popup is on (issue #513).
pub(crate) fn follows(screen: Screen, popup: bool) -> bool {
    live(screen) || popup
}

/// Whether a request is the meters of a screen (its answer says whether a signal is there).
fn is_meters(request: &Request) -> bool {
    matches!(request, Request::Play(play::Request::Meters) | Request::Parts(parts::Request::Meters) | Request::Mixer(mixer::Request::Meters) | Request::Routing(routing::Request::Meters))
}

/// Whether sending this may make a sound or move a meter: the meters are asked again for a while after it.
fn wakes_meters(method: &str) -> bool {
    method != "parts.meters" && ["notes.", "scenes.", "controls.", "parts.", "master.", "params.set", "edit.", "library.load", "performance.", "audition.", "record.start"].iter().any(|p| method.starts_with(p))
}

fn level(m: Meter) -> i32 {
    match m.level() {
        Level::Normal => 0,
        Level::High => 1,
        Level::Full => 2,
    }
}

/// The meters as the settings say, before anything is known.
pub fn show_settings(ui: &Shell, settings: MeterSettings) {
    let bar = ui.global::<Bar>();
    bar.set_cpu_bar(settings.cpu.bar());
    bar.set_cpu_percent(settings.cpu.percent());
    bar.set_ram_bar(settings.ram.bar());
    bar.set_ram_percent(settings.ram.percent());
}

/// Starts the shell of window `id` on `ui`, a client of the engine's socket at `socket`. `post` takes each of the
/// client's events, on its reader thread, to the UI thread, which hands it to `dispatch`.
pub fn start(id: usize, ui: &Shell, socket: PathBuf, profile: &Profile, post: impl Fn(Event<Request>) + Send + 'static) -> std::io::Result<()> {
    let post: apps_glue::Post = Arc::new(std::sync::Mutex::new(Box::new(post)));
    let to_ui = post.clone();
    let client = Client::start(socket.clone(), move |e| apps_glue::post(&to_ui, e))?;
    ui.set_engine("connecting".into());
    let home = Home::new(&profile.apps, ui.get_home_columns().max(1) as usize);
    let tiles = Rc::new(VecModel::<TileData>::default());
    ui.global::<HomeState>().set_tiles(tiles.clone().into());
    ui.global::<HomeState>().on_tapped(move |i| with_app(id, |a| a.tap(i)));
    ui.global::<HomeState>().on_card_tapped(move |n| {
        with_app(id, |a| {
            a.home.clear_cursor();
            a.show_home();
            a.card_act(n.max(0) as usize)
        })
    });
    ui.on_engine_tapped(move || with_app(id, |a| a.banner_tapped()));
    ui.global::<Bar>().on_quick_tapped(move || with_app(id, |a| a.quick_settings()));
    ui.global::<HomeState>().on_scrolled(move |first| with_app(id, |a| a.scroll_home(first)));
    // In an app's window Home is the window beside it, brought forward; the app window stays.
    ui.global::<Bar>().on_home(move || with_app(id, |a| if !a.touch_locked() { a.bar_home() }));
    ui.global::<Bar>().on_shortcut(move |i| {
        with_app(id, |a| {
            let app = a.bar_shortcuts().nth(i.max(0) as usize);
            if let Some(app) = app.filter(|_| !a.touch_locked()) {
                a.open_shortcut(app);
            }
        })
    });
    let bar_rows = Rc::new(VecModel::<BarAction>::default());
    ui.global::<Bar>().set_actions(bar_rows.clone().into());
    ui.global::<Bar>().on_action(move |i| with_app(id, |a| if !a.touch_locked() { a.bar_tap(i.max(0) as usize) }));
    ui.global::<Bar>().on_more_tapped(move || with_app(id, |a| if !a.touch_locked() { a.bar_tap(if a.bar_more { 0 } else { a.bar_visible() }) }));
    ui.global::<Bar>().on_more_changed(move || with_app(id, |a| a.show_bar()));
    ui.global::<Bar>().on_pill_tapped(move || with_app(id, |a| if !a.touch_locked() { a.bar_pill() }));
    ui.global::<Bar>().on_back_tapped(move || with_app(id, |a| a.bar_back()));
    // Panic works through the touch lock, as Back does: a stuck note is never kept by it.
    ui.global::<Bar>().on_panic(move || with_app(id, |a| a.panic()));
    ui.global::<Bar>().on_shift_pill_tapped(move || with_app(id, |a| if !a.touch_locked() { a.reset_shift() }));
    ui.global::<Bar>().on_apps_tapped(move || with_app(id, |a| if !a.touch_locked() { a.switch_apps() }));
    ui.global::<Bar>().on_keys_tapped(move || with_app(id, |a| if !a.touch_locked() { a.toggle_piano() }));
    ui.on_key(move |text| key_in(id, &text));
    ui.on_shortcut(move |text, shift| {
        let mut taken = false;
        with_app(id, |a| taken = a.shortcut(&text, shift));
        taken
    });
    ui.on_key_released(move |text| {
        with_app(id, |a| {
            let _ = a.on_piano(|p| p.typed(&text, false));
            match nav::from_key(&text) {
                Some(Action::Confirm(_)) => a.notice_release(),
                Some(Action::Cancel(_)) => a.own_back_up(false),
                _ => {}
            }
        })
    });
    let keys = ui.global::<PianoState>();
    keys.on_key_down(move |i, y| {
        with_app(id, |a| {
            let _ = a.on_piano(|p| p.touch(i.max(0) as usize, true, y as f64));
        })
    });
    keys.on_key_up(move |i| {
        with_app(id, |a| {
            let _ = a.on_piano(|p| p.touch(i.max(0) as usize, false, 0.));
        })
    });
    keys.on_control(move |i| with_app(id, |a| a.piano_control(i.max(0) as usize)));
    let lists = ui.global::<SetlistState>();
    lists.on_tapped_slot(move |i| with_app(id, |a| a.on_setlist(|s| s.tap_slot(i.max(0) as usize))));
    lists.on_tapped_stop(move |i| with_app(id, |a| a.on_setlist(|s| s.tap_stop(i.max(0) as usize))));
    lists.on_tapped_editor(move |i| with_app(id, |a| a.on_setlist(|s| s.tap_editor(i.max(0) as usize))));
    lists.on_reordered(move |row, to| with_app(id, |a| a.on_setlist(|s| s.reorder_slot(row.max(0) as usize, to as i64))));
    lists.on_resized(move || with_app(id, |a| a.on_setlist(setlist::Screen::shown)));
    lists.on_scrolled(move |offset| with_app(id, |a| a.on_setlist(|s| s.scroll_slots(offset.max(0) as usize))));
    let panel = ui.global::<crate::SetlistPanelState>();
    panel.on_tapped(move |i| with_app(id, |a| a.on_setlist(|s| s.tap_panel(i.max(0) as usize))));
    panel.on_scrolled(move |offset| with_app(id, |a| a.on_setlist(|s| s.scroll_panel(offset.max(0) as usize))));
    panel.on_closed(move || with_app(id, |a| a.on_setlist(setlist::Screen::close_panel)));
    panel.on_resized(move || with_app(id, |a| a.on_setlist(setlist::Screen::repaint)));
    let play = ui.global::<PlayState>();
    play.on_scene_tapped(move |i| with_app(id, |a| a.on_play(|p| p.tap_scene(i))));
    play.on_mute_tapped(move |i| with_app(id, |a| a.on_play(|p| p.tap_mute(i))));
    play.on_solo_tapped(move |i| with_app(id, |a| a.on_play(|p| p.tap_solo(i))));
    play.on_level(move |i, f| with_app(id, |a| a.on_play(|p| p.level(i, f))));
    play.on_held(move |i, down| with_app(id, |a| a.on_play(|p| p.hold(i, down))));
    play.on_cell_tapped(move |i| {
        with_app(id, |a| {
            let mut outcome = play::Outcome::Stay;
            a.on_play(|p| outcome = p.tap_cell(i));
            if outcome == play::Outcome::Label {
                a.ask_label();
            }
        })
    });
    play.on_panel_scrolled(move |to| with_app(id, |a| a.on_play(|p| p.scroll_cells(to))));
    play.on_step(move |by| with_app(id, |a| a.on_setlist(|s| s.step_by(by as i64))));
    play.on_resized(move || with_app(id, |a| a.on_play(play::Screen::shown)));
    play.on_hint_keys(move || with_app(id, |a| a.hint_tap(0)));
    play.on_hint_dismiss(move || with_app(id, |a| a.hint_tap(1)));
    play.on_knob_grab(move |t, _| with_app(id, |a| a.on_play(|p| p.knob_grab(t))));
    play.on_knob_drag(move |t, _, n| with_app(id, |a| a.on_play(|p| p.knob_drag(t, n))));
    play.on_knob_release(move |_| with_app(id, |a| a.on_play(|p| p.knob_release())));
    play.on_knob_tap(move |t, _| with_app(id, |a| a.on_play(|p| p.knob_tap(t))));
    play.on_knob_resized(move || with_app(id, |a| a.on_play(play::Screen::shown)));
    play.on_knob_button(move |i| with_app(id, |a| a.on_play(|p| p.knob_button(i))));
    play.on_learn_reset(move || with_app(id, |a| a.on_play(|p| p.learn_button(crate::row::Stop::Default))));
    play.on_learn_done(move || with_app(id, |a| a.on_play(|p| p.learn_button(crate::row::Stop::Done))));
    play.on_part_tapped(move |i| {
        with_app(id, |a| {
            let open_output = i < 0 && a.play.can_open_output_mode_menu();
            let mut part_id = None;
            a.on_play(|p| part_id = p.tap_open(i));
            if let Some(part_id) = part_id {
                a.open_part(part_id);
            } else if open_output {
                let items = a.play.output_mode_items();
                a.open_menu(Screen::Play, "Output mode", items);
                a.play_output_menu = true;
            }
        })
    });
    let column = ui.global::<crate::EditState>();
    column.on_tapped_at(move |row, x| with_app(id, |a| a.edit_tap_at(row, x)));
    column.on_scrolled(move |offset| with_app(id, |a| a.edit_scroll_to(offset)));
    column.on_resized(move || with_app(id, |a| a.edit_shown()));
    let part = ui.global::<PartState>();
    part.on_tapped(move |i| with_app(id, |a| a.list_tap(i)));
    part.on_scrolled(move |first| with_app(id, |a| a.list_scroll_to(first)));
    part.on_step(move |i, by| with_app(id, |a| a.list_step(i, by)));
    part.on_info_scroll(move |by| with_app(id, |a| a.list_scroll(by)));
    part.on_resized(move || with_app(id, |a| a.refit()));
    let list = ui.global::<PartsState>();
    list.on_open(move |i| with_app(id, |a| a.parts_act(|p| p.tap_open(i))));
    list.on_mute(move |i| with_app(id, |a| a.on_parts(|p| p.tap_mute(i))));
    list.on_level(move |i, f| with_app(id, |a| a.on_parts(|p| p.level(i, f))));
    list.on_send(move |i, k, f| with_app(id, |a| a.on_parts(|p| p.send(i, k, f))));
    list.on_held(move |i, cell, down| with_app(id, |a| a.on_parts(|p| p.hold(i, cell, down))));
    list.on_tool(move |i| with_app(id, |a| a.parts_act(|p| p.tap_tool(i))));
    list.on_scrolled(move |first| with_app(id, |a| a.on_parts(|p| p.scroll_to(first))));
    list.on_resized(move || with_app(id, |a| a.on_parts(parts::Screen::shown)));
    let mix = ui.global::<MixerState>();
    mix.on_level(move |i, f| with_app(id, |a| a.on_mixer(|m| m.level(i, f))));
    mix.on_pan(move |i, f| with_app(id, |a| a.on_mixer(|m| m.pan(i, f))));
    mix.on_send(move |i, j, f| with_app(id, |a| a.on_mixer(|m| m.send(i, j, f))));
    mix.on_mute(move |i| with_app(id, |a| a.on_mixer(|m| m.tap_mute(i))));
    mix.on_solo(move |i| with_app(id, |a| a.on_mixer(|m| m.tap_solo(i))));
    mix.on_held(move |i, control, down| with_app(id, |a| a.on_mixer(|m| m.hold(i, control, down))));
    mix.on_resized(move || with_app(id, |a| a.on_mixer(mixer::Screen::shown)));
    let ctl = ui.global::<ControlsState>();
    ctl.on_level(move |i, f| with_app(id, |a| a.on_controls(|c| c.level(i, f))));
    ctl.on_range(move |i, end, f| with_app(id, |a| a.on_controls(|c| c.range(i, end, f))));
    ctl.on_held(move |i, cell, down| with_app(id, |a| a.on_controls(|c| c.hold(i, cell, down))));
    ctl.on_press(move |i, cell| with_app(id, |a| a.controls_act(|c| c.tap(i, cell))));
    ctl.on_table_press(move |i, col| with_app(id, |a| a.on_controls(|c| c.tap_table(i, col))));
    ctl.on_tool(move |i| with_app(id, |a| a.controls_act(|c| c.tap_tool(i))));
    ctl.on_turn_columns(move |by| with_app(id, |a| a.on_controls(|c| c.turn_columns(by))));
    ctl.on_scrolled(move |offset| with_app(id, |a| a.on_controls(|c| c.scroll_to(offset))));
    ctl.on_resized(move || with_app(id, |a| a.on_controls(controls::Screen::resized)));
    let rt = ui.global::<RoutingState>();
    rt.on_tapped(move |kind, i| with_app(id, |a| a.routing_act(|r| r.tap(kind, i))));
    rt.on_canvas_tapped(move |x, y| with_app(id, |a| a.on_routing(|r| r.canvas_tapped(x, y))));
    rt.on_port_down(move |i, x, y| with_app(id, |a| a.on_routing(|r| r.port_down(i, x, y))));
    rt.on_port_move(move |i, x, y| with_app(id, |a| a.on_routing(|r| r.port_move(i, x, y))));
    rt.on_port_up(move |i, x, y| with_app(id, |a| a.on_routing(|r| r.port_up(i, x, y))));
    rt.on_port_cancel(move || with_app(id, |a| a.on_routing(routing::Screen::port_cancel)));
    rt.on_chevron(move |kind, i| with_app(id, |a| a.on_routing(|r| r.tap_chevron(kind, i))));
    rt.on_panel_press(move |row, cell| with_app(id, |a| a.routing_act(|r| r.tap_cell(row, cell))));
    rt.on_panel_moved(move |row, cell, f| with_app(id, |a| a.on_routing(|r| r.level(row, cell, f))));
    rt.on_panel_held(move |row, cell, down| with_app(id, |a| a.on_routing(|r| r.hold(row, cell, down))));
    rt.on_turn_panel(move |by| with_app(id, |a| a.on_routing(|r| r.turn_panel(by))));
    rt.on_zoom_press(move |i| with_app(id, |a| a.on_routing(|r| r.zoom_press(i))));
    rt.on_resized(move || with_app(id, |a| a.on_routing(routing::Screen::shown)));
    let menu = ui.global::<MenuState>();
    menu.on_tapped(move |i| with_app(id, |a| a.menu_tap(i)));
    menu.on_back(move || with_app(id, |a| a.menu_back()));
    menu.on_close(move || with_app(id, |a| a.close_menu()));
    menu.on_turn(move |by| with_app(id, |a| a.menu_turn(by)));
    menu.on_scrolled(move |first| with_app(id, |a| a.menu_scroll_to(first)));
    menu.on_resized(move || with_app(id, |a| a.menu_shown()));
    let tempo = ui.global::<crate::TempoState>();
    tempo.on_pressed(move |row| with_app(id, |a| a.tempo_press(row)));
    tempo.on_step(move |row, by| with_app(id, |a| a.on_tempo(|t| t.step(row.max(0) as usize, i64::from(by)))));
    tempo.on_close(move || with_app(id, |a| a.close_tempo()));
    ui.global::<Bar>().on_tempo_tapped(move || with_app(id, |a| if !a.touch_locked() { a.open_tempo() }));
    let apps = ui.global::<crate::SwitcherState>();
    apps.on_tapped(move |row, stop| with_app(id, |a| a.switcher_tap(row, stop)));
    apps.on_close(move || with_app(id, |a| a.close_switcher()));
    apps.on_clear(move || with_app(id, |a| a.switcher_clear()));
    apps.on_scrolled(move |offset| {
        with_app(id, |a| {
            if let Some(s) = a.switcher.as_mut() {
                s.scroll_to(offset);
            }
        })
    });
    apps.on_resized(move || {
        with_app(id, |a| {
            if let Some(s) = a.switcher.as_mut() {
                s.show();
            }
        })
    });
    ui.global::<crate::LibraryState>().on_show_page(move |i| with_app(id, |a| a.on_library(|l| l.tap_page(i.max(0) as usize))));
    ui.global::<crate::LibraryState>().on_search_tapped(move || with_app(id, |a| a.library_act(|l| l.ask_search())));
    ui.global::<crate::LibraryState>().on_closed(move || with_app(id, |a| a.go_back()));
    ui.global::<crate::LibraryState>().on_olib_pressed(move || with_app(id, |a| a.on_library(|l| l.olib())));
    ui.global::<crate::PartState>().on_action_pressed(move || with_app(id, |a| a.on_library(|l| l.panel_action())));
    ui.global::<crate::LibraryState>().on_info_toggled(move || with_app(id, |a| a.on_library(|l| l.toggle_info())));
    ui.global::<crate::LibraryState>().on_view_toggled(move || with_app(id, |a| a.on_library(|l| l.toggle_bubbles())));
    ui.global::<crate::LibraryState>().on_compact_toggled(move || with_app(id, |a| a.on_library(|l| l.toggle_compact())));
    ui.global::<crate::LibraryState>().on_search_cleared(move || with_app(id, |a| a.on_library(|l| l.clear_search())));
    ui.global::<crate::LibraryState>().on_side_tapped_at(move |x, y| with_app(id, |a| a.on_library(|l| l.side_tap(x, y))));
    ui.global::<crate::LibraryState>().on_side_scrolled(move |first| with_app(id, |a| a.on_library(|l| l.side_scroll_to(first))));
    ui.global::<crate::LibraryState>().on_side_resized(move || with_app(id, |a| a.on_library(|l| l.show())));
    ui.global::<crate::SettingsState>().on_show_page(move |i| with_app(id, |a| a.on_settings(|s| s.tap_page(i.max(0) as usize))));
    ui.global::<crate::InstallState>().on_cancel(move || with_app(id, |a| a.on_library(|l| l.cancel_install())));
    let pre = ui.global::<crate::PreinstallState>();
    let tap = move |what: library::PreinstallTap| with_app(id, |a| if !a.touch_locked() { a.library_act(|l| l.preinstall_tap(what)) });
    pre.on_destination_chosen(move |own| tap(library::PreinstallTap::Own(own)));
    pre.on_row_tapped(move |k| tap(library::PreinstallTap::Row(k.max(0) as usize)));
    pre.on_cancel(move || tap(library::PreinstallTap::Cancel));
    pre.on_install(move || tap(library::PreinstallTap::Install));
    let notice = ui.global::<crate::NoticeState>();
    notice.on_tapped(move |i| with_app(id, |a| a.notice_tap(i.max(0) as usize)));
    notice.on_pressed(move || with_app(id, |a| a.notice_press()));
    notice.on_released(move || with_app(id, |a| a.notice_release()));
    notice.on_close(move || with_app(id, |a| a.notice_act(Action::Cancel(None))));
    notice.on_scrolled(move |first| with_app(id, |a| a.notice_scroll_to(first)));
    notice.on_resized(move || with_app(id, |a| a.notice_reshown()));
    // A tap outside the control popup's card hides it at once (issue #513); the 1.5 s timer still runs.
    ui.global::<crate::ControlPopupState>().on_dismiss(move || with_app(id, |a| a.hide_popup()));
    let grid = ui.global::<GridState>();
    grid.on_grab(move |t, part| touched(id, |p| p.grab(t, part)));
    grid.on_drag(move |t, part, n| touched(id, |p| p.drag(t, part, n)));
    grid.on_release(move |t| touched(id, |p| p.release(t)));
    grid.on_tap(move |t, stop| {
        with_app(id, |a| a.edit_focus_pane(true)); // a tile touched in Part Edit's pane: the dial goes there too (#531)
        touched(id, |p| p.tap(t, stop));
    });
    grid.on_wheel(move |t, by| touched(id, |p| p.wheel(t, by)));
    grid.on_choose(move |k| touched(id, |p| p.choose(k)));
    grid.on_show_page(move |k| touched(id, |p| p.show_page(k)));
    grid.on_show_tab(move |k| touched(id, |p| p.show_tab(k)));
    grid.on_show_sub(move |k| touched(id, |p| p.show_sub(k)));
    grid.on_scrolled(move |by| touched(id, |p| p.scrolled(by)));
    grid.on_list_scrolled(move |first| touched(id, |p| p.list_scroll_to(first)));
    grid.on_scroll_tiles(move |first| touched(id, |p| p.scroll_tiles(first)));
    grid.on_view_down(move |v, x, y| {
        let mut taken = false;
        touched(id, |p| taken = p.view_down(v, x, y));
        taken
    });
    grid.on_view_move(move |v, x, y| touched(id, |p| p.view_move(v, x, y)));
    grid.on_view_up(move |v, x, y| touched(id, |p| p.view_up(v, x, y)));
        grid.on_resized(move || with_app(id, |a| a.on_params(crate::params::Screen::shown)));
        grid.on_widget_input(move || with_app(id, |a| a.on_params(crate::params::Screen::widget_input)));
    let keys = ui.global::<KeyboardState>();
    keys.on_pressed(move |i| with_app(id, |a| a.keyboard_press(i)));
    crate::keystrip::install(ui);
    let strip = ui.global::<crate::StripState>();
    strip.on_down(move |share, width| with_app(id, |a| a.on_chain(|c| c.strip_down(share as f64, width as f64))));
    strip.on_moved(move |share| with_app(id, |a| a.on_chain(|c| c.strip_move(share as f64))));
    strip.on_up(move || with_app(id, |a| a.on_chain(|c| c.strip_up())));
    strip.on_reset(move || with_app(id, |a| a.on_chain(|c| c.strip_reset())));
    keys.on_released(move || with_app(id, |a| a.repeat.stop()));
    keys.on_cancel(move || with_app(id, |a| a.keyboard_act(Action::Cancel(None))));
    // The Setlist app's state file.
    let state = crate::settings::data_dir().map(|d| d.join("AppData/oscairn.setlist/state.json"));
    APPS.with(|a| {
        // The person's choice (Settings, Start) over the profile's; the DAW plugin's editor keeps the profile's.
        let screen_keys = if profile.embedded { profile.on_screen_keyboard } else { crate::settings::on_screen_keyboard(profile.on_screen_keyboard) };
        let mut app = App {
            id,
            ui: ui.as_weak(),
            client,
            socket,
            post,
            installed: Default::default(),
            launcher: Default::default(),
            #[cfg(unix)]
            apps_host: None,
            own: None,
            own_asked: 0,
            device_memory: profile.memory,
            shown: Shown::default(),
            last_meters: None,
            view_unknown: false,
            front: None,
            last_status: None,
            pending_status: None,
            last_other: None,
            state_stale: false,
            quiet_since: None,
            meters_asleep: false,
            meter_every: Duration::from_millis(100),
            playing: false,
            midi_clock: false,
            quick: vec![],
            play_output_menu: false,
            locked: false,
            failed: vec![],
            clock_source: profile.clock,
            clock: slint::Timer::default(),
            history_again: false,
            retro: 0.,
            flush: slint::Timer::default(),
            stale: false,
            refused: Vec::new(),
            watchdog: slint::Timer::default(),
            wait: wait_glue::Wait::default(),
            screen: Screen::Home,
            #[cfg(unix)]
            compositor: Default::default(),
            knobs: Rc::new(slint::VecModel::default()),
            home,
            tiles,
            totals: nav::Totals::default(),
            lamps: lamps::Lamps::default(),
            setlist: setlist::Screen::new(ui, state),
            play: play::Screen::new(ui),
            part: part::Screen::default(),
            parts: parts::Screen::new(ui),
            mixer: mixer::Screen::new(ui),
            controls: controls::Screen::new(ui),
            routing: routing::Screen::new(ui),
            menu: None,
            switcher: None,
            closing: None,
            left: None,
            chain: chain::Screen::new(ui),
            sounds: sounds::Screen::new(ui),
            params: params::Screen::new(ui).coalescing(),
            scene: scene::Screen::new(ui),
            panel: panel::Screen::new(ui),
            library: library::Screen::new(ui),
            settings: settings_app::Screen::new(ui, profile),
            recorder: recorder::Screen::new(ui),
            question: None,
            install_view: None,
            app_offers: Default::default(),
            app_offer_asking: false,
            reload_asking: false,
            library_from: None,
            memory_override: None,
            scan_started: false,
            keyboard: None,
            piano: None,
            screen_keys,
            piano_window: None,
            piano_popped: false,
            piano_tap: slint::Timer::default(),
            last_graph: Value::Null,
            popup_on: crate::settings::control_popup(),
            popup_first: false,
            popup: slint::Timer::default(),
            popup_id: 0,
            popup_waits: None,
            popup_touches: None,
            popup_param: None,
            popup_again: false,
            popup_ranges: std::collections::HashMap::new(),
            octave_shift: 0,
            transpose_shift: 0,
            subscribed_controls: false,
            play_params: false,
            text_on_screen: profile.text_on_screen,
            repeat: slint::Timer::default(),
            play_from: Screen::Home,
            part_from: Screen::Play,
            params_from: Screen::Chain,
            scene_from: Screen::Play,
            edit: crate::edit::Column::default(),
            meters: slint::Timer::default(),
            learning: slint::Timer::default(),
            performance_id: String::new(),
            performance_name: String::new(),
            history: topbar::History::default(),
            tempo: None,
            view_lists: None,
            sub_shown: None,
            bar_list: vec![],
            shown_path: vec![],
            bar_at: None,
            shortcuts: if profile.embedded { crate::settings::SHORTCUTS.to_vec() } else { crate::settings::top_bar_shortcuts() },
            bar_more: false,
            bar_menu: false,
            edit_adds: Vec::new(),
            edit_adding: false,
            recent_plugins: Vec::new(),
            plugin_pick_for: None,
            bar_rows,
            notice: slint::Timer::default(),
            saving: None,
            quit: Quit::Idle,
            embedded: profile.embedded,
            standalone: profile.standalone,
            open_plugin: profile.standalone,
        };
        app.routing.offer_keyboard(screen_keys);
        app.routing.offer_windows(!profile.on_device);
        app.chain.offer_windows(!profile.on_device);
        app.edit.offer_windows(!profile.on_device);
        app.routing.set_collapsed(crate::settings::routing_collapsed());
        app.play.offer_keyboard(screen_keys, crate::settings::keyboard_hint_dismissed());
        app.play.knobs(profile.controls.clone());
        // The bar of what the screen's knobs do (issue #473): the profile's count and edge, and the
        // labels the first screen gives them.
        let knobs = ui.global::<crate::ScreenKnobs>();
        ui.global::<crate::SubWindows>().set_screen(profile.sub_windows);
        knobs.set_count(profile.screen_knobs.map_or(0, |k| k.count as i32));
        knobs.set_edge(if profile.screen_knobs.is_some_and(|k| k.edge == crate::profile::Edge::Right) { crate::KnobEdge::Right } else { crate::KnobEdge::Bottom });
        knobs.set_labels(app.knobs.clone().into());
        app.library.embedded = profile.embedded;
        app.edit.pinned = profile.standalone;
        app.parts.pinned = profile.standalone;
        (app.library.pinned, app.sounds.pinned) = (profile.standalone, profile.standalone);
        if !profile.embedded {
            app.start_home(profile.on_device); // a DAW's editor has no Home: embed.rs opens Play or the Library
        }
        app.show_clock();
        // What Oscairn opens to at start (the Settings' Start page): the splash over, Home as always
        // unless the choice says another screen. `go` sends nothing for Home, and what the others
        // ask is queued until the engine answers.
        match if id == 0 && !profile.embedded { crate::settings::start_page() } else { crate::settings::StartPage::Home } {
            crate::settings::StartPage::Home => {}
            crate::settings::StartPage::Setlist => app.go(Screen::Setlist),
            crate::settings::StartPage::Performance => app.go(Screen::Play),
            crate::settings::StartPage::Library => app.go(Screen::Library),
        }
        *a[id].borrow_mut() = Some(app);
    });
    // The installed widgets are checked once the shell has started and the person pauses, and again whenever an install
    // or a page asks (RFC 0051: never compiled without the check's pass, compiled only while the shell is idle).
    #[cfg(feature = "widgets")]
    if id == 0 {
        crate::widgets::installed();
        WIDGET_TICK.with(|t| t.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(1), || with_app(0, |a| a.widget_tick())));
    }
    Ok(())
}

/// One of the client's events, on the UI thread.
/// The device's compositor at the other end of `socket` (compositor.rs): told the frame rate and the top bar's height.
#[cfg(unix)]
pub fn attach_compositor(socket: std::os::unix::net::UnixDatagram, frame_rate: u32) -> std::io::Result<()> {
    let mut done = Ok(());
    with_app(0, |a| {
        let post = a.post.clone();
        let heard = move |params| apps_glue::post(&post, Event::Notification { method: apps_glue::SURFACES.into(), params });
        done = crate::compositor::Compositor::attach(socket, heard).map(|c| {
            a.compositor = c;
            a.compositor.frame_rate(frame_rate);
            a.tell_bar();
            a.show_home(); // the installed apps can be shown now
        });
    });
    done
}

/// The window was closed, or the desktop app asked this UI to end: ask about unsaved changes first.
pub fn quit_requested() {
    // The question is over Home's window, brought forward from behind the app windows.
    crate::windows::front_home();
    with_app(0, |a| a.quit_requested())
}

/// Whether the shell is made and can ask the quit question (the macOS Quit hook asks).
#[cfg(target_os = "macos")]
pub fn started() -> bool {
    APPS.with(|a| a[0].borrow().is_some())
}

/// The desktop app's engine has been given up (desktop.rs): the banner says so.
pub fn engine_changed() {
    for id in 0..WINDOWS {
        with_app(id, |a| a.refresh_wait())
    }
}

/// Tests: the UI has been told to end.
#[cfg(test)]
pub fn quit_done() -> bool {
    APPS.with(|a| a[0].borrow().as_ref().is_some_and(|a| a.quit == Quit::Done))
}

#[cfg(test)]
pub fn dispatch(event: Event<Request>) {
    dispatch_in(0, event)
}

/// An event of the engine's, for window `id`'s app.
pub fn dispatch_in(id: usize, event: Event<Request>) {
    with_app(id, |a| {
        a.event(event);
        a.ask_app_offer();
    })
}

/// Tests: a host of their own for apps that run as programs, on a stand-in engine.
#[cfg(all(test, unix))]
pub fn set_apps_host(host: crate::apps::host::Host) {
    with_app(0, |a| a.apps_host = Some(host));
}
#[cfg(all(test, unix))]
pub fn with_apps_host(f: impl FnOnce(&crate::apps::host::Host)) {
    with_app(0, |a| f(a.apps_host.as_ref().expect("set_apps_host")));
}
#[cfg(all(test, unix))]
pub fn drop_apps_host() {
    with_app(0, |a| a.apps_host = None);
}

/// Ends window `id`'s app and its connection, for a UI that ends before its program; for the main window also what else
/// of Slint's this thread keeps (the widget tick, the widgets' runtime, the way to the thread), here and not as its storage
/// goes. Never panics: none of it may be there any more, or be in use.
#[cfg(any(feature = "embed", test))]
pub fn stop(id: usize) {
    let app = APPS.try_with(|a| a.get(id).and_then(|a| a.try_borrow_mut().ok()?.take())).ok().flatten();
    if let Some(mut app) = app {
        app.close_piano();
        app.client.stop();
    }
    if id == 0 {
        #[cfg(feature = "widgets")]
        {
            let _ = WIDGET_TICK.try_with(slint::Timer::stop);
            crate::widgets::reset();
        }
        let _ = OWN_THREAD.try_with(|o| o.try_borrow_mut().map(|mut o| o.take()));
    }
}

/// Whether window `id` takes every key now: text is typed, or the keys play the piano.
#[cfg(feature = "embed")]
pub fn typing(id: usize) -> bool {
    APPS.with(|a| a[id].borrow().as_ref().is_some_and(|a| a.keyboard.is_some() || a.piano_over()))
}

/// App window `id` came to the front (brought forward, clicked): the engine is told its app is the one used last again, as
/// the order it lets apps go in would otherwise be the order they were opened in.
pub fn fronted(id: usize) {
    with_app(id, |a| {
        a.front = None;
        a.front(crate::windows::app_of(a.screen));
    })
}

/// Shows `screen` in window `id`.
pub fn go_in(id: usize, screen: Screen) {
    with_app(id, |a| a.go(screen))
}

/// The screen window `id` shows, if its app is made.
pub fn screen_in(id: usize) -> Option<Screen> {
    APPS.with(|a| a.get(id).and_then(|a| a.try_borrow().ok().and_then(|a| a.as_ref().map(|a| a.screen))))
}

/// A key typed on the computer's keyboard: text for the on-screen keyboard's field when it is open
/// on a screen with a typing keyboard, else a navigation action. True when it was taken.
#[cfg(test)]
pub fn key(text: &str) -> bool {
    key_in(0, text)
}

/// The desktop's keyboard window (windows.rs `piano_window`): what is played and pressed in it is window `owner`'s keyboard's.
pub(crate) fn wire_piano_window(ui: &Shell, owner: usize) {
    let keys = ui.global::<PianoState>();
    keys.on_key_down(move |i, y| with_app(owner, |a| _ = a.on_piano(|p| p.touch(i.max(0) as usize, true, y as f64))));
    keys.on_key_up(move |i| with_app(owner, |a| _ = a.on_piano(|p| p.touch(i.max(0) as usize, false, 0.))));
    keys.on_control(move |i| with_app(owner, |a| a.piano_control(i.max(0) as usize)));
    ui.on_key(move |text| {
        let mut taken = false;
        with_app(owner, |a| taken = a.piano_window_key(&text, true));
        taken
    });
    ui.on_key_released(move |text| with_app(owner, |a| _ = a.piano_window_key(&text, false)));
    ui.on_shortcut(move |text, shift| {
        let close = !shift && text.eq_ignore_ascii_case("w");
        if close {
            with_app(owner, |a| a.close_piano());
        }
        close
    });
    ui.window().on_close_requested(move || {
        with_app(owner, |a| a.close_piano());
        slint::CloseRequestResponse::HideWindow
    });
}

/// Tests: window `id`'s keyboard window, once made.
#[cfg(test)]
pub fn piano_window_in(id: usize) -> Option<Shell> {
    APPS.with(|a| a[id].borrow().as_ref().and_then(|a| a.piano_window.as_ref().map(|w| w.0.clone_strong())))
}

/// A key typed in window `id`.
pub fn key_in(id: usize, text: &str) -> bool {
    #[cfg(feature = "widgets")]
    crate::widgets::input();
    APPS.with(|a| a[id].borrow_mut().as_mut().is_some_and(|app| app.key(text)))
}

/// Tests: the bar of what the screen's knobs do shown again as the screen now stands.
#[cfg(test)]
pub fn knobs_again() {
    with_app(0, |_| {})
}

/// The Settings pages window 0 offers, for the tests.
#[cfg(test)]
pub fn settings_pages() -> Vec<crate::settings_app::Id> {
    let mut pages = vec![];
    with_app(0, |a| pages = a.settings.pages().to_vec());
    pages
}

/// Shows `screen` at once, with whatever state it has: for the tests of what every screen has in common, and the
/// measurement probe's `play` (#734).
#[cfg(any(test, feature = "widget-probe"))]
pub fn goto(screen: Screen) {
    with_app(0, |a| a.go(screen))
}

/// Tests: how long a wait lasts before the banner says it is far past its usual, and how long a request nothing explains
/// may be out before it says the engine is slow to answer (30 s and 2 s).
#[cfg(test)]
pub fn wait_limits(long: Duration, no_answer: Duration) {
    with_app(0, |a| a.wait.limit(long, no_answer))
}

/// Tests: a question over the screen shown now, as a screen asks one.
#[cfg(test)]
pub fn ask(title: &str, message: &str, choices: &[&str]) {
    with_app(0, |a| a.open_notice(a.screen, title, message, choices))
}

/// Tests: a menu over the screen shown now, as a screen opens one.
#[cfg(test)]
pub fn open_test_menu(title: &str, items: Vec<crate::menu::Item>) {
    with_app(0, |a| a.open_menu(a.screen, title, items))
}

/// Tests: the keyboard opened as a screen asking for a text does.
#[cfg(test)]
pub fn prompt(title: &str, text: &str) {
    with_app(0, |a| a.open_keyboard(a.screen, title, text))
}

/// Tests: the memory the shell tells the engine it holds.
#[cfg(test)]
pub fn memory_override(bytes: Option<u64>) {
    with_app(0, |a| a.memory_override = bytes)
}

/// Tests: the folder the Recorder's export chooser starts in.
#[cfg(test)]
pub fn recorder_start_dir(dir: PathBuf) {
    with_app(0, |a| a.recorder.set_start(dir))
}

/// Tests: the Library asks `app` to take a Performance.
#[cfg(test)]
pub fn library_asks(app: crate::apps::Manifest) {
    with_app(0, |a| a.on_library(|l| l.ask_test(app)))
}

/// Tests: the folder the Library's file chooser starts in.
#[cfg(test)]
pub fn library_files_dir(dir: PathBuf) {
    with_app(0, |a| a.library.set_files_dir(dir))
}

/// Tests: the folder the Setlist's file chooser starts in (a setlist exported).
#[cfg(test)]
pub fn setlist_files_dir(dir: PathBuf) {
    with_app(0, |a| a.setlist.set_files_dir(dir))
}

/// A navigation action from any source, on the UI thread.
/// Tests: a plugin's page, opened as the chain opens it.
#[cfg(test)]
pub fn open_plugin(node: u64, name: &str) {
    with_app(0, |a| a.open_params(node, name, Screen::Chain))
}

/// Tests: a focus map from the plugin page's own screen (own_glue.rs's shortcut).
#[cfg(test)]
pub fn own_map(message: &[u8]) {
    with_app(0, |a| a.own_map(message))
}

/// Tests: what was asked of the apps' host for a plugin's own screen since the last call (its app and token; None: closed).
#[cfg(test)]
pub fn own_asked() -> Vec<(String, Option<u64>)> {
    own_glue::ASKED.with(|a| a.take())
}

/// Tests: the calls sent to a plugin's own screen since the last call.
#[cfg(test)]
pub fn own_sent() -> Vec<String> {
    own_glue::SENT.with(|s| s.take())
}

#[cfg(test)]
pub fn act(action: Action) {
    with_app(0, |a| a.act(action))
}

/// This process's resident memory, as memory.shell reports it; None where it
/// cannot be read.
pub fn resident_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let pages: u64 = std::fs::read_to_string("/proc/self/statm").ok()?.split_whitespace().nth(1)?.parse().ok()?;
        // SAFETY: sysconf reads a constant of the system.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        (pages > 0 && page > 0).then_some(pages * page as u64)
    }
    #[cfg(target_os = "macos")]
    {
        let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
        // SAFETY: proc_pidinfo writes at most `size` bytes into `info`, which is that size.
        let n = unsafe { libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDTASKINFO, 0, info.as_mut_ptr().cast(), size) };
        // SAFETY: filled in whole when it returns its size; zeroed (a valid proc_taskinfo) otherwise.
        (n == size).then(|| unsafe { info.assume_init() }.pti_resident_size).filter(|&b| b > 0)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: fills in at most `cb` bytes of the counters, which are that size, for this process's pseudo-handle.
        let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let read = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
        (read != 0).then_some(counters.WorkingSetSize as u64).filter(|&b| b > 0)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}

impl App {
    fn ui(&self) -> Option<Shell> {
        self.ui.upgrade()
    }

    fn send(&mut self, request: Request, method: &str, params: Value) {
        self.sent(request, method, params);
    }

    /// Sends it; false: there was no engine to send it to.
    fn sent(&mut self, request: Request, method: &str, params: Value) -> bool {
        if wakes_meters(method) {
            self.wake_meters();
        }
        let waited = request.waited_on() || request.is_library_query();
        let sent = self.client.send(request, method, params);
        if sent && waited {
            self.refresh_wait();
        }
        sent
    }

    /// Asks unless the same is already out: an answer slower than the meters never piles up.
    fn ask(&mut self, request: Request, method: &str) {
        let same = std::mem::discriminant(&request);
        if self.client.waiting(|r| std::mem::discriminant(r) == same).is_none() {
            self.send(request, method, json!({}));
        } else if matches!(request, Request::History(_)) {
            // What undo names changed while the answer to an earlier ask was on its way: that answer may predate it, so
            // the answer asks again (an edit that is two steps, a drag, is the case).
            self.history_again = true;
        }
    }

    /// Asks what connecting asks, or what a busy engine refused (`refused`), again.
    fn ask_setup(&mut self, request: Request) {
        let (method, params) = match request {
            Request::Shell => {
                let Some(bytes) = self.memory_override.or_else(resident_bytes) else { return };
                #[cfg(target_os = "linux")]
                crate::apps::host::protect_shell(bytes);
                ("memory.shell", json!({ "bytes": bytes }))
            }
            Request::Reopen => ("performance.reopen", json!({})),
            Request::Library(sounds) => ("library.query", json!({"kind": if sounds { "sound" } else { "performance" }, "limit": 1})),
            Request::Front => {
                self.front = None;
                return self.front(crate::windows::app_of(self.screen));
            }
            Request::Memory => return self.ask(request, "memory.state"),
            Request::Transport => return self.ask(request, "transport.get"),
            Request::Record => return self.ask(request, "record.get"),
            _ => return,
        };
        self.send(request, method, params);
    }

    fn watch(&mut self) {
        self.on_library(library::Screen::tick);
        self.refresh_wait();
    }

    fn event(&mut self, event: Event<Request>) {
        match event {
            Event::Connected => {
                self.connection(None);
                self.refused.clear();
                self.last_meters = None;
                self.last_status = None;
                self.last_other = None;
                self.pending_status = None;
                self.totals.forget();
                self.notice_release(); // its button's release would not be heard
                // A new connection has no subscription; controls.changed joins the first one when it is followed
                // (a live screen, or the control popup on, issue #513), and its first message is not shown.
                self.subscribed_controls = follows(self.screen, self.popup_on);
                self.popup_first = self.subscribed_controls;
                self.popup_touches = None;
                self.popup_waits = None;
                let mut topics = vec!["graph.changed", "controllers", "record", "transport"];
                // A hidden app window (on Home) does not follow the status; it does again when shown (`go`).
                if self.id == 0 || self.screen != Screen::Home {
                    topics.insert(0, "status");
                }
                if self.subscribed_controls {
                    topics.push("controls.changed");
                }
                self.send(Request::Subscribe, "subscribe", json!({"topics": topics}));
                // What the controls follow is the engine's, which may have played on while no screen was there (#861): its first
                // `controllers` says it, and only what this screen shows otherwise is sent.
                self.view_unknown = true;
                self.view_lists = Some(self.wants_lists()); // what a window or screen shown meanwhile is told against
                self.on_play(play::Screen::connected);
                // A new connection (a window just made, an engine started again) is told the app in front afresh: an
                // apps.front sent before it was dropped, and a new engine knows none.
                self.front = None;
                self.front(crate::windows::app_of(self.screen));
                // The session's setup is the engine's, from the profile (docs/rust-ui.md, "Session
                // setup"); only this UI's own memory is the UI's to send.
                self.ask_setup(Request::Shell);
                // The Settings window opens no Performance: the main window's is the one.
                if self.id == 0 {
                    self.ask_setup(Request::Reopen);
                }
                self.ask_performance();
                self.ask_setup(Request::Library(false));
                self.ask_setup(Request::Library(true));
                self.send(Request::LibraryApp(library::Request::Plugins), "packages.installed", json!({}));
                self.on_library(library::Screen::ask_audition);
                self.on_setlist(setlist::Screen::connected);
                if self.screen == Screen::Library {
                    self.on_library(library::Screen::connected);
                }
                if has_actions(self.screen) {
                    self.ask(Request::History(false), "edit.history");
                }
                self.play_params = false; // a new connection follows nothing yet
                self.follow_play_params();
            }
            Event::Lost(why) => {
                self.show(|s| s.recording = None); // what the engine is doing is not known now
                self.view_lists = None;
                self.last_status = None;
                self.last_other = None;
                self.pending_status = None;
                if let Some(ui) = self.ui() {
                    ui.global::<Bar>().set_midi(false);
                }
                self.connection(Some(why));
            }
            Event::Busy { method } => self.busy_with(method),
            Event::Notification { method, params } => match method.as_str() {
                "status" => self.status(&params),
                apps_glue::ANSWERED => self.app_answered(&params),
                #[cfg(unix)]
                apps_glue::SURFACES => self.surfaces(&params),
                apps_glue::STOPPED => self.app_stopped(&params),
                apps_glue::OFFER => self.app_offered(&params),
                "engine.busy" => self.busy_over(),
                "performance.loading" => {
                    self.hide_popup();
                    self.loading(&params);
                }
                "record" => {
                    self.on_recorder(recorder::Screen::changed);
                    let takes = topbar::recording(&params);
                    self.show(|s| s.recording = takes)
                }
                "transport" => {
                    // The tempo as it is (nothing is asked after a status); a transport that plays keeps the meters going.
                    self.playing = params["playing"].as_bool().unwrap_or(false);
                    if self.playing {
                        self.wake_meters();
                    }
                    self.on_tempo(|t| t.heard(&params));
                    self.transport(&params);
                }
                "graph.changed" => {
                    self.wake_meters();
                    self.ask_performance();
                    // An open picker is the Library screen, not Params; an external choice or undo still invalidates its answers.
                    if self.screen == Screen::Params || self.library.picking().is_some() {
                        self.on_params(params::Screen::ask_chosen); // a choice made or undone: what each picker plays
                    }
                    self.on_library(library::Screen::changed);
                    if has_actions(self.screen) {
                        self.ask(Request::History(false), "edit.history"); // an edit: what undo names changed
                    }
                }
                "session.resync" if self.screen == Screen::Params => {
                    // The engine's parameter-change history wrapped or a pending command was dropped
                    // (docs/control-protocol.md, "session.resync"): the values a parameter page shows may
                    // be stale, so it reads them again, as an Undo does. No page shown, the arm does not
                    // match and nothing is asked.
                    self.on_params(|p| p.values_again());
                }
                "params.changed" => {
                    self.on_params(|p| p.changed(&params));
                    // An open item picker lists again when its filter's parameter moves (RFC 0052).
                    if let Some(v) = self.library.picking().and_then(|k| self.params.fits_now(&k.picker)) {
                        self.on_library(|l| l.refit(v));
                    }
                    self.on_play(|p| p.params_changed(&params)); // the knob row's values
                    // A value set by a client is an edit the engine can undo, and no graph.changed
                    // follows it: what undo names is asked here.
                    let set = params["changes"].as_array().is_some_and(|c| c.iter().any(|c| c["source"] == "control" && c["kind"] == "value"));
                    if set && has_actions(self.screen) {
                        self.ask(Request::History(false), "edit.history");
                    }
                }
                "controls.changed" => {
                    self.wake_meters();
                    // A live level, pan or master (parts.level, parts.pan, master.set) is an edit
                    // with no graph.changed: what undo names is asked here.
                    let moved = ["parts", "master"].iter().any(|k| params[k].as_array().is_some_and(|a| !a.is_empty()) || params[k].is_object());
                    if moved && has_actions(self.screen) {
                        self.ask(Request::History(false), "edit.history");
                    }
                    self.master_moved(&params["master"]);
                    self.on_play(|p| p.controls(&params));
                    self.on_part(|p| p.controls(&params));
                    self.on_parts(|p| p.controls(&params));
                    self.on_mixer(|m| m.controls(&params));
                    self.on_controls(|c| c.changed(&params));
                    if self.screen == Screen::Params {
                        self.on_params(|p| p.controls(&params));
                    }
                    self.popup_changed(&params);
                }
                // Read always, so the totals stay current; acted on only by the screen shown.
                "controllers" => {
                    self.wake_meters();
                    if std::mem::take(&mut self.view_unknown) && params["lists"].as_bool() != Some(self.wants_lists()) {
                        self.send_view();
                    }
                    self.popup_waiting(&params);
                    self.shift_changed(&params);
                    self.on_play(|p| p.controllers(&params)); // what the knobs follow, and the control moved last, for Learn
                    if self.screen == Screen::Panel {
                        self.on_panel(|p| p.controllers(&params));
                    }
                    let shown = self.screen == Screen::Params;
                    self.on_params(|p| p.controllers(&params, shown)); // the hollow handles of controls waiting to pick up (#545)
                    let actions = self.totals.read(&params["navigation"]);
                    if self.totals.take_apps() {
                        self.switch_apps();
                    }
                    // The panel is one: the main window answers it.
                    if self.totals.take_library() && self.id == 0 {
                        self.switch_library();
                    }
                    if let Some((presses, at)) = self.totals.take_tempo().filter(|_| self.id == 0) {
                        self.tempo_pressed(presses, at);
                    }
                    if self.totals.take_reload() && self.id == 0 && self.question.is_none() {
                        self.bar_run(topbar::Do::Reload);
                    }
                    // DEC and INC: on the Setlist (nothing over it) the bank before or after; elsewhere the move they always were.
                    match self.totals.take_steps() {
                        0 => {}
                        by if self.switcher.is_some() && !self.app_in_front() && self.question.is_none() && self.keyboard.is_none() && self.menu.is_none() => {
                            if let Some(s) = self.switcher.as_mut() {
                                s.sideways(by);
                            }
                        }
                        by if self.own_in_front() => self.own_turn(by),
                        by if self.screen == Screen::Setlist && !self.covered() => {
                            self.on_setlist(|s| s.turn_bank(by))
                        }
                        by => self.act(Action::Move { pane: None, by }),
                    }
                    for action in actions {
                        self.act(action);
                    }
                    if self.totals.take_release() {
                        self.notice_release();
                    }
                    for button in self.totals.take_recalls() {
                        self.recall(button);
                    }
                }
                _ => {}
            },
            Event::Reply { request, result } => self.reply(request, result),
        }
    }

    /// The Performance read again; on a screen with the top bar's actions, what Undo and Redo name
    /// too, as an edit with no graph.changed (scenes.*, a live level) changed them as well.
    fn ask_performance(&mut self) {
        self.stale = false;
        self.ask(Request::Info, "performance.info");
        if self.screen == Screen::Params {
            if self.params.is_local() {
                self.ask_saved(); // a save or an open may be what changed
            }
            self.on_play(play::Screen::ask_pages);
        }
        self.ask(Request::Graph, "graph.get");
        if has_actions(self.screen) {
            self.ask(Request::History(false), "edit.history");
        }
    }

    /// What the PART page's edited marks differ from (#531).
    fn ask_saved(&mut self) {
        self.send(Request::Part(part::Request::Saved), "graph.get", json!({"saved": true}));
    }

    /// What a status says to the bar and the screens: what the shell reads of it (the inputs and outputs, the failures,
    /// the keys held, the audio device, the counter of the MIDI ports (the Settings page reads its list again when it moves), the memory the workers hold in whole MiB) and its load as the whole percent the
    /// bar shows. The engine's status carries figures that move every time (each worker's CPU and block times): two
    /// that agree here change nothing anyone can see.
    fn status_key(status: &Value) -> Value {
        let mut key = serde_json::Map::new();
        for field in ["audioDevice", "outputMode", "midiInputs", "midiOutputs", "midiPortList", "failures", "heldNotes"] {
            if let Some(v) = status.get(field) {
                key.insert(field.into(), v.clone());
            }
        }
        if let Some(workers) = status["workers"].as_array() {
            let bytes: u64 = workers.iter().filter_map(|w| w["memory"].as_u64()).sum();
            key.insert("workerMemory".into(), Value::from(bytes >> 20));
        }
        if status.get("cpuLoad").is_some() {
            key.insert("cpuLoad".into(), topbar::cpu(status).0.map_or(Value::Null, Value::from));
        }
        Value::Object(key)
    }

    /// A status. One that says what the last said costs nothing (nothing is asked, no screen is touched, no frame
    /// follows); one that changed goes to the screens, and its meters follow at most every METER_INTERVAL.
    fn status(&mut self, status: &Value) {
        let key = App::status_key(status);
        if self.last_status.as_ref() != Some(&key) {
            if self.last_status.is_none() {
                self.ask(Request::Record, "record.get"); // the first status of a connection: a take may be running already
            }
            let mut other = key.clone();
            if let Some(o) = other.as_object_mut() {
                o.remove("cpuLoad");
            }
            if self.last_other.as_ref() != Some(&other) {
                // Something besides the load: memory and the tempo are read again, and a sound may follow (keys held).
                self.last_other = Some(other);
                self.state_stale = true;
                self.wake_meters();
            }
            self.say_new_failures(status);
            self.last_status = Some(key);
            let midi = topbar::midi(status);
            if let Some(ui) = self.ui().filter(|ui| ui.global::<Bar>().get_midi() != midi) {
                ui.global::<Bar>().set_midi(midi);
            }
            self.on_part(|p| p.endpoints(status)); // the inputs, whenever they change
            self.on_play(|p| p.status(status)); // and whether a MIDI device is connected, for Play's hint
            self.on_parts(|p| p.status(status)); // and the devices and failures the Parts list says
            self.on_mixer(|m| m.status(status));
            self.on_chain(|c| c.status(status));
            self.on_routing(|r| r.status(status));
            if self.screen == Screen::Settings {
                self.on_settings(|s| s.status(status));
            } else {
                self.on_settings(|s| s.remember(status));
            }
            if self.on_piano(|p| !p.status(status)) == Some(true) {
                self.close_piano(); // its input was unplugged
            }
            self.pending_status = Some(status.clone());
        }
        self.flush_status();
    }

    /// A plugin that has failed since the last status (a Performance opened with one that refused its state, a worker that
    /// could not restart) is named in the banner until the Parts list, which marks it and says why, is opened or it plays again.
    fn say_new_failures(&mut self, status: &Value) {
        let pair = |f: &Value| (f["node"].as_u64().unwrap_or(0), f["name"].as_str().unwrap_or_default().to_string());
        let before: Vec<(u64, String)> = self.last_status.as_ref().and_then(|k| k["failures"].as_array()).map(|l| l.iter().map(pair).collect()).unwrap_or_default();
        let now: Vec<(u64, String)> = status["failures"].as_array().into_iter().flatten().map(pair).collect();
        let was = self.failed.clone();
        self.failed.retain(|p| now.contains(p));
        if self.screen != Screen::Parts {
            self.failed.extend(now.into_iter().filter(|p| !before.contains(p)));
        }
        if self.failed != was {
            self.refresh_wait();
        }
    }

    /// The meters of the status that changed: the CPU from it, RAM and the tempo asked; a read the engine refused
    /// as busy asked again. Waits out METER_INTERVAL since the last, on a timer, as no later status may come.
    fn flush_status(&mut self) {
        let now = Instant::now();
        if let Some(last) = self.last_meters.filter(|t| now.duration_since(*t) < METER_INTERVAL) {
            if self.pending_status.is_some() {
                self.flush.start(slint::TimerMode::SingleShot, METER_INTERVAL - now.duration_since(last), later(|a| a.flush_status()));
            }
            return;
        }
        if self.stale {
            self.ask_performance();
        }
        let Some(status) = self.pending_status.take() else { return };
        self.last_meters = Some(now);
        let device = status["audioDevice"].as_str().unwrap_or_default().to_string();
        self.show(|s| {
            s.cpu = topbar::cpu(&status);
            s.audio_device = device;
            s.sample_rate = status["sampleRate"].as_u64().unwrap_or(0);
        });
        if std::mem::take(&mut self.state_stale) {
            self.ask(Request::Memory, "memory.state");
            self.ask(Request::Transport, "transport.get");
        }
    }

    fn reply(&mut self, request: Request, result: Result<Value, Error>) {
        // A long request of this UI's own that the engine ran to its end: it was not busy with another client's then (the
        // `engine.busy` that says so may not have come yet, or at all).
        if result.is_ok() && request.expected() {
            self.wait.forget_busy();
        }
        self.answered(request, result);
        self.refresh_wait();
    }

    fn answered(&mut self, request: Request, result: Result<Value, Error>) {
        if let (true, Ok(answer)) = (is_meters(&request), &result) {
            let signal = answer["meters"].as_array().is_some_and(|m| m.iter().any(|x| x["peak"].as_f64().unwrap_or(0.) > 0.001));
            self.meters_answered(signal);
        }
        // A block added without its engine's init Sound says why, on whichever screen added it (#17).
        if let (Request::Chain(chain::Request::Add(_) | chain::Request::Zone) | Request::Routing(routing::Request::Add | routing::Request::SpliceAdd), Ok(answer)) = (&request, &result) {
            if let Some(notice) = answer["notice"].as_str() {
                self.say(notice);
            }
        }
        let request = match request {
            Request::Lamps => return self.lamps.answered(result.as_ref().map_err(|_| ())),
            Request::ShowWindow => {
                if let Err(e) = result {
                    if e.code != 0 {
                        self.say(&crate::client::refusal(&e));
                    }
                }
                return;
            }
            Request::Setlist(r) => return self.on_setlist(|s| s.reply(r, result)),
            Request::Play(r) => {
                let pages_set_ok = r == play::Request::PagesSet && result.is_ok();
                let pages_set_err = if r == play::Request::PagesSet && self.screen == Screen::Params {
                    result.as_ref().err().filter(|e| e.code != 0).map(crate::client::refusal)
                } else {
                    None
                };
                let mut again = false;
                self.on_play(|p| again = p.reply(r, result));
                if again {
                    self.ask_performance();
                } else if pages_set_ok && has_actions(self.screen) {
                    self.ask(Request::History(false), "edit.history");
                }
                if let Some(msg) = pages_set_err {
                    self.say(&msg);
                }
                if self.screen == Screen::Params {
                    self.show_bar(); // "On Play" lit or not
                }
                return;
            }
            Request::Part(r) => {
                if self.on_part(|p| p.reply(r, result)) {
                    self.ask_performance();
                }
                return;
            }
            Request::Mixer(r) => {
                if self.on_mixer(|m| m.reply(r, result)) {
                    self.ask_performance();
                    self.stale = true;
                }
                return;
            }
            Request::Routing(r) => {
                if self.on_routing(|x| x.reply(r, result)) {
                    self.ask_performance();
                    self.stale = true;
                }
                return;
            }
            Request::Controls(r) => {
                if self.on_controls(|c| c.reply(r, result)) {
                    self.ask_performance();
                    self.stale = true;
                }
                return;
            }
            Request::Parts(r) => {
                // Part Edit's tiles draw the meters the Parts list asks: its column takes them too.
                if matches!(r, parts::Request::Meters) && self.part_edit_shown() {
                    if let Ok(answer) = &result {
                        if self.edit.meters(answer) {
                            self.edit_shown();
                        }
                    }
                }
                if self.on_parts(|p| p.reply(r, result)) {
                    self.ask_performance();
                }
                return;
            }
            Request::Chain(r) => {
                if let (chain::Request::Insert(node), Ok(_), true) = (&r, &result, self.edit_adding) {
                    self.edit_adding = false;
                    self.edit.want = Some((*node, String::new()));
                }
                if self.on_chain(|c| c.reply(r, result)) {
                    self.ask_performance();
                }
                return;
            }
            Request::Sounds(r) => {
                if self.on_sounds(|c| c.reply(r, result)) {
                    self.ask_performance();
                }
                return;
            }
            Request::Params(r) => {
                // A value this UI set is an edit the engine can undo, and the engine does not always say so with a
                // params.changed of its own: what undo names is asked when the set is answered.
                let set = match &r {
                    params::Request::Set => result.is_ok(),
                    params::Request::Choose(request) => result.is_ok() && self.params.choose_request_current(request),
                    _ => false,
                };
                let assigned = matches!(r, params::Request::Assign | params::Request::TakeUp(_)) && result.is_ok(); // no graph.changed says so
                // The Library keeps its own picker open while this answer arrives; refresh its playing rows too.
                let chosen = match (&r, &result) {
                    (params::Request::Chosen(request), Ok(answer)) => self.library.picking().and_then(|pick| {
                        if !self.params.chosen_request_matches_pick(request, pick) {
                            return None;
                        }
                        let choice = answer["choices"].as_array()?.iter().find(|c| {
                            c["picker"].as_str() == Some(pick.picker.as_str())
                                && c["type"].as_str() == Some(pick.item_type.as_str())
                                && match (&pick.filter, &pick.fits) {
                                    // An unresolved declared filter is filled in by this answer; a known value must match.
                                    (Some(_), None) => true,
                                    (Some(_), Some((_, value))) => c["filterValue"].as_i64() == Some(*value),
                                    (None, _) => c["filterValue"].is_null(),
                                }
                        })?;
                        Some((
                            choice["id"].as_str().unwrap_or_default().to_string(),
                            choice["sha256"].as_str().unwrap_or_default().to_string(),
                            choice["filterValue"].as_i64(),
                        ))
                    }),
                    _ => None,
                };
                if let params::Request::OwnUi(node) = r {
                    let available = result.as_ref().ok().and_then(|v| v["available"].as_bool()).unwrap_or(false);
                    self.edit.set_window(node, available);
                }
                if self.on_params(|c| c.reply(r, result)) || assigned {
                    self.ask_performance();
                }
                if let Some((id, sha256, filter_value)) = chosen {
                    self.on_library(|l| l.set_chosen(id, sha256, filter_value));
                }
                if set && has_actions(self.screen) {
                    self.ask(Request::History(false), "edit.history");
                }
                return;
            }
            Request::Tempo(set) => return self.tempo_reply(set, result),
            Request::Popup(ask) => return self.popup_reply(ask, result),
            Request::Scene(r) => {
                if self.on_scene(|c| c.reply(r, result)) {
                    self.ask_performance();
                }
                return;
            }
            Request::Panel(r) => {
                // The scene select is no edit and an assignment compiles nothing, so no graph.changed says so;
                // a part's take changes `input.receive` via `parts.input` + `graph.commit` and refreshes the graph.
                use panel::Request::{Assign, Reset, SetSceneSelect, Take, TakeUp};
                let play_changed = matches!(r, SetSceneSelect | Assign | Reset | Take | TakeUp) && result.is_ok();
                self.on_panel(|p| p.reply(r, result));
                if play_changed {
                    self.ask_performance();
                }
                return;
            }
            Request::SettingsApp(call) => {
                self.on_settings(|s| s.reply(call, result));
                return;
            }
            Request::RecorderApp(call) => {
                self.on_recorder(|s| s.reply(call, result));
                return;
            }
            Request::LibraryApp(r) => {
                let plugins = matches!(r, library::Request::Plugins);
                if let (library::Request::Audition(library::Aud::Get), Ok(a)) = (&r, &result) {
                    let id = a["id"].as_str().unwrap_or_default().to_string();
                    self.on_sounds(|s| s.auditioned(id));
                }
                let making = self.library.making();
                if self.on_library(|l| l.reply(r, result)) {
                    self.ask_performance();
                }
                if making && !self.library.making() && self.screen != Screen::Library {
                    let said = self.library.said().to_owned();
                    self.say(&said);
                }
                if plugins {
                    let n = self.library.plugins();
                    self.show(|s| s.plugins = n); // Home's line counts them
                }
                return;
            }
            other => other,
        };
        let r = match result {
            Ok(r) => r,
            Err(e) => {
                // Nothing the player did: no message, asked again when the engine says it is over (#920).
                if e.code == BUSY {
                    match request {
                        Request::Info | Request::Graph | Request::History(false) => {
                            self.stale = true;
                            return;
                        }
                        Request::Shell | Request::Reopen | Request::Library(_) | Request::Front | Request::Memory | Request::Transport | Request::Record => return self.refused.push(request),
                        _ => {}
                    }
                }
                if matches!(request, Request::Save) && self.quit == Quit::Saving {
                    self.quit = Quit::Idle; // a failed save keeps the window, one the connection dropped under too
                }
                match request {
                    // The engine does not answer: nothing is asked (as before opening another Performance).
                    Request::Quit => self.quit_now(),
                    Request::Save if e.code == BUSY => self.say(&e.message),
                    Request::Save if e.code != 0 => self.say(&format!("Not saved: {}", e.message)),
                    Request::RecordDo(what) if e.code != 0 => {
                        self.say(&format!("{}: {}", if what == "capture" { "Not captured" } else { "Not recorded" }, e.message));
                        self.ask(Request::Record, "record.get");
                    }
                    Request::Switcher(_) if e.code != 0 => self.say(&crate::client::refusal(&e)),
                    Request::History(_) | Request::Quick if e.code != 0 => self.say(&crate::client::refusal(&e)),
                    Request::Reload | Request::ReloadCheck | Request::RecallCheck(_) if e.code != 0 => self.say(&crate::client::refusal(&e)),
                    Request::Reopen if e.code != 0 => eprintln!("oscairn-ui: performance.reopen: {}", e.message),
                    Request::Shell if e.code != 0 => eprintln!("oscairn-ui: memory.shell: {}", e.message),
                    _ => {}
                }
                return;
            }
        };
        match request {
            Request::History(_) => {
                self.history = topbar::History::read(&r);
                self.show_bar();
                if std::mem::take(&mut self.history_again) {
                    self.ask(Request::History(false), "edit.history");
                }
            }
            Request::Save => {
                self.say("Performance saved.");
                self.ask_performance();
                if self.quit == Quit::Saving {
                    self.quit_now();
                }
            }
            Request::ReloadCheck => {
                if r["unsaved"] == true {
                    self.open_notice(self.screen, "Reload fresh?", "Your unsaved changes will be lost.", &["Reload", "Cancel"]);
                    self.reload_asking = true;
                } else {
                    self.send(Request::Reload, "performance.reload", json!({}));
                }
            }
            Request::RecallCheck(n) => {
                if r["unsaved"] == true {
                    self.say("Unsaved changes: save them, or open the slot from the Setlist or Play.");
                } else {
                    self.on_setlist(|s| s.number_button(n));
                }
            }
            Request::Reload => {
                self.say("Performance reloaded.");
                self.ask_performance();
            }
            Request::Quit => {
                if r["unsaved"] == true {
                    let name = r["name"].as_str().filter(|n| !n.is_empty()).unwrap_or("Untitled");
                    self.open_notice(self.screen, &format!("Save changes to {name} before quitting?"), "Your changes will be lost if you don't save them.", &["Save", "Don't Save", "Cancel"]);
                    self.quit = Quit::Asking;
                } else {
                    self.quit_now();
                }
            }
            Request::Info => {
                let was = (std::mem::take(&mut self.performance_id), std::mem::take(&mut self.performance_name));
                self.performance_id = r["id"].as_str().unwrap_or_default().to_string();
                self.performance_name = r["name"].as_str().unwrap_or_default().to_string();
                if was != (self.performance_id.clone(), self.performance_name.clone()) {
                    self.left = None; // the part or plugin it was left on may not be in this one
                }
                let id = self.performance_id.clone();
                self.on_setlist(|s| s.open_performance(&id));
                let name = self.performance_name.clone();
                self.on_parts(|p| p.performance(&name));
                self.follow();
                self.show(|s| {
                    s.performance = topbar::performance(&r);
                    s.edited = r["unsaved"] == true;
                })
            }
            Request::Keys => {
                if self.on_piano(|p| !p.status(&r)) == Some(true) {
                    self.close_piano();
                }
            }
            Request::Graph => {
                self.last_graph = r.clone();
                self.library.graph(&r); // the plugins the Performance uses, for the Libraries menu
                self.recorder.graph(&r);
                self.on_piano(|p| p.graph(&r));
                self.on_play(|p| p.graph(&r));
                self.on_part(|p| p.graph(&r));
                self.edit_graph();
                self.on_parts(|p| p.graph(&r));
                self.on_mixer(|m| m.graph(&r));
                self.on_controls(|c| c.graph(&r));
                self.on_panel(|p| p.graph(&r));
                self.on_routing(|x| x.graph(&r));
                self.on_chain(|c| c.graph(&r));
                if self.screen == Screen::Params || self.library.picking().is_some() {
                    self.on_params(|p| p.graph(&r));
                }
                self.on_sounds(|c| c.graph(&r));
                self.on_scene(|c| c.graph(&r));
                self.show(|s| s.scene = topbar::scene(&r));
                self.open_pinned_plugin();
            }
            Request::Transport => {
                self.playing = r["playing"].as_bool().unwrap_or(false);
                self.transport(&r);
            }
            Request::Record => {
                self.retro = r["retro"]["seconds"].as_f64().unwrap_or(0.);
                self.show(|s| s.recording = topbar::recording(&r));
                self.show_bar();
            }
            Request::RecordDo(what) => {
                if what == "capture" {
                    self.say("Captured to Recordings");
                }
                self.ask(Request::Record, "record.get");
            }
            Request::Memory => {
                let ram = topbar::ram(&r, self.device_memory);
                self.show(|s| s.ram = ram);
                self.switcher_read(&r);
                if self.setlist.memory(&r) {
                    self.on_setlist(setlist::Screen::ask_warmth);
                }
            }
            Request::Switcher(apps) => apps.iter().for_each(|app| self.app_closed(app)),
            Request::Reopen => {
                if let Some(notice) = r["notice"].as_str().filter(|n| !n.is_empty()) {
                    eprintln!("oscairn-ui: the last Performance did not open: {notice}");
                }
            }
            Request::Library(sounds) => {
                let total = r["total"].as_u64();
                self.show(|s| *if sounds { &mut s.sounds } else { &mut s.performances } = total)
            }
            Request::Subscribe | Request::Quick | Request::Tempo(_) | Request::Popup(_) | Request::Shell | Request::Front | Request::View | Request::Notes | Request::Lamps | Request::ShowWindow | Request::Setlist(_) | Request::Play(_) | Request::Part(_) | Request::Parts(_) | Request::Mixer(_) | Request::Controls(_) | Request::Routing(_) | Request::Chain(_) | Request::Sounds(_) | Request::Params(_) | Request::Scene(_) | Request::Panel(_) | Request::LibraryApp(_) | Request::SettingsApp(_) | Request::RecorderApp(_) => {}
        }
    }

    /// What the screen's first and last knobs move while they navigate (issue #473): the panel maps give the first
    /// pane 0 and the last pane 1. In the order `act` hands them on: the window open over the screen, the top bar, the screen.
    fn moving_knobs(&self) -> [&'static str; 2] {
        if self.keyboard.is_some() {
            return ["Keys", "Caret"];
        }
        if self.piano_over() {
            return ["Octave", "Keys"];
        }
        if self.question.is_some() || self.menu.is_some() {
            return ["↕"; 2];
        }
        if self.tempo.is_some() {
            return crate::tempo::Popup::knobs();
        }
        if self.switcher.is_some() {
            return ["↕", "↔"];
        }
        if self.bar_at.is_some() {
            return ["↔"; 2];
        }
        if self.screen == Screen::Params && self.edit.has_focus() {
            return ["↕"; 2];
        }
        match self.screen {
            Screen::Home => ["↔"; 2],
            Screen::Play => ["Scenes", "Parts"],
            Screen::Setlist => self.setlist.knobs(),
            Screen::Chain => self.chain.knobs(),
            Screen::Sounds => self.sounds.knobs(),
            Screen::Params => self.params.knobs(),
            Screen::Scene => self.scene.knobs(),
            Screen::Parts => self.parts.knobs(),
            Screen::Mixer => self.mixer.knobs(),
            Screen::Controls => self.controls.knobs(),
            Screen::Panel => self.panel.knobs(),
            Screen::Routing => self.routing.knobs(),
            Screen::Library => self.library.knobs(),
            Screen::Settings => self.settings.knobs(),
            Screen::Recorder => self.recorder.knobs(),
        }
    }

    /// The bar of what the screen's knobs do (issue #473), written only when it changed: a parameter page and Play's
    /// row name what each knob plays; where they navigate, the first and the last say what they move. A knob with
    /// nothing to do is blank, never a dash.
    fn show_knobs(&mut self) {
        let Some(ui) = self.ui() else { return };
        let count = ui.global::<crate::ScreenKnobs>().get_count().max(0) as usize;
        let mut want = match self.screen {
            Screen::Params if !self.params.is_local() => self.params.knob_labels(count),
            Screen::Play if self.play.plays_row() => self.play.knob_labels(count),
            _ => vec![String::new(); count],
        };
        if self.wants_lists() {
            let [first, last] = self.moving_knobs();
            if let Some(l) = want.last_mut() {
                *l = last.into();
            }
            if let Some(f) = want.first_mut() {
                *f = first.into();
            }
        }
        if self.knobs.row_count() == want.len() && (0..want.len()).all(|i| self.knobs.row_data(i).as_ref() == Some(&want[i].as_str().into())) {
            return;
        }
        while self.knobs.row_count() > want.len() {
            self.knobs.remove(self.knobs.row_count() - 1);
        }
        for (i, label) in want.into_iter().enumerate() {
            let label: SharedString = label.into();
            if self.knobs.row_data(i).as_ref() == Some(&label) {
                continue;
            }
            if i < self.knobs.row_count() {
                self.knobs.set_row_data(i, label);
            } else {
                self.knobs.push(label);
            }
        }
    }

    /// Changes what the top bar shows and sets only what changed in the window.
    fn show(&mut self, change: impl FnOnce(&mut Shown)) {
        let mut next = self.shown.clone();
        change(&mut next);
        let Some(ui) = self.ui() else { return };
        let bar = ui.global::<Bar>();
        let was = &self.shown;
        if next.performance != was.performance {
            bar.set_performance(next.performance.as_str().into());
        }
        if next.edited != was.edited {
            bar.set_edited(next.edited);
        }
        if next.scene != was.scene {
            bar.set_scene(next.scene.as_str().into());
        }
        if next.tempo != was.tempo {
            bar.set_tempo(next.tempo.as_str().into());
        }
        if next.cpu != was.cpu {
            bar.set_cpu(next.cpu.0.unwrap_or(0).into());
            bar.set_cpu_known(next.cpu.0.is_some());
            bar.set_cpu_level(level(next.cpu));
        }
        if next.recording != was.recording {
            let rec = next.recording.clone().unwrap_or_default();
            bar.set_recording(next.recording.is_some());
            bar.set_recording_time(rec.time.as_str().into());
            bar.set_recording_behind(rec.behind);
        }
        if next.ram != was.ram {
            bar.set_ram(next.ram.0.unwrap_or(0).into());
            bar.set_ram_known(next.ram.0.is_some());
            bar.set_ram_level(level(next.ram));
        }
        let lines_changed = (&next.performance, &next.audio_device, &next.sample_rate, next.performances, next.sounds, next.plugins) != (&was.performance, &was.audio_device, &was.sample_rate, was.performances, was.sounds, was.plugins);
        let named = (&next.performance, &next.scene) != (&was.performance, &was.scene); // Play's title, and the name is a stop of the bar's cursor
        self.shown = next;
        if named {
            self.show_bar();
        }
        if lines_changed {
            self.show_home();
        }
    }

    /// A tile's line: what the JUCE Launcher says of each app, from what the shell knows.
    fn line(&self, app: &home::App) -> String {
        let s = &self.shown;
        match app.id.as_str() {
            _ if !self.home_fault(app).is_empty() => self.home_fault(app).into(),
            _ if self.unshown(app) => "Cannot be shown on this instrument yet".into(),
            "oscairn.performance" if !s.performance.is_empty() => format!("{}: play or edit it", s.performance),
            "oscairn.library" => match (s.performances, s.sounds) {
                (Some(p), Some(n)) => library::library_line(s.plugins, p, n),
                _ => app.line.clone(),
            },
            "oscairn.settings" if s.audio_device == "null" => "No audio device (--audio null)".into(),
            "oscairn.settings" if s.sample_rate > 0 => format!("Audio: {} kHz", s.sample_rate as f64 / 1000.0),
            _ => app.line.clone(),
        }
    }

    /// Home's tiles, each set only when it changed: a cursor move redraws the two tiles. The shared scroll bar's
    /// numbers follow: how many tiles fit the window, where the view starts (the dial and cursor keep the cursor's
    /// row on a shown one), how many there are in all.
    fn show_home(&mut self) {
        while self.tiles.row_count() > self.home.count() {
            self.tiles.remove(self.tiles.row_count() - 1);
        }
        let held = self.home.held();
        let apps = self.home.tiles.iter().map(|app| TileData {
            name: app.name.as_str().into(),
            line: self.line(app).into(),
            icon: app.icon,
            image: app.image.clone().unwrap_or_default(),
            cursor: false,
            held: false,
            fault: !self.home_fault(app).is_empty(),
        });
        let open = self.home.open().iter().map(|(_, title)| TileData { name: title.into(), line: "Open".into(), icon: home::NO_ICON, ..Default::default() });
        for (n, tile) in apps.chain(open).enumerate() {
            let tile = TileData { cursor: self.home.cursor.at == Some(n), held: held == Some(n), ..tile };
            // Two images of nothing are never equal to Slint, so a tile's image counts only where it has one.
            let shown = |t: &TileData| (t.name.clone(), t.line.clone(), t.icon, t.cursor, t.held, t.fault);
            match self.tiles.row_data(n) {
                Some(was) if shown(&was) == shown(&tile) && (tile.icon >= 0 || was.image == tile.image) => {}
                Some(_) => self.tiles.set_row_data(n, tile),
                None => self.tiles.push(tile),
            }
        }
        if let Some(ui) = self.ui() {
            self.draw_cards(&ui);
            ui.global::<HomeState>().set_mode(self.home.shown_mode() as i32);
            self.home.per_view = ui.get_home_per_view().max(self.home.columns.max(1) as i32) as usize;
            self.home.view = ui.get_home_view().max(1) as usize;
            self.home.clamp_view();
            ui.global::<HomeState>().set_offset(self.home.offset());
            ui.global::<HomeState>().set_total(self.home.count() as i32);
        }
    }

    fn key(&mut self, text: &str) -> bool {
        if self.keyboard.is_none() && !self.piano_popped && self.on_piano(|p| p.typed(text, true)) == Some(true) {
            return true;
        }
        if !self.text_on_screen && self.keyboard.is_some() {
            let outcome = self.keyboard.as_mut().map(|(_, k)| k.typed(text));
            self.keyboard_outcome(outcome);
            return true;
        }
        if text == "\t" && self.keyboard.is_none() && !self.piano_over() && self.switcher.is_none() {
            // Tab: the top bar's actions have the cursor, and Tab again gives it back.
            if self.bar_at.take().is_some() {
                self.show_bar();
            } else {
                self.bar_enter(Action::Move { pane: Some(2), by: 0 });
            }
            return true;
        }
        if !self.text_on_screen && self.on_stage() && !self.covered() && text.len() == 1 && text.bytes().all(|c| c.is_ascii_digit()) {
            self.on_setlist(|s| s.ask_number(text)); // a digit starts the number of the slot to open (#21)
            return true;
        }
        if self.own_in_front() && matches!(nav::from_key(text), Some(Action::Cancel(_))) && self.own_back_down() {
            return true;
        }
        nav::from_key(text).map(|a| self.act(a)).is_some()
    }

    /// The screens a setlist is played from, where a slot opens without a question.
    fn on_stage(&self) -> bool {
        matches!(self.screen, Screen::Setlist | Screen::Play)
    }

    /// The choices before an archive installs are over the Library (#990).
    fn preinstall_open(&self) -> bool {
        self.screen == Screen::Library && self.library.preinstall().is_some()
    }

    /// Something lies over the screen and takes what is pressed.
    fn covered(&self) -> bool {
        self.install_view.is_some() || self.preinstall_open() || self.app_in_front() || self.switcher.is_some() || self.keyboard.is_some() || self.piano_over() || self.question.is_some() || self.menu.is_some() || self.tempo.is_some()
    }

    /// The playing keyboard is open as a drawer over this window's screen, taking what is pressed (not in a window of its own).
    fn piano_over(&self) -> bool {
        self.piano.is_some() && !self.piano_popped
    }

    /// BANK or a numbered button, on any screen (#21). A slot opened away from the Setlist and Play would lose unsaved edits
    /// unseen: those are asked about first, and with any it does not open.
    fn recall(&mut self, button: nav::Recall) {
        if self.covered() {
            return;
        }
        match button {
            nav::Recall::Bank => self.on_setlist(setlist::Screen::bank_button),
            nav::Recall::Number(n) if self.on_stage() || self.setlist.bank_waits() => self.on_setlist(|s| s.number_button(n)),
            nav::Recall::Number(n) => self.send(Request::RecallCheck(n), "performance.info", json!({})),
        }
    }

    /// A key with Command held (Control off a Mac): Command-Z and Shift-Command-Z are the top bar's Undo and Redo, where the
    /// screen shown offers them and they are enabled, as the JUCE window had them. True when taken.
    fn shortcut(&mut self, text: &str, shift: bool) -> bool {
        #[cfg(feature = "widgets")]
        crate::widgets::input();
        if !text.eq_ignore_ascii_case("z") {
            return false;
        }
        let what = if shift { topbar::Do::Redo } else { topbar::Do::Undo };
        if self.bar_list.iter().any(|a| a.what == what && a.enabled) {
            self.bar_run(what);
        }
        true
    }

    fn act(&mut self, action: Action) {
        #[cfg(feature = "widgets")]
        crate::widgets::input(); // the dial, a knob, a key: a widget is compiled only once the person pauses
        if self.own_in_front() {
            return self.own_act(action);
        }
        #[cfg(unix)]
        if self.app_in_front() && !self.own_shown() {
            return self.compositor.act(action);
        }
        if self.install_view.is_some() {
            return self.install_act(action);
        }
        if self.preinstall_open() {
            return self.library_act(|l| l.act(action));
        }
        if self.keyboard.is_some() {
            return self.keyboard_act(action);
        }
        if self.piano_over() {
            return self.piano_act(action);
        }
        if self.question.is_some() {
            return self.notice_act(action);
        }
        if self.menu.is_some() {
            return self.menu_act(action);
        }
        if self.tempo.is_some() {
            return self.tempo_act(action);
        }
        if self.switcher.is_some() {
            return self.switcher_act(action);
        }
        // Cancel is Back, in one step from anywhere on a screen (the bar's cursor, a list's cursor, a value being changed).
        if matches!(action, Action::Cancel(_)) && self.screen != Screen::Home {
            return self.bar_back();
        }
        if self.bar_at.is_some() {
            return self.bar_act(action);
        }
        if self.bar_enter(action) {
            return;
        }
        if self.screen == Screen::Params && self.edit.has_focus() {
            return self.edit_act(action);
        }
        match (self.screen, action) {
            (Screen::Home, _) => {
                if let Some(ui) = self.ui() {
                    self.home.columns = ui.get_home_columns().max(1) as usize;
                }
                #[cfg(unix)]
                if let (Action::Confirm(_), false, Some(id)) = (action, self.home.arranging, self.home.cursor.at.and_then(|at| self.home.surface(at))) {
                    return self.compositor.show(id);
                }
                if let (Action::Confirm(_), Some(n)) = (action, self.home.card_at) {
                    return self.card_act(n);
                }
                let open = self.home.act(action);
                self.home_done();
                if let Some(app) = open {
                    self.open(app);
                }
            }
            (Screen::Play, _) => {
                let mut outcome = play::Outcome::Stay;
                self.on_play(|p| outcome = p.act(action));
                match outcome {
                    play::Outcome::Back => {
                        let from = self.play_from;
                        self.go(from);
                    }
                    play::Outcome::Step(by) => self.on_setlist(|s| s.step_by(by)),
                    play::Outcome::Open(id) => self.open_part(id),
                    play::Outcome::Label => self.ask_label(),
                    play::Outcome::Keys => self.open_piano(""),
                    play::Outcome::Dismiss => self.keep_hint_dismissed(),
                    play::Outcome::Stay => {}
                }
            }
            (Screen::Parts, _) => self.parts_act(|p| p.act(action)),
            (Screen::Controls, _) => self.controls_act(|c| c.act(action)),
            (Screen::Routing, _) => self.routing_act(|r| r.act(action)),
            (Screen::Mixer, _) => {
                if self.on_mixer(|m| m.act(action)) == mixer::Outcome::Back {
                    self.go(Screen::Parts);
                }
            }
            (Screen::Chain, _) => self.chain_act(|c| c.act(action)),
            (Screen::Sounds, _) => self.sounds_act(|c| c.act(action)),
            (Screen::Scene, _) => self.scene_act(|c| c.act(action)),
            (Screen::Panel, _) => self.panel_act(|c| c.act(action)),
            (Screen::Library, _) => self.library_act(|c| c.act(action)),
            (Screen::Settings, _) => self.settings_act(|c| c.act(action)),
            (Screen::Recorder, _) => self.recorder_act(|c| c.act(action)),
            (Screen::Params, _) => self.params_act(|c| c.act(action)),
            (Screen::Setlist, _) => {
                let mut back = false;
                self.on_setlist(|s| back = s.act(action) == setlist::Outcome::Back);
                if back {
                    self.go(Screen::Home);
                }
            }
        }
    }

    /// What an action of the top bar said, in the Performance's name's place for a few seconds.
    fn say(&mut self, text: &str) {
        if let Some(ui) = self.ui() {
            ui.global::<Bar>().set_notice(text.into());
        }
        self.notice.start(slint::TimerMode::SingleShot, Duration::from_secs(4), later(|a| {
            if let Some(ui) = a.ui() {
                ui.global::<Bar>().set_notice(SharedString::new());
            }
        }));
    }

    /// The transport's answer or notification: the bar's tempo, and what quick settings shows of it.
    fn transport(&mut self, t: &Value) {
        self.tempo_known(t);
        if let Some(source) = t["clockSource"].as_str() {
            self.midi_clock = source == "midi";
        }
        self.show(|s| s.tempo = topbar::tempo(t))
    }

    /// The time in the bar, set again as it changes; no timer runs on what does not know the time.
    fn show_clock(&mut self) {
        let Some((text, next)) = topbar::clock(self.clock_source) else { return };
        if let Some(ui) = self.ui() {
            ui.global::<Bar>().set_clock(text.into());
        }
        self.clock.start(slint::TimerMode::SingleShot, next, later(App::show_clock));
    }

    /// `controls.changed` for the control popup (issue #513): the first message after subscribing carries every
    /// control and is not shown; after it, the last control that moved is shown with its name as the Controls
    /// screen names it (graph.get's `controls`, else its id) and its value as that screen shows it (a whole
    /// percent, src/row.rs `percent`), and the popup is hidden 1.5 s after the last move (the issue's number).
    fn shift_changed(&mut self, params: &Value) {
        let oct = params["octaveShift"].as_i64().unwrap_or(self.octave_shift);
        let tr = params["transposeShift"].as_i64().unwrap_or(self.transpose_shift);
        let oct_changed = oct != self.octave_shift;
        let tr_changed = tr != self.transpose_shift;
        self.octave_shift = oct;
        self.transpose_shift = tr;
        let pill = match (oct / 12, tr) {
            (0, 0) => String::new(),
            (o, 0) => format!("OCT {o:+}"),
            (0, t) => format!("TR {t:+}"),
            (o, t) => format!("OCT {o:+}  TR {t:+}"),
        };
        if let Some(ui) = self.ui() {
            ui.global::<Bar>().set_shift_pill(pill.into());
        }
        if (oct_changed || tr_changed) && self.popup_on {
            let (name, value, normalized) = if oct_changed {
                ("Octave", oct / 12, (oct + 36) as f32 / 72.0)
            } else {
                ("Transpose", tr, (tr + 12) as f32 / 24.0)
            };
            if let Some(ui) = self.ui() {
                let state = ui.global::<crate::ControlPopupState>();
                state.set_name(name.into());
                state.set_text(if value == 0 { "0".into() } else { format!("{value:+}").into() });
                state.set_value(normalized);
                state.set_ghost(-1.);
                state.set_open(true);
            }
            self.popup.start(slint::TimerMode::SingleShot, Duration::from_millis(1500), later(|a| a.hide_popup()));
        }
    }

    fn popup_changed(&mut self, params: &Value) {
        let moved = params["controls"].as_array().into_iter().flatten().filter_map(|c| Some((c["control"].as_u64()?, c["value"].as_f64().unwrap_or(0.))));
        let mut last = None;
        for (id, value) in moved {
            // The graph keeps each control's value current, for a knob that has yet to pick it up.
            if let Some(c) = self.last_graph["controls"].as_array_mut().into_iter().flatten().find(|c| c["id"].as_u64() == Some(id)) {
                c["value"] = json!(value);
            }
            last = Some((id, value));
        }
        if std::mem::take(&mut self.popup_first) {
            return;
        }
        if let Some((id, value)) = last {
            self.show_popup(id, value);
        }
    }

    /// `controllers` for the control popup (issue #897): a knob moved that has yet to reach its control's value shows the
    /// popup from its first move, the value where it is and a hollow handle where the knob is, until they meet.
    fn popup_waiting(&mut self, params: &Value) {
        let touches = params["touches"].as_u64().unwrap_or(0);
        let moved = self.popup_touches.replace(touches).is_some_and(|was| was != touches);
        self.popup_waits = params["waiting"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|w| w["kind"] == "control" && w["control"] == params["touched"])
            .and_then(|w| Some((w["id"].as_u64()?, w["position"].as_f64()?)));
        let value = |id: u64| self.last_graph["controls"].as_array().into_iter().flatten().find(|c| c["id"].as_u64() == Some(id)).and_then(|c| c["value"].as_f64());
        match self.popup_waits.filter(|_| moved).and_then(|(id, _)| Some((id, value(id)?))) {
            Some((id, value)) => self.show_popup(id, value),
            None => self.popup_ghost(), // picked up, or something else moved the value
        }
    }

    /// The popup's hollow handle: where the knob is while it waits to pick up the control shown.
    fn popup_ghost(&self) {
        let at = self.popup_waits.filter(|(id, _)| *id == self.popup_id).map_or(-1., |(_, at)| at as f32);
        if let Some(ui) = self.ui() {
            ui.global::<crate::ControlPopupState>().set_ghost(at);
        }
    }

    fn show_popup(&mut self, id: u64, value: f64) {
        if !self.popup_on {
            return;
        }
        let name = self
            .last_graph["controls"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c["id"].as_u64() == Some(id))
            .and_then(|c| c["name"].as_str())
            .filter(|n| !n.is_empty())
            .map_or_else(|| id.to_string(), String::from);
        // A control on one parameter (not modulating it) shows that parameter's own text; any other, a percent.
        let targets = self.last_graph["controls"].as_array().into_iter().flatten().find(|c| c["id"].as_u64() == Some(id)).and_then(|c| c["targets"].as_array());
        let param = targets.filter(|t| t.len() == 1).and_then(|t| t.first()).filter(|t| t["kind"] == "parameter" && t["relative"] != true).and_then(|t| Some((t["node"].as_u64()?, t["param"].as_u64()? as u32)));
        let same = param.is_some() && param == self.popup_param && id == self.popup_id;
        self.popup_id = id;
        self.popup_param = param;
        self.popup_ghost();
        if let Some(ui) = self.ui() {
            let state = ui.global::<crate::ControlPopupState>();
            state.set_name(name.into());
            if !same {
                // Until the parameter's own come, or kept from the last while the next is asked.
                state.set_value(value as f32);
                state.set_text(crate::row::percent(value).into());
            } else if self.popup_range().is_some_and(|r| !r.2) {
                state.set_value(value as f32);
            }
            state.set_open(true);
        }
        if param.is_some() {
            self.popup_again = true;
            self.popup_ask();
        }
        // Hidden 1.5 s after the last move (the issue's number), never before.
        self.popup.start(slint::TimerMode::SingleShot, Duration::from_millis(1500), later(|a| a.hide_popup()));
    }

    /// The popup parameter's minimum, maximum and whether it is stepped, from its node's list at the graph's revision.
    fn popup_range(&self) -> Option<(f64, f64, bool)> {
        let (node, param) = self.popup_param?;
        let (rev, list) = self.popup_ranges.get(&node)?;
        if *rev != self.popup_revision(node) {
            return None;
        }
        list.iter().find(|p| p.0 == param).map(|p| (p.1, p.2, p.3))
    }
    fn popup_revision(&self, node: u64) -> u64 {
        self.last_graph["nodes"].as_array().into_iter().flatten().find(|n| n["id"].as_u64() == Some(node)).and_then(|n| n["parameterRevision"].as_u64()).unwrap_or(0)
    }

    /// The next of the popup parameter's asks, one at a time: its node's list when not known, else its value.
    fn popup_ask(&mut self) {
        let Some((node, param)) = self.popup_param.filter(|_| self.popup_again) else { return };
        if self.client.waiting(|r| matches!(r, Request::Popup(_))).is_some() {
            return;
        }
        let rev = self.popup_revision(node);
        if self.popup_ranges.get(&node).is_none_or(|r| r.0 != rev) {
            self.send(Request::Popup(PopupAsk::List(node, rev)), "params.list", json!({"node": node}));
            return;
        }
        self.popup_again = false;
        self.send(Request::Popup(PopupAsk::Value(node, param)), "params.get", json!({"values": [{"node": node, "param": param}]}));
    }

    /// An answer to the popup's ask: a stepped parameter's bar at its step, the text as the plugin writes it.
    fn popup_reply(&mut self, ask: PopupAsk, result: Result<Value, Error>) {
        let Ok(r) = result else {
            self.popup_again = false; // no asking in a loop; the next move asks again
            return;
        };
        match ask {
            PopupAsk::List(node, rev) => {
                let list = r["parameters"].as_array().into_iter().flatten();
                let ranges = list.filter_map(|p| Some((p["id"].as_u64()? as u32, p["minimum"].as_f64()?, p["maximum"].as_f64()?, p["stepped"].as_bool().unwrap_or(false))));
                self.popup_ranges.insert(node, (rev, ranges.collect()));
            }
            PopupAsk::Value(node, param) if self.popup_param == Some((node, param)) => {
                if let Some(v) = r["values"].as_array().and_then(|v| v.first()).and_then(|v| v["value"].as_f64()) {
                    if let (Some((min, max, true)), Some(ui)) = (self.popup_range(), self.ui()) {
                        ui.global::<crate::ControlPopupState>().set_value(if max > min { ((v - min) / (max - min)) as f32 } else { 0. });
                    }
                    self.send(Request::Popup(PopupAsk::Text(node, param)), "params.text", json!({"node": node, "param": param, "value": v}));
                    return;
                }
            }
            PopupAsk::Text(node, param) if self.popup_param == Some((node, param)) => {
                if let (Some(t), Some(ui)) = (r["text"].as_str(), self.ui()) {
                    ui.global::<crate::ControlPopupState>().set_text(t.into());
                }
            }
            _ => {}
        }
        self.popup_ask();
    }

    /// The control popup is hidden (its 1.5 s are up, or the Settings' switch turned it off).
    fn hide_popup(&mut self) {
        self.popup.stop();
        if let Some(ui) = self.ui() {
            ui.global::<crate::ControlPopupState>().set_open(false);
        }
    }

    /// Whether `controls.changed` is subscribed now, asked again when the screen or the Settings' switch changed.
    fn subscribe_controls(&mut self) {
        self.set_controls_subscription(follows(self.screen, self.popup_on), false);
    }

    /// Subscribes to `controls.changed` (or ends it) when that is not what the engine has, or `fresh`: ends a
    /// subscription and subscribes again, as the engine sends everything only on the first message after
    /// subscribing. That first message is never shown by the popup.
    fn set_controls_subscription(&mut self, want: bool, fresh: bool) {
        if want == self.subscribed_controls && !(want && fresh) {
            return;
        }
        if want && self.subscribed_controls {
            self.send(Request::Subscribe, "unsubscribe", json!({"topics": ["controls.changed"]}));
        }
        self.subscribed_controls = want;
        self.popup_first = want;
        let method = if want { "subscribe" } else { "unsubscribe" };
        self.send(Request::Subscribe, method, json!({"topics": ["controls.changed"]}));
    }

    /// Play follows params.changed only while its controls panel shows a parameter's value (issue #513).
    fn follow_play_params(&mut self) {
        self.follow_params(self.screen == Screen::Play && self.play.follows_params() && self.switcher.is_none());
    }

    fn follow_params(&mut self, want: bool) {
        if want != self.play_params {
            self.play_params = want;
            self.send(Request::Subscribe, if want { "subscribe" } else { "unsubscribe" }, json!({"topics": ["params.changed"]}));
        }
    }

    /// The keyboard for the label of the control pressed on Play.
    fn ask_label(&mut self) {
        let (title, text) = self.play.label_prompt();
        self.open_keyboard(Screen::Play, &title, &text);
    }

    /// Whether the title is the Performance's name in a field (Play's): a stop of the bar's cursor, Save As New.
    fn pill_shown(&self) -> bool {
        self.screen == Screen::Play && !self.shown.performance.is_empty()
    }

    /// Whether the bar has a Back button: every screen but Home has somewhere to go back to, and so has Home while its apps are
    /// moved, and a sub window that takes the whole screen. In embedded mode Play is the root, so no Back there.
    fn back_shown(&self) -> bool {
        if self.embedded {
            return self.screen != Screen::Play || self.sub_shown.is_some();
        }
        self.screen != Screen::Home || self.home.arranging || self.sub_shown.is_some()
    }

    /// The title of the window over the screen, when one is open and takes the whole of it (subwindow.slint, #356): the
    /// bar's title then, over the one the actions reach (`act`'s order).
    fn sub_title(&self) -> Option<String> {
        let ui = self.ui()?;
        let title = if self.keyboard.is_some() {
            let keys = ui.global::<crate::KeyboardState>();
            if keys.get_keys_shown() {
                return None; // docked along the foot, the screen above it
            }
            keys.get_title()
        } else if self.piano_over() {
            return None;
        } else if self.question.is_some() {
            ui.global::<crate::NoticeState>().get_title()
        } else if self.menu.is_some() {
            ui.global::<MenuState>().get_title()
        } else if self.tempo.is_some() {
            "Tempo".into()
        } else if self.switcher.is_some() {
            "Open apps".into()
        } else {
            return None;
        };
        ui.invoke_takes_screen(false).then(|| title.to_string())
    }

    /// The bar follows a sub window that takes the whole screen: its title and Back, none of the screen's own actions.
    fn show_sub(&mut self) {
        let title = self.sub_title();
        if title != self.sub_shown {
            self.sub_shown = title;
            self.show_bar();
        }
    }

    /// The shortcuts the bar shows: those the user chose of the apps the profile offers.
    fn bar_shortcuts(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.shortcuts.iter().copied().filter(|id| self.home.offers(id))
    }

    /// The bar's icons as stops: Back where there is somewhere to go back to, Home but on Home, the open apps, each
    /// shortcut and the keys icon. A dimmed icon is no stop. In embedded mode: no Home or Apps icon.
    fn bar_icons(&self) -> usize {
        let keys = usize::from(self.screen_keys);
        if self.embedded {
            return usize::from(self.back_shown()) + self.bar_shortcuts().count() + keys;
        }
        usize::from(self.back_shown()) + usize::from(self.screen != Screen::Home) + 1 + self.bar_shortcuts().count() + keys
    }

    /// The keys icon's stop, after the shortcuts (#992), where the profile offers the playing keyboard.
    fn keys_stop(&self) -> Option<usize> {
        self.screen_keys.then(|| self.bar_icons() - 1)
    }

    /// The stops before the actions: the icons, then the Performance's name.
    fn bar_lead(&self) -> usize {
        self.bar_icons() + usize::from(self.pill_shown())
    }

    /// The stops the top bar's cursor visits: Back, Home, the open apps, the shortcuts, the Performance's name (Save As New) when it is the
    /// title, then each action, or "More" alone when the bar folds them into it, then Panic, then the tempo (its
    /// popup), and last the status marks (quick settings).
    fn bar_stops(&self) -> usize {
        2 + self.bar_lead() + if self.bar_more { 1.min(self.bar_list.len()) } else { self.bar_visible() + usize::from(self.bar_extra()) } + usize::from(self.tempo_shown())
    }

    /// Panic's stop (#960), the one before the tempo.
    fn panic_stop(&self) -> usize {
        self.bar_stops() - 2 - usize::from(self.tempo_shown())
    }

    /// The bar shows a tempo, a stop of its cursor: it opens the tempo popup.
    fn tempo_shown(&self) -> bool {
        !self.shown.tempo.is_empty()
    }

    /// The tempo's stop, the one before quick settings.
    fn tempo_stop(&self) -> Option<usize> {
        self.tempo_shown().then(|| self.bar_stops() - 2)
    }

    /// How many of the bar's actions are buttons (the menu-only ones come last).
    fn bar_visible(&self) -> usize {
        self.bar_list.iter().filter(|a| !a.menu_only).count()
    }

    /// The bar has actions only "More" holds, so it has a "More" button as well as its own.
    fn bar_extra(&self) -> bool {
        self.bar_list.iter().any(|a| a.menu_only)
    }

    /// The parts of the path of what is open, from the outermost: what the bar's title says. Play's is the
    /// Performance's name and scene.
    fn path(&self) -> Vec<String> {
        let part = |s: &mut Vec<String>, name: &str| s.push(if name.is_empty() { "Part".to_string() } else { name.to_string() });
        let ui = self.ui();
        let mut parts: Vec<String> = Vec::new();
        if let Some(title) = &self.sub_shown {
            return vec![title.clone()];
        }
        match self.screen {
            Screen::Home => {
                parts.push("Home".into());
                parts.extend(self.home.arranging.then(|| "Move apps".to_string()));
            }
            Screen::Setlist => {
                parts.push("Setlist".into());
                parts.extend(ui.as_ref().map(|u| u.global::<SetlistState>().get_name().to_string()));
            }
            Screen::Play => {
                let s = &self.shown;
                parts.push(if s.scene.is_empty() { s.performance.clone() } else { format!("{}  ·  {}", s.performance, s.scene) });
            }
            Screen::Chain | Screen::Sounds => {
                // The part, what the screen is, then the level open in it (the list's own title: a plugin, a lane, filters).
                let what = if self.screen == Screen::Chain { "Insert effects" } else { "Sound" };
                if let Some(ui) = &ui {
                    let state = ui.global::<PartState>();
                    part(&mut parts, state.get_name().as_str());
                    parts.push(what.to_string());
                    let title = state.get_title();
                    let level = title.strip_prefix("Sound: ").unwrap_or(title.as_str());
                    if !level.is_empty() && level != what {
                        parts.push(level.to_string());
                    }
                }
            }
            Screen::Scene => parts.extend(self.scene.path()),
            Screen::Params => {
                parts.push(self.edit.title(&self.last_graph));
                if !self.params.is_local() {
                    // In the title, as the bar's actions fold into "More" on a small screen.
                    let morph = self.params.morph_place().map_or(String::new(), |m| format!(" · {m}"));
                    parts.push(format!("{}{morph}", self.params.name()));
                }
            }
            Screen::Parts => parts.push("Parts".into()),
            Screen::Mixer => parts.extend(["Parts", "Mixer"].map(String::from)),
            Screen::Controls => parts.extend(["Parts", "Controls"].map(String::from)),
            Screen::Panel => parts.extend(["Parts", "Panel"].map(String::from)),
            Screen::Routing => parts.extend(["Parts", "Routing"].map(String::from)),
            Screen::Library => parts.extend(self.library.path()),
            Screen::Settings => parts.extend(self.settings.path()),
            Screen::Recorder => parts.extend(self.recorder.path()),
        }
        parts
    }

    /// What the screen shown offers the bar besides undo, redo and save.
    fn screen_tools(&self) -> Vec<topbar::Tool> {
        match self.screen {
            Screen::Setlist => self.setlist.bar_tools(),
            Screen::Routing => self.routing.bar_tools(),
            Screen::Mixer => self.mixer.bar_tools(),
            Screen::Panel => self.panel.bar_tools(),
            Screen::Chain => self.chain.bar_tools(),
            Screen::Params => self.params.bar_tools().into_iter().chain(self.edit.bar_tools()).chain(self.on_play_tool()).collect(),
            Screen::Library => self.library.bar_tools(),
            Screen::Settings => self.settings.bar_tools(),
            Screen::Recorder => self.recorder.bar_tools(),
            _ => vec![],
        }
    }

    /// The top bar: its title, Back, the actions for the screen shown and the cursor on them, each set only when it changed.
    fn show_bar(&mut self) {
        let learn = (self.screen == Screen::Play && self.play.can_learn()).then(|| self.play.learning());
        let tools = self.screen_tools();
        let mut tool_icons: Vec<i32> = tools.iter().map(|t| t.icon).collect();
        let mut list: Vec<topbar::Act> = tools.into_iter().enumerate().map(|(i, t)| topbar::Act { what: topbar::Do::Tool(i), label: t.label, enabled: t.enabled, on: t.on, menu_only: false }).collect();
        if has_actions(self.screen) {
            let then = topbar::then(self.screen == Screen::Play, matches!(self.screen, Screen::Parts | Screen::Mixer | Screen::Controls | Screen::Routing | Screen::Panel), learn);
            // The scene's setup needs a scene playing: none is (the engine says 0) after an undone `scenes.add` left none selected.
            let scene = self.last_graph["scenes"].as_array().is_some_and(|s| s.iter().any(|s| s["id"] == self.last_graph["scene"]));
            list.extend(topbar::actions(&self.history, then).into_iter().map(|(what, label, enabled)| topbar::Act { what, label, enabled: enabled && (what != topbar::Do::Scene || scene), on: false, menu_only: false }));
        }
        // Record and Capture, on every screen as the JUCE bar has them over every app: icons, and in More as words.
        // Not in embedded mode: the DAW has its own recording.
        if !self.embedded {
            let recording = self.shown.recording.clone();
            list.push(topbar::Act { what: topbar::Do::Record, label: if recording.is_some() { "Stop recording" } else { "Record" }.into(), enabled: true, on: recording.is_some(), menu_only: false });
            list.push(topbar::Act { what: topbar::Do::Capture, label: "Capture".into(), enabled: self.retro > 0., on: false, menu_only: false });
        }
        // Play view, New Performance and Reload fresh are only in "More", never buttons, whatever the width.
        if self.screen == Screen::Play {
            list.push(topbar::Act { what: topbar::Do::PlayView, label: "Play view".into(), enabled: true, on: false, menu_only: true });
        }
        if has_actions(self.screen) || (self.screen == Screen::Library && self.library.offers_new()) {
            list.push(topbar::Act { what: topbar::Do::New, label: "New Performance".into(), enabled: true, on: false, menu_only: true });
        }
        if has_actions(self.screen) {
            list.push(topbar::Act { what: topbar::Do::Reload, label: "Reload fresh".into(), enabled: true, on: false, menu_only: true });
        }
        if self.screen == Screen::Home {
            list.extend(self.home_menu());
        }
        // The switcher taking the screen has no header: its Clear all is the bar's one action, its cursor the switcher's (#969).
        let switcher = self.switcher.as_ref().filter(|_| self.sub_shown.is_some()).map(|s| (s.can_clear(), s.on_clear()));
        if let Some((enabled, _)) = switcher {
            list = vec![topbar::Act { what: topbar::Do::Tool(0), label: "Clear all".into(), enabled, on: false, menu_only: false }];
            tool_icons.clear();
        }
        self.bar_list = list;
        let path = topbar::path_options(&self.path());
        let sub = self.sub_shown.is_some();
        let (back, field, home) = (self.back_shown(), self.screen == Screen::Play && !sub, !self.embedded && self.screen != Screen::Home);
        let Some(ui) = self.ui() else { return };
        self.bar_more = ui.global::<Bar>().get_more() && !self.bar_list.is_empty();
        if self.bar_at.is_some_and(|a| a >= self.bar_stops()) {
            self.bar_at = None;
        }
        let lead = self.bar_lead();
        let more = self.bar_more;
        let rows: Vec<BarAction> = self
            .bar_list
            .iter()
            .enumerate()
            .filter(|(_, a)| !a.menu_only && (!sub || switcher.is_some()))
            .map(|(i, a)| BarAction {
                label: a.label.as_str().into(),
                enabled: a.enabled,
                cursor: !more && (self.bar_at == Some(i + lead) || switcher.is_some_and(|(_, on)| on)),
                on: a.on,
                icon: match a.what {
                    topbar::Do::Undo => topbar::icon::UNDO,
                    topbar::Do::Redo => topbar::icon::REDO,
                    topbar::Do::Save => topbar::icon::SAVE,
                    topbar::Do::Record => topbar::icon::RECORD,
                    topbar::Do::Capture => topbar::icon::CAPTURE,
                    topbar::Do::Tool(t) => tool_icons.get(t).copied().unwrap_or(0),
                    _ => 0,
                },
            })
            .collect();
        crate::setlist::update(&self.bar_rows, rows);
        ui.global::<crate::Theme>().set_bar_cursor(self.bar_at.is_some());
        let bar = ui.global::<Bar>();
        if self.shown_path != path {
            bar.set_path(slint::ModelRc::new(VecModel::from(path.iter().map(|p| SharedString::from(p.as_str())).collect::<Vec<_>>())));
            self.shown_path = path;
        }
        if bar.get_back() != back {
            bar.set_back(back);
        }
        if bar.get_title_field() != field {
            bar.set_title_field(field);
        }
        if bar.get_home_button() != home {
            bar.set_home_button(home);
        }
        let extra = self.bar_extra() && !sub;
        if bar.get_extra() != extra {
            bar.set_extra(extra);
        }
        bar.set_quick_cursor(self.bar_at == Some(self.bar_stops() - 1));
        bar.set_panic_cursor(self.bar_at == Some(self.panic_stop()));
        bar.set_more_cursor(self.bar_at == Some(lead + if more { 0 } else { self.bar_visible() }) && (more || extra));
        let on_back = back && self.bar_at == Some(0);
        if bar.get_back_cursor() != on_back {
            bar.set_back_cursor(on_back);
        }
        let on_tempo = self.bar_at.is_some() && self.bar_at == self.tempo_stop();
        if bar.get_tempo_cursor() != on_tempo {
            bar.set_tempo_cursor(on_tempo);
        }
        let on_home = home && self.bar_at == Some(usize::from(back));
        if bar.get_home_cursor() != on_home {
            bar.set_home_cursor(on_home);
        }
        if bar.get_embedded() != self.embedded {
            bar.set_embedded(self.embedded);
        }
        let shortcut_base = if self.embedded {
            usize::from(back)
        } else {
            let apps = usize::from(back) + usize::from(home);
            let on_apps = self.bar_at == Some(apps);
            if bar.get_apps_cursor() != on_apps {
                bar.set_apps_cursor(on_apps);
            }
            apps + 1
        };
        let here = crate::windows::app_of(self.screen);
        let shortcuts: Vec<crate::BarShortcut> = self
            .bar_shortcuts()
            .enumerate()
            .map(|(i, id)| {
                let (icon, app) = crate::home::APPS.iter().enumerate().find(|(_, a)| a.id == id).expect("a shortcut is an app of the shell's own");
                crate::BarShortcut { icon: icon as i32, label: app.name.into(), here: here == Some(id), cursor: self.bar_at == Some(shortcut_base + i) }
            })
            .collect();
        if bar.get_shortcuts().iter().ne(shortcuts.iter().cloned()) {
            bar.set_shortcuts(slint::ModelRc::new(VecModel::from(shortcuts)));
        }
        let keys = (self.screen_keys, self.piano.is_some(), self.bar_at.is_some() && self.bar_at == self.keys_stop());
        if (bar.get_keys_button(), bar.get_keys_open(), bar.get_keys_cursor()) != keys {
            bar.set_keys_button(keys.0);
            bar.set_keys_open(keys.1);
            bar.set_keys_cursor(keys.2);
        }
        let on_pill = self.pill_shown() && self.bar_at == Some(self.bar_icons());
        if bar.get_pill_cursor() != on_pill {
            bar.set_pill_cursor(on_pill);
        }
    }

    /// Does what stop `stop` of the bar does.
    fn bar_do(&mut self, stop: usize) {
        let back = usize::from(self.back_shown());
        if stop < back {
            return self.go_back();
        }
        if self.embedded {
            if let Some(id) = stop.checked_sub(back).and_then(|i| self.bar_shortcuts().nth(i)) {
                return self.open_shortcut(id);
            }
        } else {
            let home = usize::from(self.screen != Screen::Home);
            if stop < back + home {
                return self.bar_home();
            }
            if stop == back + home {
                return self.switch_apps();
            }
            if let Some(id) = stop.checked_sub(back + home + 1).and_then(|i| self.bar_shortcuts().nth(i)) {
                return self.open_shortcut(id);
            }
        }
        if Some(stop) == self.keys_stop() {
            if self.piano.is_none() {
                self.bar_at = None; // the keyboard opening takes the cursor
            }
            return self.toggle_piano();
        }
        if stop + 1 == self.bar_stops() {
            return self.quick_settings();
        }
        if self.pill_shown() && stop == self.bar_icons() {
            return self.save(true);
        }
        if Some(stop) == self.tempo_stop() {
            return self.open_tempo();
        }
        if stop == self.panic_stop() {
            return self.panic();
        }
        let lead = self.bar_lead();
        // "More" is the one stop when the bar is folded (a menu of the actions, those that cannot be done now dimmed), else the
        // stop after the buttons when some actions are menu-only (a menu of those).
        if self.bar_more || (self.bar_extra() && stop == lead + self.bar_visible()) {
            let all = self.bar_more;
            let items = self.bar_list.iter().enumerate().filter(|(_, a)| all || a.menu_only).map(|(i, a)| menu::Item { enabled: a.enabled, tick: (a.menu_only && a.on).then_some(true), ..menu::Item::choice(a.label.clone(), i) }).collect();
            self.open_menu(self.screen, "More", items);
            self.bar_menu = true;
            return;
        }
        let Some(act) = self.bar_list.get(stop - lead).cloned() else { return };
        if !act.enabled {
            // Capture is off while the buffer keeps nothing (issue #19): it says why, as the settings
            // row's info does, rather than doing nothing.
            if act.what == topbar::Do::Capture {
                self.say("Capture is off: the capture buffer keeps nothing");
            }
            return;
        }
        self.bar_run(act.what);
    }

    /// Does an action of the top bar.
    fn bar_run(&mut self, what: topbar::Do) {
        match what {
            topbar::Do::Undo | topbar::Do::Redo => {
                let method = if what == topbar::Do::Undo { "edit.undo" } else { "edit.redo" };
                self.send(Request::History(true), method, json!({}));
                // The values of a plugin page shown are read again behind it (in order on the same connection).
                if self.screen == Screen::Params {
                    self.on_params(|p| p.values_again());
                }
            }
            topbar::Do::Save => self.save(false),
            topbar::Do::Reload => self.send(Request::ReloadCheck, "performance.info", json!({})),
            // The Library's opening, whatever screen is shown: its question, its wait and its busy engine.
            topbar::Do::New => self.on_library(|l| l.new_performance(None)),
            topbar::Do::Record => match self.shown.recording.as_ref().map(|r| r.take) {
                Some(take) => self.send(Request::RecordDo("stop"), "record.stop", json!({"take": take})),
                None => self.send(Request::RecordDo("start"), "record.start", json!({})),
            },
            topbar::Do::Capture => {
                // The last 30 seconds at most, or what the buffer keeps; named for the Performance, as the reference does.
                let name = if self.performance_name.is_empty() { "Untitled".to_string() } else { self.performance_name.clone() };
                let seconds = self.retro.min(30.);
                self.send(Request::RecordDo("capture"), "record.start", json!({"name": format!("{name} capture"), "from": {"secondsAgo": seconds}}));
            }
            topbar::Do::Learn => self.on_play(|p| p.learn_toggle()),
            topbar::Do::PlayView => {
                self.bar_at = None; // the dial is on the screen at once after the choice
                let graph = &self.last_graph;
                let name = |node: u64| graph["nodes"].as_array()?.iter().find(|n| n["id"].as_u64() == Some(node))?["name"].as_str().map(String::from);
                let items = self.play.view_items(&name);
                self.open_menu(Screen::Play, "Play view", items);
            }
            topbar::Do::Edit => self.go(Screen::Parts),
            topbar::Do::Play => self.go(Screen::Play),
            topbar::Do::Tool(i) => self.run_tool(i),
            topbar::Do::Scene => {
                if let Some(id) = self.last_graph["scene"].as_u64() {
                    self.scene.open(id);
                    self.scene_from = Screen::Play;
                    self.go(Screen::Scene);
                }
            }
        }
    }

    /// The screen's own action `i` of the bar.
    fn run_tool(&mut self, i: usize) {
        if self.switcher.is_some() {
            return self.switcher_clear(); // the bar's one action while the switcher takes the screen
        }
        match self.screen {
            Screen::Home => self.home_tool(i),
            Screen::Setlist if i == 0 => self.go(Screen::Play),
            Screen::Setlist if i == 1 => self.on_setlist(setlist::Screen::toggle_editor),
            Screen::Setlist => self.on_setlist(setlist::Screen::update_tool),
            Screen::Routing => self.routing_act(|r| r.tap_tool(i as i32)),
            Screen::Mixer => self.on_mixer(|m| m.bar_tool(i)),
            Screen::Panel => self.on_panel(|p| p.bar_tool(i)),
            Screen::Chain => self.on_chain(chain::Screen::tool),
            Screen::Params => match i.checked_sub(self.params.bar_tools().len()) {
                Some(i) if i == self.edit.bar_tools().len() => {
                    if let Some(page) = self.params.page_name().map(String::from) {
                        let node = self.params.node();
                        self.on_play(|p| p.toggle_page(node, &page));
                    }
                }
                Some(i) => self.edit_tool(i),
                None => self.params_act(|p| p.tool(i)),
            },
            Screen::Library => self.library_act(|l| l.tool(i)),
            Screen::Settings => self.settings_act(|s| s.tool(i)),
            Screen::Recorder => self.recorder_act(|s| s.tool(i)),
            _ => {}
        }
    }

    fn bar_tap(&mut self, i: usize) {
        self.bar_at = None;
        let lead = self.bar_lead();
        self.bar_do(i + lead);
        self.show_bar();
    }

    fn bar_pill(&mut self) {
        self.bar_at = None;
        if self.pill_shown() {
            self.save(true);
        }
        self.show_bar();
    }

    /// Back on the bar, by touch or the dial: what the device's back button does too.
    fn bar_back(&mut self) {
        self.bar_at = None;
        // Back of a sub window that takes the whole screen is its Cancel: the screen behind is as it was left.
        if self.sub_shown.is_some() {
            return self.act(Action::Cancel(None));
        }
        self.go_back();
        self.show_bar();
    }

    /// The window was closed, or the desktop app is quitting: the UI ends once the open Performance's unsaved changes
    /// are saved or not wanted; Cancel, a failed save or a canceled name stays.
    fn quit_requested(&mut self) {
        if self.quit == Quit::Idle {
            self.quit = Quit::Reading;
            if !self.sent(Request::Quit, "performance.info", json!({})) {
                self.quit_now(); // no engine: nothing to save, and no answer would come
            }
        }
    }

    fn quit_now(&mut self) {
        self.close_piano();
        self.quit = Quit::Done;
        let _ = slint::quit_event_loop();
    }

    /// The answer to "Save changes before quitting?".
    fn quit_answered(&mut self, choice: Option<usize>) {
        match choice {
            Some(0) => {
                self.quit = Quit::Saving;
                self.save(false);
            }
            Some(1) => self.quit_now(),
            _ => self.quit = Quit::Idle,
        }
    }

    /// Save to the library, as the JUCE app does (LibraryPane.cpp, savePerformance): a Performance
    /// already in the library is saved over; else, or as new, the name is asked for on the keyboard.
    fn save(&mut self, as_new: bool) {
        if !as_new && !self.performance_id.is_empty() {
            return self.send_save(json!({}));
        }
        self.saving = Some(as_new);
        let title = if as_new { "Save As New: the Performance's name" } else { "Save: the Performance's name" };
        let name = self.performance_name.clone();
        self.open_keyboard(self.screen, title, &name);
    }

    fn send_save(&mut self, params: Value) {
        if !self.sent(Request::Save, "library.save", params) {
            self.quit = Quit::Idle; // no engine to save it: the window stays, and closing it again asks again
        }
    }

    /// An action while the top bar has the cursor: it moves along the stops (leaving past the
    /// last, back to the screen), Confirm does what the stop does, Cancel gives the cursor back.
    fn bar_act(&mut self, action: Action) {
        let stops = self.bar_stops() as i64;
        let at = self.bar_at.unwrap_or(0) as i64;
        let to = |by: i64| {
            let next = at + by;
            (0..stops).contains(&next).then_some(next as usize)
        };
        match action {
            Action::Move { by, .. } => self.bar_at = if by < 0 { to(by.into()).or(Some(0)) } else { to(by.into()) },
            Action::Arrow { dx, dy } => {
                let by = i64::from((dx + dy).signum());
                self.bar_at = if by < 0 { to(by).or(Some(0)) } else { to(by) };
            }
            Action::End(by) => self.bar_at = Some(if by < 0 { 0 } else { stops as usize - 1 }),
            Action::Page(_) => {}
            Action::Confirm(_) => {
                if let Some(at) = self.bar_at {
                    self.bar_do(at);
                }
            }
            Action::Reset => {}
            // Back in one step, as everywhere on a screen: the bar's Back and the device's back button do the same.
            Action::Cancel(_) => {
                self.bar_back();
                return;
            }
        }
        self.show_bar();
    }

    /// The cursor onto the top bar's actions, at the first stop or the last, when something asks
    /// for it: the third list pane (`move:2`), the Tab key, or the dial moving up out of the top
    /// of the screen's list. True when it did.
    fn bar_enter(&mut self, action: Action) -> bool {
        let first = match action {
            Action::Move { pane: Some(2..), by } => by >= 0,
            Action::Move { pane: None | Some(0), by } if by < 0 && self.at_top() => false,
            _ => return false,
        };
        // Up out of a screen is onto its last action; Panic, the tempo and quick settings are further.
        self.bar_at = Some(if first { 0 } else { self.panic_stop() - 1 });
        self.show_bar();
        true
    }

    /// The screen's cursor is on its first row: moving up leaves for the bar.
    fn at_top(&self) -> bool {
        match self.screen {
            Screen::Home => self.home.at_top(),
            Screen::Play => self.play.at_top(),
            Screen::Parts => self.parts.at_top(),
            Screen::Mixer => self.mixer.at_top(),
            Screen::Controls => self.controls.at_top(),
            Screen::Routing => self.routing.at_top(),
            Screen::Chain => self.chain.at_top(),
            Screen::Sounds => self.sounds.at_top(),
            Screen::Scene => self.scene.at_top(),
            Screen::Panel => self.panel.at_top(),
            Screen::Params if self.edit.has_focus() => self.edit.at_top(), // Part Edit's chain column has the dial
            Screen::Params => self.params.at_top(),
            Screen::Library => self.library.at_top(),
            Screen::Settings => self.settings.at_top(),
            Screen::Recorder => self.recorder.at_top(),
            Screen::Setlist => self.setlist.at_top(),
        }
    }

    /// Play's hint dismissed: kept in keyboard.txt.
    fn keep_hint_dismissed(&mut self) {
        if let Err(e) = crate::settings::dismiss_keyboard_hint() {
            eprintln!("oscairn-ui: cannot keep the hint dismissed: {e}");
        }
    }

    /// A tap on one of Play's hint links.
    fn hint_tap(&mut self, link: i32) {
        let mut outcome = play::Outcome::Stay;
        self.on_play(|p| outcome = p.tap_hint(link));
        match outcome {
            play::Outcome::Keys => self.open_piano(""),
            play::Outcome::Dismiss => self.keep_hint_dismissed(),
            _ => {}
        }
    }

    fn tap(&mut self, tile: i32) {
        if self.screen != Screen::Home {
            return;
        }
        let open = self.home.tap(tile.max(0) as usize);
        self.home_done();
        #[cfg(unix)]
        if let Some(id) = self.home.surface(tile.max(0) as usize).filter(|_| !self.home.arranging) {
            return self.compositor.show(id);
        }
        if let Some(app) = open {
            self.open(app);
        }
    }

    /// The shared scroll bar or a finger drag asks Home to start its view at tile `first` (a touch only: the cursor
    /// stays where it is).
    fn scroll_home(&mut self, first: i32) {
        if self.screen != Screen::Home {
            return;
        }
        self.home.scroll_to(first);
        self.show_home();
    }

    /// Whether `screen` shows lists, so a device's navigate controls navigate: Home's tiles and the Setlist's
    /// are; not where the knobs play what is shown (Play's knob row, a parameter page: its tiles by priority).
    fn shows_lists(&self, screen: Screen) -> bool {
        (screen != Screen::Params || self.params.lists() || self.params.is_local()) && !(screen == Screen::Play && self.play.plays_row())
    }

    /// The panel's button lamps `screen` wants lit or off, by the panel map's control names ("dec", "inc"), while it
    /// shows: only changes are asked for, and leaving a screen turns off what it lit.
    pub(crate) fn light(&mut self, screen: Screen, want: &[(&'static str, bool)]) {
        if screen != self.screen {
            return;
        }
        if let Some(params) = self.lamps.want(want) {
            self.send(Request::Lamps, "panel.lamps", params);
        }
    }

    /// Tells the engine whether the screen shows lists.
    fn send_view(&mut self) {
        let lists = self.wants_lists();
        self.view_lists = Some(lists);
        self.send(Request::View, "controllers.view", json!({"lists": lists}));
    }

    /// Lists are on screen: the screen's own, or a window over it that the knobs and the dial move in.
    fn wants_lists(&self) -> bool {
        self.keyboard.is_some() || self.question.is_some() || self.menu.is_some() || self.tempo.is_some() || self.switcher.is_some() || self.shows_lists(self.screen)
    }

    /// Tells the engine when a window opening over the screen, or closing, changed it.
    fn show_view(&mut self) {
        if self.view_lists.is_some_and(|told| told != self.wants_lists()) {
            self.send_view();
        }
    }

    /// Something for the Setlist screen, then what it asks the engine sent, and a dropdown's list it has ready opened.
    fn on_setlist(&mut self, f: impl FnOnce(&mut setlist::Screen)) {
        f(&mut self.setlist);
        for (request, method, params) in std::mem::take(&mut self.setlist.out) {
            self.send(Request::Setlist(request), method, params);
        }
        if let Some((title, items, at)) = self.setlist.take_menu() {
            self.open_menu(Screen::Setlist, &title, items);
            if let Some((_, m)) = self.menu.as_mut() {
                m.start(at);
            }
        }
        if let Some((title, text)) = self.setlist.prompt.take() {
            self.open_keyboard(Screen::Setlist, &title, &text);
            if let Some((_, k)) = self.keyboard.as_mut().filter(|_| self.setlist.asks_number()) {
                k.digits();
            }
        }
        if let Some((title, message, choices)) = self.setlist.take_notice() {
            self.open_notice(Screen::Setlist, &title, &message, &choices.iter().map(String::as_str).collect::<Vec<_>>());
        }
        // What it says (why a slot did not open) goes where the bar's actions say theirs, on any screen: a numbered button
        // opens a slot from all of them.
        if let Some(text) = self.setlist.said.take() {
            self.say(&text);
        }
        if self.setlist.take_choose() {
            self.library.pick_for_slot();
            self.go(Screen::Library);
        }
        if self.setlist.take_retry() {
            slint::Timer::single_shot(crate::client::BUSY_RETRY, later(|a| a.on_setlist(setlist::Screen::retry)));
        }
        self.follow();
        self.refresh_wait();
        // The bar's Edit shows whether editor mode is on, however it was changed (the editor's Done, EXIT).
        if self.screen == Screen::Setlist {
            self.show_bar();
        }
        if self.setlist.take_import() {
            self.library_for(Screen::Setlist, library::Screen::import_for);
        }
        // DEC and INC step the banks: lit where a bank lies that way (the engine does nothing for a map with no lamp for them).
        let (p, n) = self.setlist.banks_around();
        self.light(Screen::Setlist, &[("dec", p), ("inc", n)]);
    }

    /// Something for Play, then what it asks the engine sent.
    fn on_play(&mut self, f: impl FnOnce(&mut play::Screen)) {
        let strips = self.play.strips_shown();
        f(&mut self.play);
        if !strips && self.play.strips_shown() {
            self.wake_meters(); // they slept while the controls showed alone
        }
        self.follow_play_params();
        for (request, method, params) in std::mem::take(&mut self.play.out) {
            self.send(Request::Play(request), method, params);
        }
    }

    /// Something for the Part screen, then what it asks the engine sent.
    fn on_part<R>(&mut self, f: impl FnOnce(&mut part::Screen) -> R) -> R {
        let r = f(&mut self.part);
        for (request, method, params) in std::mem::take(&mut self.part.out) {
            self.send(Request::Part(request), method, params);
        }
        self.part_page();
        r
    }

    /// The PART page shown (#531): the part's settings given to it again, as they now are.
    fn part_page(&mut self) {
        if self.screen == Screen::Params && self.params.is_local() {
            let (list, values, texts, edited) = self.part.page();
            self.params.local(&list, &values, texts, edited, self.part.said());
            self.show_bar();
        }
    }

    /// A navigation action or tap for the Part screen, and where it takes the shell.
    fn part_act(&mut self, f: impl FnOnce(&mut part::Screen) -> part::Outcome) {
        match self.on_part(f) {
            part::Outcome::Removed => self.go(self.part_from),
            part::Outcome::Prompt(title, text) => self.open_keyboard(Screen::Params, &title, &text),
            part::Outcome::Chain => {
                self.chain.open(self.part.id());
                self.start_scan();
                self.go(Screen::Chain);
            }
            part::Outcome::Sound => {
                self.sounds.open(self.part.id());
                self.go(Screen::Sounds);
            }
            part::Outcome::Stay => {}
        }
    }

    /// Something for the Parts list, then what it asks the engine sent.
    fn on_parts<R>(&mut self, f: impl FnOnce(&mut parts::Screen) -> R) -> R {
        let r = f(&mut self.parts);
        for (request, method, params) in std::mem::take(&mut self.parts.out) {
            self.send(Request::Parts(request), method, params);
        }
        if self.screen == Screen::Parts {
            self.show_bar();
        }
        r
    }

    /// Something for the Mixer, then what it asks the engine sent.
    fn on_mixer<R>(&mut self, f: impl FnOnce(&mut mixer::Screen) -> R) -> R {
        let r = f(&mut self.mixer);
        for (request, method, params) in std::mem::take(&mut self.mixer.out) {
            self.send(Request::Mixer(request), method, params);
        }
        if self.screen == Screen::Mixer {
            self.show_bar();
        }
        r
    }

    /// Something for the Controls page, then what it asks the engine sent, and a menu it has ready opened.
    pub(crate) fn on_controls<R>(&mut self, f: impl FnOnce(&mut controls::Screen) -> R) -> R {
        let r = f(&mut self.controls);
        for (request, method, params) in std::mem::take(&mut self.controls.out) {
            self.send(Request::Controls(request), method, params);
        }
        if let Some((title, items)) = self.controls.take_menu() {
            self.open_menu(Screen::Controls, &title, items);
        }
        r
    }

    /// Something for Routing, then what it asks the engine sent, a menu it has ready opened, and the wires'
    /// meters' timer started or stopped as Meters is switched.
    fn on_routing<R>(&mut self, f: impl FnOnce(&mut routing::Screen) -> R) -> R {
        let was = self.routing.metering();
        let r = f(&mut self.routing);
        for (request, method, params) in std::mem::take(&mut self.routing.out) {
            self.send(Request::Routing(request), method, params);
        }
        if let Some((title, items)) = self.routing.take_menu() {
            self.open_menu(Screen::Routing, &title, items);
        }
        if self.screen == Screen::Routing {
            // Only the meters' toggle starts and stops the polling here: a start on every call would wake the
            // silent meters again at every changed status (the answers that say what the last said), and the shell
            // would never rest. Entering the screen starts them in `go`.
            if self.routing.metering() && !was && !self.meters.running() {
                self.start_meters(routing::METER_INTERVAL);
            } else if !self.routing.metering() && self.meters.running() {
                self.meters.stop();
            }
        }
        if self.screen == Screen::Routing {
            self.show_bar();
        }
        r
    }

    /// A navigation action or tap for Routing, and where it takes the shell.
    fn routing_act(&mut self, f: impl FnOnce(&mut routing::Screen) -> routing::Outcome) {
        match self.on_routing(f) {
            routing::Outcome::Back => self.go(Screen::Parts),
            routing::Outcome::OpenPart(id) => self.open_part(id),
            routing::Outcome::EditNode(part, node) => {
                self.open_part(part);
                self.edit.choose_node(Some(node));
                self.edit_show_chosen();
            }
            routing::Outcome::Keys(input) => self.open_piano(&input),
            routing::Outcome::Controls => self.go(Screen::Controls),
            routing::Outcome::AddPlugin => self.open_plugin_picker(Screen::Routing, library_glue::PluginPickTarget::Routing, "Add a plugin outside the parts", library::PluginKind::All),
            routing::Outcome::InsertPluginOnWire(wire_id, notes) => {
                let kind = if notes { library::PluginKind::MidiEffect } else { library::PluginKind::Effect };
                self.open_plugin_picker(Screen::Routing, library_glue::PluginPickTarget::RoutingWire(wire_id), "Insert plugin on wire", kind);
            }
            routing::Outcome::Stay => {}
        }
    }

    /// A navigation action or tap for the Controls page, and where it takes the shell.
    fn controls_act(&mut self, f: impl FnOnce(&mut controls::Screen) -> controls::Outcome) {
        match self.on_controls(f) {
            controls::Outcome::Back => self.go(Screen::Parts),
            controls::Outcome::Prompt(title, text) => self.open_keyboard(Screen::Controls, &title, &text),
            controls::Outcome::Stay => {}
        }
    }

    /// A menu over the screen `screen`, which gets what is chosen in it.
    fn open_menu(&mut self, screen: Screen, title: &str, items: Vec<menu::Item>) {
        self.bar_menu = false;
        self.play_output_menu = false;
        self.quick.clear();
        self.edit_adds.clear(); // an "+ Add" menu left open is not this one
        if let Some(ui) = self.ui() {
            self.menu = Some((screen, menu::Menu::open(&ui, title, items)));
        }
    }

    fn close_menu(&mut self) {
        self.bar_menu = false;
        self.play_output_menu = false;
        self.quick.clear();
        self.edit_adds.clear();
        if let Some((_, mut m)) = self.menu.take() {
            m.close();
        }
    }

    fn menu_act(&mut self, action: Action) {
        let outcome = self.menu.as_mut().map(|(_, m)| m.act(action));
        self.menu_outcome(outcome);
    }

    fn menu_tap(&mut self, row: i32) {
        let outcome = self.menu.as_mut().map(|(_, m)| m.tap(row));
        self.menu_outcome(outcome);
    }

    fn menu_back(&mut self) {
        let outcome = self.menu.as_mut().map(|(_, m)| m.back());
        self.menu_outcome(outcome);
    }

    fn menu_turn(&mut self, by: i32) {
        if let Some((_, m)) = self.menu.as_mut() {
            m.turn(by);
        }
    }

    /// The menu's scroll bar or a finger drag asked for the view starting at row `first`.
    fn menu_scroll_to(&mut self, first: i32) {
        if let Some((_, m)) = self.menu.as_mut() {
            m.scroll_to(first);
        }
    }

    fn menu_shown(&mut self) {
        if let Some((_, m)) = self.menu.as_mut() {
            m.show();
        }
    }

    /// What a menu came to: a choice goes to the screen that opened it, a close drops it.
    fn menu_outcome(&mut self, outcome: Option<menu::Outcome>) {
        match outcome {
            Some(menu::Outcome::Choose(id)) => {
                let screen = self.menu.take().map(|(s, _)| s);
                if std::mem::take(&mut self.bar_menu) {
                    if let Some(topbar::Act { what, enabled: true, .. }) = self.bar_list.get(id).cloned() {
                        self.bar_run(what);
                    }
                    self.show_bar();
                    return;
                }
                if let Some(what) = std::mem::take(&mut self.quick).get(id) {
                    return self.quick_do(*what);
                }
                if !self.edit_adds.is_empty() {
                    return self.edit_add(id);
                }
                if screen == Some(Screen::Play) {
                    if std::mem::take(&mut self.play_output_menu) {
                        self.on_play(|p| p.choose_output_mode(id));
                    } else {
                        let mut page = None;
                        self.on_play(|p| page = p.choose_view(id));
                        if let Some((node, page)) = page {
                            if self.play_open_node(node) {
                                self.on_params(|p| p.want_page(&page));
                            }
                        }
                    }
                }
                if screen == Some(Screen::Setlist) {
                    self.on_setlist(|s| s.chosen(id));
                }
                if screen == Some(Screen::Controls) {
                    self.on_controls(|c| c.chosen(id));
                }
                if screen == Some(Screen::Panel) {
                    self.on_panel(|p| p.chosen(id));
                }
                if screen == Some(Screen::Params) {
                    self.on_params(|p| p.chosen(id));
                }
                if screen == Some(Screen::Routing) {
                    self.routing_act(|r| r.chosen(id));
                }
                if screen == Some(Screen::Library) {
                    self.library_act(|l| l.chosen(id));
                }
                if screen == Some(Screen::Recorder) {
                    self.on_recorder(|s| s.chosen(id));
                }
                if screen == Some(Screen::Settings) {
                    self.settings_act(|s| {
                        s.chosen(id);
                        settings_app::Outcome::Stay
                    });
                }
            }
            Some(menu::Outcome::Close) => {
                self.menu = None;
                self.bar_menu = false;
                self.play_output_menu = false;
                self.quick.clear();
                self.edit_adds.clear();
            }
            _ => {}
        }
    }

    /// A navigation action or tap for the Parts list, and where it takes the shell.
    fn parts_act(&mut self, f: impl FnOnce(&mut parts::Screen) -> parts::Outcome) {
        match self.on_parts(f) {
            parts::Outcome::Back => self.go(Screen::Play),
            parts::Outcome::Open(id) => self.open_part(id),
            parts::Outcome::Routing(node) => {
                self.routing.opened();
                self.routing.choose_node(node);
                self.start_scan();
                self.go(Screen::Routing);
            }
            parts::Outcome::Page(parts::Page::Mixer) => self.go(Screen::Mixer),
            parts::Outcome::Ask(title, message, choices) => self.open_notice(Screen::Parts, &title, &message, &choices.iter().map(String::as_str).collect::<Vec<_>>()),
            parts::Outcome::Page(parts::Page::Missing) => {
                let names = self.parts.missing();
                self.library_for(Screen::Parts, |l| l.missing_for(names));
            }
            parts::Outcome::Page(parts::Page::Controls) => self.go(Screen::Controls),
            parts::Outcome::Page(parts::Page::Panel) => {
                self.panel.open();
                self.go(Screen::Panel);
            }
            parts::Outcome::Page(parts::Page::Routing) => {
                self.routing.opened();
                self.start_scan();
                self.go(Screen::Routing);
            }
            parts::Outcome::Stay => {}
        }
    }

    /// Something for the playing keyboard if it is open, then the notes it played sent.
    fn on_piano<R>(&mut self, f: impl FnOnce(&mut piano::Piano) -> R) -> Option<R> {
        let r = f(self.piano.as_mut()?);
        let out = std::mem::take(&mut self.piano.as_mut()?.out);
        for (method, params) in out {
            self.send(Request::Notes, method, params);
        }
        if self.piano.as_ref().is_some_and(|p| p.tapping()) && !self.piano_tap.running() {
            self.piano_tap.start(slint::TimerMode::SingleShot, piano::TAP, later(|a| a.piano_tap_end()));
        }
        Some(r)
    }

    fn piano_tap_end(&mut self) {
        self.on_piano(piano::Piano::tap_end);
    }

    /// The top bar's keys icon: the playing keyboard for the built-in keys opens, or closes with its notes let go.
    fn toggle_piano(&mut self) {
        if self.piano.is_some() {
            self.close_piano();
        } else {
            self.open_piano("");
        }
    }

    /// The playing keyboard for `input` (empty: the built-in keys): on a computer with windows in a wide window of its own,
    /// else a drawer along the foot of the current screen.
    fn open_piano(&mut self, input: &str) {
        self.close_piano(); // the notes of one open for another input let go
        if crate::windows::multi() && self.piano_window.is_none() {
            // Made outside this app's turn: a new shell's first layout calls back into the apps.
            let (id, input) = (self.id, input.to_string());
            slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                let made = crate::windows::piano_window(id);
                with_app(id, |a| {
                    a.piano_window = a.piano_window.take().or(made);
                    a.show_piano(&input);
                });
            });
            return;
        }
        self.show_piano(input);
    }

    /// The playing keyboard shown: in its window when there is one, else as a drawer.
    fn show_piano(&mut self, input: &str) {
        let Some(ui) = self.ui() else { return };
        self.close_piano();
        self.piano_popped = self.piano_window.is_some();
        let target = self.piano_window.as_ref().map_or(ui, |w| w.0.clone_strong());
        let mut piano = piano::Piano::open(&target, input, &Value::Null, &self.last_graph, self.piano_popped);
        let out = std::mem::take(&mut piano.out);
        self.piano = Some(piano);
        for (method, params) in out {
            self.send(Request::Notes, method, params);
        }
        self.sync_piano_window();
        self.send(Request::Keys, "session.status", json!({}));
        self.show_bar();
    }

    /// The on-screen keyboard offered or not (Settings, Start): off, its icon goes and an open one closes, its notes let go.
    fn offer_screen_keys(&mut self, on: bool) {
        if !on {
            self.close_piano();
        }
        self.screen_keys = on;
        self.bar_at = None; // the bar's stops changed
        self.routing.offer_keyboard(on);
        self.play.offer_keyboard(on, crate::settings::keyboard_hint_dismissed());
        self.show_bar();
    }

    /// The playing keyboard closes, every note it holds or sustains let go first; its window hides.
    fn close_piano(&mut self) {
        if self.piano.is_some() {
            self.on_piano(piano::Piano::release);
        }
        let was = self.piano.take().map(|mut p| p.close()).is_some();
        self.piano_tap.stop();
        self.piano_popped = false;
        self.sync_piano_window();
        if was {
            self.show_bar();
        }
    }

    /// The keyboard's window shown while the keyboard is open in it, else hidden: after this app's turn, as a window's
    /// events may call back into the apps, and as things then stand, so a close and an open in one turn leave it shown.
    fn sync_piano_window(&self) {
        if self.piano_window.is_none() {
            return;
        }
        let id = self.id;
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            let wanted = APPS.with(|a| a[id].try_borrow().ok().and_then(|a| a.as_ref().and_then(|a| a.piano_window.as_ref().map(|w| (w.0.clone_strong(), a.piano.is_some() && a.piano_popped)))));
            if let Some((w, on)) = wanted {
                crate::windows::show(&w, on);
            }
        });
    }

    /// A key typed in the keyboard's own window: a note of the typing row, else the cursor's (Escape closes it).
    fn piano_window_key(&mut self, text: &str, down: bool) -> bool {
        if self.on_piano(|p| p.typed(text, down)) == Some(true) {
            return true;
        }
        match nav::from_key(text).filter(|_| down) {
            Some(action) => {
                self.piano_act(action);
                true
            }
            None => false,
        }
    }

    fn piano_act(&mut self, action: Action) {
        if self.on_piano(|p| p.act(action)) == Some(piano::Outcome::Close) {
            self.close_piano();
        }
    }

    fn piano_control(&mut self, n: usize) {
        if self.on_piano(|p| p.tap_control(n)) == Some(piano::Outcome::Close) {
            self.close_piano();
        }
    }

    /// Something for the chain, then what it asks the engine sent.
    fn on_chain<R>(&mut self, f: impl FnOnce(&mut chain::Screen) -> R) -> R {
        let r = f(&mut self.chain);
        for (request, method, params) in std::mem::take(&mut self.chain.out) {
            self.send(Request::Chain(request), method, params);
        }
        if self.screen == Screen::Chain {
            self.show_bar();
        }
        r
    }

    fn on_sounds<R>(&mut self, f: impl FnOnce(&mut sounds::Screen) -> R) -> R {
        let r = f(&mut self.sounds);
        for (request, method, params) in std::mem::take(&mut self.sounds.out) {
            self.send(Request::Sounds(request), method, params);
        }
        if self.screen == Screen::Sounds {
            self.show_bar();
        }
        r
    }

    pub(crate) fn on_params<R>(&mut self, f: impl FnOnce(&mut params::Screen) -> R) -> R {
        let r = f(&mut self.params);
        if self.params.learning().is_some() && !self.learning.running() {
            self.learning.start(slint::TimerMode::Repeated, params::LEARN_INTERVAL, later(App::poll_learn));
        }
        if self.params.is_local() {
            // The PART page asks the engine nothing: the values it set are the part's edits (part/page.rs).
            let sets: Vec<(u32, f64)> = std::mem::take(&mut self.params.out)
                .into_iter()
                .filter(|o| o.0 == params::Request::Set)
                .flat_map(|o| o.2["values"].as_array().cloned().unwrap_or_default())
                .filter_map(|v| Some((v["param"].as_u64()? as u32, v["value"].as_f64()?)))
                .collect();
            if !sets.is_empty() {
                self.part_act(|p| p.page_set(&sets));
            }
            if self.screen == Screen::Params {
                self.show_bar();
            }
            return r;
        }
        for (request, method, params) in std::mem::take(&mut self.params.out) {
            self.send(Request::Params(request), method, params);
        }
        if let Some((title, items)) = self.params.take_menu() {
            self.open_menu(Screen::Params, &title, items);
        }
        // A press on an item picker: the Library's list for its type over the page (library/pick.rs).
        if let Some(pick) = self.params.take_pick() {
            self.library.pick(pick);
            self.go(Screen::Library);
        }
        if self.screen == Screen::Params {
            self.show_bar();
        }
        r
    }

    /// While an end is learned, the keys held are asked for (`session.status`); then no more.
    fn poll_learn(&mut self) {
        if self.params.learning().is_none() {
            self.learning.stop();
        } else if self.params.ask_held() {
            self.send(Request::Params(params::Request::Held), "session.status", json!({}));
        }
    }

    /// A plugin's page, from the chain or Part Edit, which Back returns to.
    fn open_params(&mut self, node: u64, name: &str, from: Screen) {
        self.params_from = from;
        self.params.open(node, name);
        self.params.set_part(self.edit.part);
        self.params.graph(&self.last_graph);
        self.params_plugin(node);
        self.on_play(play::Screen::ask_pages);
        self.go(Screen::Params);
    }

    /// What the page reads of its plugin in the graph.
    fn params_plugin(&mut self, node: u64) {
        let found = self.last_graph["nodes"].as_array().and_then(|n| n.iter().find(|n| n["id"].as_u64() == Some(node)));
        self.params.set_shared(found.is_some_and(|n| n["shared"].is_object()));
        // Its layout files, beside its build on this machine (RFC 0048 tier 2), its id's own in a bundle of several; none:
        // the generated editor.
        let plugin = found.map(|n| &n["plugin"]);
        let id = plugin.and_then(|p| p["id"].as_str()).unwrap_or_default();
        self.params.set_layouts(plugin.and_then(|p| p["path"].as_str()).map(|b| crate::plugin_layout::files(b, id)).unwrap_or_default());
        // Its widgets' files are under that folder's widgets/, compiled once per plugin version (RFC 0051).
        let text = |k: &str| plugin.and_then(|p| p[k].as_str()).unwrap_or_default().to_string();
        self.params.set_plugin(id, &text("version"), plugin.and_then(|p| p["path"].as_str()).map(|b| crate::plugin_layout::folder(b, id)));
        // Its own UI, if its package declares one: the page picks between it and the generated editor (RFC 0048 step 3).
        self.send(Request::Params(params::Request::OwnUi(node)), "window.info", json!({"node": node}));
    }

    fn chain_act(&mut self, f: impl FnOnce(&mut chain::Screen) -> chain::Outcome) {
        match self.on_chain(f) {
            chain::Outcome::Back => self.edit_chain_back(),
            chain::Outcome::Params(node, name) => self.edit_open_node(node, &name, Screen::Chain),
            chain::Outcome::Routing(node) => {
                self.routing.opened();
                self.routing.choose_node(node);
                self.start_scan();
                self.go(Screen::Routing);
            }
            chain::Outcome::SceneControls(node) => {
                self.scene.open_plugin(node, &self.last_graph);
                self.scene_from = Screen::Chain;
                self.go(Screen::Scene);
            }
            chain::Outcome::Source => {
                self.library.source();
                self.go(Screen::Library);
                self.library_from = Some(Screen::Chain);
            }
            chain::Outcome::Prompt(title, text) => self.open_keyboard(Screen::Chain, &title, &text),
            chain::Outcome::Stay => {}
        }
    }

    fn sounds_act(&mut self, f: impl FnOnce(&mut sounds::Screen) -> sounds::Outcome) {
        match self.on_sounds(f) {
            sounds::Outcome::Back => self.edit_show_chosen(),
            sounds::Outcome::Prompt(title, text) => self.open_keyboard(Screen::Sounds, &title, &text),
            sounds::Outcome::Stay => {}
        }
    }

    fn on_scene<R>(&mut self, f: impl FnOnce(&mut scene::Screen) -> R) -> R {
        let r = f(&mut self.scene);
        for (request, method, params) in std::mem::take(&mut self.scene.out) {
            self.send(Request::Scene(request), method, params);
        }
        if self.screen == Screen::Scene {
            self.show_bar();
        }
        r
    }

    fn scene_act(&mut self, f: impl FnOnce(&mut scene::Screen) -> scene::Outcome) {
        match self.on_scene(f) {
            scene::Outcome::Back => self.go(self.scene_from),
            scene::Outcome::Prompt(title, text) => self.open_keyboard(Screen::Scene, &title, &text),
            scene::Outcome::Stay => {}
        }
    }

    /// Something for the Panel screen, then what it asks the engine sent.
    fn on_panel<R>(&mut self, f: impl FnOnce(&mut panel::Screen) -> R) -> R {
        let r = f(&mut self.panel);
        for (request, method, params) in std::mem::take(&mut self.panel.out) {
            self.send(Request::Panel(request), method, params);
        }
        if let Some((title, items)) = self.panel.take_menu() {
            self.open_menu(Screen::Panel, &title, items);
        }
        if self.screen == Screen::Panel {
            self.show_bar();
        }
        r
    }

    fn panel_act(&mut self, f: impl FnOnce(&mut panel::Screen) -> panel::Outcome) {
        if self.on_panel(f) == panel::Outcome::Back {
            self.go(Screen::Parts);
        }
    }

    fn params_act(&mut self, f: impl FnOnce(&mut params::Screen) -> params::Outcome) {
        match self.on_params(f) {
            params::Outcome::Back if self.params_from == Screen::Chain => self.go(Screen::Chain),
            params::Outcome::Back => self.edit_back(),
            params::Outcome::Prompt(title, text) => self.open_keyboard(Screen::Params, &title, &text),
            params::Outcome::Stay => {}
        }
    }

    /// The list screen shown, laid out again for the rows its window now holds.
    fn refit(&mut self) {
        match self.screen {
            Screen::Chain => self.on_chain(chain::Screen::shown),
            Screen::Sounds => self.on_sounds(sounds::Screen::shown),
            Screen::Scene => self.on_scene(scene::Screen::shown),
            Screen::Panel => self.on_panel(panel::Screen::shown),
            Screen::Mixer => self.on_mixer(mixer::Screen::shown),
            Screen::Controls => self.on_controls(controls::Screen::shown),
            Screen::Routing => self.on_routing(routing::Screen::shown),
            Screen::Library => self.on_library(library::Screen::show),
            Screen::Settings => self.on_settings(settings_app::Screen::show),
            Screen::Recorder => self.on_recorder(recorder::Screen::show),
            _ => {}
        }
    }

    /// Back, from anywhere on a screen, whatever its cursor or a value being changed is doing: one step up the
    /// path the bar's title shows. The bar's Back button, the Escape key and a device's back button (the profile's
    /// panel map says which control is `cancel`) all come here. A screen's own list (the Part's devices, a
    /// dropdown, a chain's lane) closes or goes up first; a menu or a keyboard over the screen is closed by
    /// `act` before it gets here.
    fn go_back(&mut self) {
        match self.screen {
            Screen::Home if self.home.arranging => {
                self.home.act(Action::Cancel(None));
                self.home_done();
            }
            Screen::Home => {}
            Screen::Setlist if self.setlist.panel_open() => self.on_setlist(setlist::Screen::close_panel),
            Screen::Setlist if self.setlist.editing() => self.on_setlist(setlist::Screen::back_editor),
            Screen::Setlist => self.go(Screen::Home),
            // Play is a DAW editor's root: Back there is Play's own, ending a master change, Learn and its cursors (#969).
            Screen::Play if self.embedded => self.on_play(|p| _ = p.act(Action::Cancel(None))),
            Screen::Play => self.go(self.play_from),
            Screen::Params if self.edit.has_focus() => self.go(self.part_from),
            Screen::Parts => self.go(Screen::Play),
            Screen::Mixer | Screen::Controls | Screen::Routing | Screen::Panel => self.go(Screen::Parts),
            Screen::Chain => self.chain_act(|c| c.back()),
            Screen::Sounds => self.sounds_act(|c| c.back()),
            Screen::Scene => self.scene_act(|c| c.back()),
            Screen::Library => self.library_act(|l| l.back()),
            Screen::Settings => self.settings_act(|s| s.back()),
            Screen::Recorder => self.recorder_act(|s| s.back()),
            Screen::Params => self.params_act(|p| p.back()),
        }
    }

    fn list_tap(&mut self, i: i32) {
        match self.screen {
            Screen::Chain => self.chain_act(|c| c.tap(i)),
            Screen::Sounds => self.sounds_act(|c| c.tap(i)),
            Screen::Scene => self.scene_act(|c| c.tap(i)),
            Screen::Panel => self.panel_act(|c| c.tap(i)),
            Screen::Library => self.library_act(|c| c.tap(i)),
            Screen::Settings => self.settings_act(|c| c.tap(i)),
            Screen::Recorder => self.recorder_act(|c| c.tap(i)),
            _ => {}
        }
    }

    fn list_step(&mut self, i: i32, by: i32) {
        match self.screen {
            Screen::Chain => self.on_chain(|c| c.step_row(i, by)),
            Screen::Sounds => self.on_sounds(|c| c.step_row(i, by)),
            Screen::Scene => self.on_scene(|c| c.step_row(i, by)),
            Screen::Panel => self.on_panel(|c| c.step_row(i, by)),
            Screen::Library => self.on_library(|c| c.step_row(i, by)),
            Screen::Settings => self.on_settings(|c| c.step_row(i, by)),
            Screen::Recorder => self.on_recorder(|c| c.step_row(i, by)),
            _ => {}
        }
    }

    /// The scroll bar's request: the list's view starts at row `first`.
    fn list_scroll_to(&mut self, first: i32) {
        match self.screen {
            Screen::Chain => self.on_chain(|c| c.scroll_to(first)),
            Screen::Sounds => self.on_sounds(|c| c.scroll_to(first)),
            Screen::Scene => self.on_scene(|c| c.scroll_to(first)),
            Screen::Panel => self.on_panel(|c| c.scroll_to(first)),
            Screen::Library => self.on_library(|c| c.scroll_to(first)),
            Screen::Settings => self.on_settings(|c| c.scroll_to(first)),
            Screen::Recorder => self.on_recorder(|c| c.scroll_to(first)),
            _ => {}
        }
    }

    fn list_scroll(&mut self, by: i32) {
        match self.screen {
            Screen::Chain => self.on_chain(|c| c.scroll_info(by)),
            Screen::Sounds => self.on_sounds(|c| c.scroll_info(by)),
            Screen::Scene => self.on_scene(|c| c.scroll_info(by)),
            Screen::Panel => self.on_panel(|c| c.scroll_info(by)),
            Screen::Library => self.on_library(|c| c.scroll_info(by)),
            Screen::Settings => self.on_settings(|c| c.scroll_info(by)),
            Screen::Recorder => self.on_recorder(|c| c.scroll_info(by)),
            _ => {}
        }
    }

    /// The plugin scanner, started the first time the chain is opened (it runs the helper on every
    /// plugin file, off the UI thread), its answer fanned out to every active window.
    fn start_scan(&mut self) {
        if self.scan_started {
            return;
        }
        self.scan_started = true;
        let generation = SCAN_GENERATION.get().wrapping_add(1);
        SCAN_GENERATION.set(generation);
        let post = poster();
        let (dirs, helper) = (crate::scan::plugin_dirs(PLUGIN_DIR.with(|d| d.borrow().clone()).as_deref()), crate::scan::scanner());
        std::thread::spawn(move || {
            let found = crate::scan::scan_dirs(&dirs, &helper, crate::scan::TIMEOUT);
            post(Box::new(move || deliver_scan(generation, found)));
        });
    }

    /// Re-run the plugin scanner after a package install or uninstall (#1008) so newly installed
    /// or removed `.olib` plugins appear in Part Edit and Routing across all windows without restarting.
    pub(super) fn rescan_plugins(&mut self) {
        self.scan_started = false;
        self.start_scan();
    }

    /// The on-screen keyboard over `screen`, which asked for text.
    fn open_keyboard(&mut self, screen: Screen, title: &str, text: &str) {
        if let Some(ui) = self.ui() {
            self.keyboard = Some((screen, keyboard::Keyboard::open(&ui, title, text, self.text_on_screen)));
        }
    }

    /// An action for the keyboard while it is open: Done hands the text to the screen that asked, Cancel closes it.
    fn keyboard_act(&mut self, action: Action) {
        let outcome = self.keyboard.as_mut().map(|(_, k)| k.act(action));
        self.keyboard_outcome(outcome);
    }

    /// A key pressed by touch types at once; Del, Left and Right go on while it is held (450 ms, then every 70 ms).
    fn keyboard_press(&mut self, i: i32) {
        let i = i.max(0) as usize;
        let outcome = self.keyboard.as_mut().map(|(_, k)| k.tap(i));
        let repeats = self.keyboard.as_ref().is_some_and(|(_, k)| k.repeats(i));
        self.keyboard_outcome(outcome);
        if repeats {
            self.repeat.start(slint::TimerMode::SingleShot, Duration::from_millis(450), later(|a| a.keyboard_repeat()));
        }
    }

    fn keyboard_repeat(&mut self) {
        if let Some((_, k)) = self.keyboard.as_mut() {
            k.repeat();
            self.repeat.start(slint::TimerMode::Repeated, Duration::from_millis(70), later(|a| a.keyboard_repeat()));
        } else {
            self.repeat.stop();
        }
    }

    fn keyboard_outcome(&mut self, outcome: Option<keyboard::Outcome>) {
        let typed = match outcome {
            None | Some(keyboard::Outcome::Typing) => return,
            Some(keyboard::Outcome::Accept(text)) => Some(text),
            Some(keyboard::Outcome::Cancel) => None,
        };
        let Some((screen, k)) = self.keyboard.take() else { return };
        self.repeat.stop();
        k.close();
        if let Some(as_new) = self.saving.take() {
            // Save's name, the JUCE way: a blank name keeps the Performance's own.
            if typed.is_none() {
                self.quit = Quit::Idle; // the name canceled: the window stays
            }
            if let Some(name) = typed.map(|t| t.trim().to_string()) {
                let mut params = json!({"new": as_new});
                if !name.is_empty() {
                    params["name"] = json!(name);
                }
                self.send_save(params);
            }
            return;
        }
        if self.tempo.is_some() {
            return self.on_tempo(|t| typed.iter().for_each(|text| t.entered(text)));
        }
        match (screen, typed) {
            (Screen::Play, Some(text)) => self.on_play(|p| p.labeled(&text)),
            // The PART page asks for the part's name only.
            (Screen::Params, Some(text)) if self.params.is_local() => self.on_part(|p| p.entered(&text)),
            (Screen::Controls, Some(text)) => self.on_controls(|p| p.entered(&text)),
            (Screen::Controls, None) => self.on_controls(controls::Screen::not_entered),
            (Screen::Chain, Some(text)) => self.on_chain(|c| c.entered(&text)),
            (Screen::Chain, None) => self.on_chain(chain::Screen::not_entered),
            (Screen::Sounds, Some(text)) => self.on_sounds(|p| p.entered(&text)),
            (Screen::Sounds, None) => self.on_sounds(sounds::Screen::not_entered),
            (Screen::Scene, Some(text)) => self.on_scene(|p| p.entered(&text)),
            (Screen::Scene, None) => self.on_scene(scene::Screen::not_entered),
            (Screen::Library, Some(text)) => self.on_library(|p| p.entered(&text)),
            (Screen::Library, None) => self.on_library(library::Screen::not_entered),
            (Screen::Setlist, Some(text)) => self.on_setlist(|s| s.entered(&text)),
            (Screen::Setlist, None) => self.on_setlist(setlist::Screen::not_entered),
            (Screen::Settings, Some(text)) => self.on_settings(|p| p.entered(&text)),
            (Screen::Settings, None) => self.on_settings(settings_app::Screen::not_entered),
            (Screen::Recorder, Some(text)) => self.on_recorder(|p| p.entered(&text)),
            (Screen::Recorder, None) => self.on_recorder(recorder::Screen::not_entered),
            (Screen::Params, Some(text)) => self.on_params(|p| p.entered(&text)),
            (Screen::Params, None) => self.on_params(params::Screen::not_entered),
            _ => {}
        }
    }

    /// Part Edit on the part whose chain holds plugin `node`, its page in the pane, Back returning to Play; false when no
    /// part holds it.
    fn play_open_node(&mut self, node: u64) -> bool {
        let parts: Vec<u32> = self.last_graph["parts"].as_array().into_iter().flatten().filter_map(|p| p["id"].as_u64()).map(|i| i as u32).collect();
        let Some((part, tile)) = parts.into_iter().find_map(|part| crate::edit::tiles(&self.last_graph, part).into_iter().find(|t| t.node != 0 && t.node == node).map(|t| (part, t))) else { return false };
        self.part_from = Screen::Play;
        self.edit_open(part);
        self.edit_open_node(tile.node, &tile.name, Screen::Params);
        true
    }

    /// The standalone opens on its plugin's own page (RFC 0048 step 11): the first instrument the graph has, once, from Play.
    fn open_pinned_plugin(&mut self) {
        if !self.open_plugin || self.screen != Screen::Play {
            return;
        }
        let first = self.last_graph["parts"].as_array().into_iter().flatten().filter_map(|p| p["id"].as_u64()).find_map(|part| crate::edit::tiles(&self.last_graph, part as u32).into_iter().find(|t| t.kind == crate::edit::Kind::Instrument));
        if let Some(tile) = first {
            self.open_plugin = false;
            self.play_open_node(tile.node);
        }
    }

    /// The plugin page's "On Play" (#513): shown where the page has a name to keep, lit while Play offers it.
    fn on_play_tool(&self) -> Option<topbar::Tool> {
        let page = self.params.page_name().filter(|_| self.params.node() != 0)?;
        Some(topbar::Tool { on: self.play.offers_page(self.params.node(), page), ..topbar::Tool::new("On Play") })
    }

    /// A part selected in Play: its settings.
    fn open_part(&mut self, id: u32) {
        self.part_from = if matches!(self.screen, Screen::Parts | Screen::Routing) { self.screen } else { Screen::Play };
        self.edit_open(id);
    }

    /// Previous and Next show on Play while the Performance open is the setlist's slot playing.
    fn follow(&mut self) {
        let on = !self.performance_id.is_empty() && self.setlist.playing() == Some(self.performance_id.as_str());
        self.play.follow(on);
    }

    /// Starts asking the meters of the screen shown every `every`, awake.
    fn start_meters(&mut self, every: Duration) {
        self.meter_every = every;
        self.meters_asleep = false;
        self.quiet_since = None;
        self.meters.start(slint::TimerMode::Repeated, every, later(|a| a.poll_meters()));
    }

    /// Part Edit's chain column is drawn: the PART page or a plugin's, with the part's tiles (shell.slint's
    /// `part-edit`).
    fn part_edit_shown(&self) -> bool {
        self.screen == Screen::Params && !self.edit.tiles.is_empty()
    }

    /// Whether the screen shown draws meters.
    fn meters_shown(&self) -> bool {
        match self.screen {
            Screen::Play | Screen::Parts | Screen::Mixer => true,
            Screen::Routing => self.routing.metering(),
            Screen::Params => self.part_edit_shown(),
            _ => false,
        }
    }

    /// Something that may sound or move a meter happened (a key held, a change, a request that plays, the transport):
    /// the meters are asked again, from now, and while the answers carry a signal and for QUIET_AFTER after the last.
    fn wake_meters(&mut self) {
        self.quiet_since = None;
        if self.meters_asleep && self.meters_shown() {
            self.start_meters(self.meter_every);
        }
    }

    /// An answer of the meters: silence for QUIET_AFTER stops the asking (nothing at rest costs a request) until
    /// something wakes it. A transport that plays is never silent: a sequence may sound at any time.
    fn meters_answered(&mut self, signal: bool) {
        if signal || self.playing {
            self.quiet_since = None;
            return;
        }
        let since = *self.quiet_since.get_or_insert_with(Instant::now);
        if since.elapsed() >= QUIET_AFTER && self.meters.running() {
            self.meters.stop();
            self.meters_asleep = true;
        }
    }

    /// The meters, asked unless the last answer is still out: a slow engine never piles them up.
    fn poll_meters(&mut self) {
        match self.screen {
            Screen::Play if !self.play.strips_shown() => {
                // Play shows its controls alone: asleep until what wakes them, when the strips may show again.
                self.meters.stop();
                self.meters_asleep = true;
            }
            Screen::Play => {
                if self.client.waiting(|r| matches!(r, Request::Play(play::Request::Meters))).is_none() {
                    self.send(Request::Play(play::Request::Meters), "parts.meters", json!({}));
                }
            }
            Screen::Routing => {
                if self.client.waiting(|r| matches!(r, Request::Routing(routing::Request::Meters))).is_none() {
                    self.send(Request::Routing(routing::Request::Meters), "wires.meters", json!({}));
                }
            }
            Screen::Mixer => {
                if self.client.waiting(|r| matches!(r, Request::Mixer(mixer::Request::Meters))).is_none() {
                    self.send(Request::Mixer(mixer::Request::Meters), "parts.meters", json!({}));
                }
            }
            Screen::Parts => {
                if self.client.waiting(|r| matches!(r, Request::Parts(parts::Request::Meters))).is_none() {
                    self.send(Request::Parts(parts::Request::Meters), "parts.meters", json!({}));
                }
            }
            Screen::Params if self.part_edit_shown() => {
                if self.client.waiting(|r| matches!(r, Request::Parts(parts::Request::Meters))).is_none() {
                    self.send(Request::Parts(parts::Request::Meters), "parts.meters", json!({}));
                }
            }
            _ => {
                self.meters.stop();
            }
        }
    }

    fn go(&mut self, screen: Screen) {
        self.go_inner(screen, false);
    }

    /// Back or Picked from the open item picker: keep the Params return stop.
    fn go_picker_return(&mut self) {
        self.go_inner(Screen::Params, true);
    }

    fn go_inner(&mut self, screen: Screen, picker_return: bool) {
        // A DAW's editor is one Performance (#954): what is the standalone app's goes to Play.
        let screen = if self.embedded && !embedded_screen(screen) && !(self.standalone && screen == Screen::Settings) { Screen::Play } else { screen };
        // Multi-window mode: another app's screen shows in that app's window (one opened to choose for this one stays over it).
        let for_slot = self.library.picking_for_slot();
        let picker = screen == Screen::Library && (for_slot || self.library.picking().is_some() || self.library.picking_plugin().is_some() || self.library.sourcing());
        if !picker && crate::windows::elsewhere(self.id, screen) {
            return;
        }
        // A drawer goes with its screen; the keyboard's own window stays, unless its app window closes (Home hides it).
        if !self.piano_popped || (self.id > 0 && screen == Screen::Home) {
            self.close_piano();
        }
        self.close_menu();
        self.close_notice();
        self.close_switcher();
        self.close_tempo();
        if let Some((_, k)) = self.keyboard.take() {
            self.repeat.stop();
            k.close();
            if self.saving.take().is_some() && self.quit == Quit::Saving {
                self.quit = Quit::Idle; // the name never given: the window stays
            }
            self.on_sounds(sounds::Screen::not_entered);
            self.on_library(library::Screen::not_entered);
            self.on_settings(settings_app::Screen::not_entered);
            self.on_recorder(recorder::Screen::not_entered);
        }
        if self.screen != screen {
            if self.screen == Screen::Recorder {
                self.on_recorder(recorder::Screen::hidden);
            }
            if self.screen == Screen::Settings {
                self.on_settings(settings_app::Screen::hidden);
            }
            if self.screen == Screen::Library {
                if !picker_return {
                    self.on_params(params::Screen::cancel_pick_return);
                }
                self.library_from = None;
                self.plugin_pick_for = None;
                self.on_library(library::Screen::hidden);
                if for_slot && screen != Screen::Setlist {
                    self.on_setlist(setlist::Screen::hidden); // it was still behind the picker
                }
            }
            self.follow_params(false);
            // A cursor drops when its screen goes, as on focus loss in the JUCE lists.
            self.home.arrange(false);
            self.home.clear_cursor();
            self.show_home();
            if self.screen == Screen::Setlist && !(for_slot && screen == Screen::Library) {
                self.on_setlist(setlist::Screen::hidden);
            }
            if self.screen == Screen::Play {
                self.play.hidden();
            }
            if matches!(self.screen, Screen::Play | Screen::Parts | Screen::Mixer | Screen::Params) {
                self.meters.stop();
            }
            if self.screen == Screen::Parts {
                self.on_parts(parts::Screen::hidden);
            }
            if self.screen == Screen::Mixer {
                self.on_mixer(mixer::Screen::hidden);
            }
            if self.screen == Screen::Controls {
                self.on_controls(controls::Screen::hidden);
            }
            if self.screen == Screen::Routing {
                self.on_routing(routing::Screen::hidden);
                self.meters.stop();
            }
            if self.screen == Screen::Chain {
                self.on_chain(chain::Screen::hidden);
            }
            if self.screen == Screen::Sounds {
                self.on_sounds(sounds::Screen::hidden);
            }
            if self.screen == Screen::Scene {
                self.on_scene(scene::Screen::hidden);
            }
            if self.screen == Screen::Panel {
                self.on_panel(panel::Screen::hidden);
            }
            if self.screen == Screen::Params {
                self.on_params(params::Screen::hidden);
                // An item picker over the page still hears its filter's parameter move.
                if !picker {
                    self.send(Request::Subscribe, "unsubscribe", json!({"topics": ["params.changed"]}));
                }
            }
            if !follows(screen, self.popup_on) {
                self.set_controls_subscription(false, false);
            }
            if screen == Screen::Play && matches!(self.screen, Screen::Home | Screen::Setlist) {
                self.play_from = self.screen;
            }
        }
        let was = self.screen;
        if let (Some("oscairn.performance"), true) = (crate::windows::app_of(was), crate::windows::app_of(was) != crate::windows::app_of(screen)) {
            self.left = Some(was);
        }
        self.screen = screen;
        if (was == Screen::Home) != (screen == Screen::Home) {
            self.look_at_apps();
            self.watch_apps();
            self.home_again();
        }
        self.front(crate::windows::app_of(screen));
        if was != screen {
            self.light(screen, &[]); // the lamps the screen left lit go off
        }
        self.bar_at = None;
        if let Some(ui) = self.ui() {
            ui.set_screen(screen as i32);
        }
        if screen == Screen::Setlist {
            self.on_setlist(setlist::Screen::shown);
        }
        // A live screen shown is subscribed afresh: the first controls.changed after subscribing carries every level
        // and mute, which it shows from.
        self.set_controls_subscription(follows(screen, self.popup_on), !live(was) && live(screen));
        if screen == Screen::Scene {
            self.on_scene(scene::Screen::shown);
        }
        if screen == Screen::Panel {
            self.on_panel(panel::Screen::shown);
        }
        if matches!(screen, Screen::Chain | Screen::Sounds | Screen::Params | Screen::Scene | Screen::Parts | Screen::Mixer | Screen::Controls | Screen::Routing | Screen::Panel) {
            self.ask_performance();
        }
        if screen == Screen::Parts {
            self.failures_seen();
            self.send(Request::Parts(parts::Request::Status), "session.status", json!({}));
            self.on_parts(parts::Screen::shown);
            self.start_meters(parts::METER_INTERVAL);
        }
        if screen == Screen::Mixer {
            self.on_mixer(mixer::Screen::shown);
            self.start_meters(mixer::METER_INTERVAL);
        }
        if screen == Screen::Controls {
            self.on_controls(controls::Screen::shown);
        }
        if screen == Screen::Routing {
            self.send(Request::Routing(routing::Request::Status), "session.status", json!({}));
            self.on_routing(routing::Screen::shown);
            if self.routing.metering() && !self.meters.running() {
                self.start_meters(routing::METER_INTERVAL);
            }
        }
        if screen == Screen::Chain {
            self.on_chain(chain::Screen::shown);
        }
        if screen == Screen::Library && was != Screen::Library {
            // The Setlist app's own state file, which says which setlist Add to setlist adds to.
            self.library.set_state_file(crate::settings::data_dir().map(|d| d.join("AppData/oscairn.setlist/state.json")));
            // The apps and the choices made of them, read again each time: an app installed or a choice changed meanwhile.
            self.library.apps = crate::apps::Registry::found();
            self.on_library(library::Screen::open);
            self.on_library(library::Screen::shown);
        }
        if screen == Screen::Settings && was != Screen::Settings {
            self.on_settings(settings_app::Screen::open);
            self.on_settings(settings_app::Screen::shown);
        }
        if screen == Screen::Recorder && was != Screen::Recorder {
            self.ask(Request::Graph, "graph.get"); // the parts and outputs the choice of what to record lists
            self.on_recorder(recorder::Screen::open);
            self.on_recorder(recorder::Screen::shown);
        }
        if screen == Screen::Sounds {
            self.on_sounds(sounds::Screen::shown);
        }
        if screen == Screen::Params {
            self.send(Request::Subscribe, "subscribe", json!({"topics": ["params.changed"]}));
            self.on_params(params::Screen::shown);
            self.on_params(params::Screen::ask_chosen);
        }
        // Part Edit's tiles' level bars: the same meters the Parts list asks, at the Mixer's rate.
        if self.part_edit_shown() && !self.meters.running() {
            self.start_meters(crate::edit::METER_INTERVAL);
        }
        if was != Screen::Play && screen == Screen::Play {
            self.ask_performance();
            self.follow();
            self.on_play(play::Screen::shown);
            self.start_meters(play::METER_INTERVAL);
        }
        self.show_bar();
        if has_actions(screen) {
            self.ask(Request::History(false), "edit.history");
        }
        // An app window hidden stops following the status (up to four a second), and follows it again when shown.
        if self.id != 0 && (was == Screen::Home) != (screen == Screen::Home) {
            let method = if screen == Screen::Home { "unsubscribe" } else { "subscribe" };
            self.send(Request::Subscribe, method, json!({"topics": ["status"]}));
        }
        // An app window's Back from its first screen, its close box: the window goes away, the program stays.
        if self.id != 0 && screen == Screen::Home {
            if let Some(ui) = self.ui() {
                let _ = ui.hide();
            }
        }
    }

    /// The app shown changed: the engine is told, once, so it lets go the one used longest ago first (RFC 0025).
    fn front(&mut self, app: Option<&'static str>) {
        // The Settings window is beside the app in front, not in front of it.
        if let Some(id) = app.filter(|app| self.id == 0 || *app != "oscairn.settings") {
            if self.front != Some(id) {
                self.front = Some(id);
                self.send(Request::Front, "apps.front", json!({ "app": id }));
            }
        }
    }

    /// An app's tile confirmed: its screen shows, or an installed app is opened.
    fn open(&mut self, app: home::App) {
        match app.id.as_str() {
            "oscairn.setlist" => self.go(Screen::Setlist),
            "oscairn.performance" => self.go(Screen::Play),
            "oscairn.library" => self.go(Screen::Library),
            "oscairn.settings" => self.go(Screen::Settings),
            "oscairn.recordings" => self.go(Screen::Recorder),
            _ => self.open_installed(app),
        }
    }
}

/// Tests: Play's hint as a profile with no keys of its own has it (the FANTOM-07's has none).
#[cfg(test)]
pub fn offer_keyboard(offered: bool, dismissed: bool) {
    with_app(0, |a| a.play.offer_keyboard(offered, dismissed))
}

/// Tests: the profile says text is typed on the on-screen keyboard's keys.
#[cfg(test)]
pub fn set_text_on_screen(on: bool) {
    with_app(0, |a| a.text_on_screen = on)
}

thread_local! {
    /// `--plugins DIR`, where the plugin scanner looks (else beside the program).
    static PLUGIN_DIR: RefCell<Option<String>> = const { RefCell::new(None) };
    /// Monotonic generation for plugin scans across all windows so stale results are ignored (#1008).
    static SCAN_GENERATION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Fan out a completed plugin scan to every active window if it is still the latest generation (#1008).
fn deliver_scan(generation: u64, found: Vec<crate::scan::Plugin>) {
    if SCAN_GENERATION.get() != generation {
        return;
    }
    for win in 0..WINDOWS {
        with_app(win, |a| {
            a.scan_started = true;
            a.on_routing(|r| r.plugins(found.clone()));
            a.on_library(|l| l.set_plugins(&found));
            a.on_chain(|c| c.plugins(found.clone()));
        });
    }
}

/// Tests: the playing keyboard opened as the Part screen's row does.
#[cfg(test)]
pub fn open_piano(input: &str) {
    with_app(0, |a| a.open_piano(input))
}

/// Tests: the plugin scanner's answer handed to the screens, as start_scan's thread hands it through
/// the event loop, which the headless tests do not have.
#[cfg(test)]
pub fn plugins_found(found: Vec<crate::scan::Plugin>) {
    with_app(0, |a| {
        a.on_routing(|r| r.plugins(found.clone()));
        a.on_library(|l| l.set_plugins(&found));
        a.on_chain(|c| c.plugins(found));
    })
}

/// The plugin folder the command line gave.
pub fn set_plugin_dir(dir: Option<String>) {
    PLUGIN_DIR.with(|d| *d.borrow_mut() = dir);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `stop` never panics, an app in use or gone, and lets the widget tick and the app go.
    #[test]
    #[cfg(all(unix, feature = "embed"))]
    fn stop_ends_what_the_thread_keeps_and_never_panics() {
        let screen = crate::tests::Screen::new();
        let profile = crate::profile::Profile::load(Some("fantom-07")).unwrap();
        start(0, &screen.ui, "/nonexistent/engine.sock".into(), &profile, |_| {}).unwrap();
        APPS.with(|a| {
            let _in_use = a[0].borrow();
            stop(0);
        });
        assert!(screen_in(0).is_some(), "an app in use is left");
        stop(0);
        assert!(screen_in(0).is_none());
        #[cfg(feature = "widgets")]
        assert!(!WIDGET_TICK.with(slint::Timer::running));
        stop(0);
    }

    #[test]
    fn the_status_key_is_what_the_bar_and_screens_read_of_it() {
        let s = json!({
            "audioDevice": "Built-in",
            "midiInputs": 2,
            "failures": [],
            "heldNotes": 3,
            "cpuLoad": 0.5,
            "workers": [{"memory": 2097152}, {"memory": 4194304}],
            "tempo": 120,
        });
        // Each worker's memory in whole MiB, the load as the whole percent the bar shows, and nothing else.
        assert_eq!(App::status_key(&s), json!({"audioDevice":"Built-in","midiInputs":2,"failures":[],"heldNotes":3,"workerMemory":6,"cpuLoad":50}));
        assert_eq!(App::status_key(&json!({})), json!({}));
        // A field missing or wrong-typed: the readers of it see nothing (the load as null), a worker with no
        // memory number does not count.
        assert_eq!(App::status_key(&json!({"cpuLoad": "fast"})), json!({"cpuLoad": null}));
        assert_eq!(App::status_key(&json!({"cpuLoad": f64::NAN})), json!({"cpuLoad": null}));
        assert_eq!(App::status_key(&json!({"cpuLoad": 1.7})), json!({"cpuLoad": 100}));
        assert_eq!(App::status_key(&json!({"cpuLoad": -0.5})), json!({"cpuLoad": 0}));
        assert_eq!(App::status_key(&json!({"workers": [{"memory": "lots"}, {}]})), json!({"workerMemory": 0}));
        assert_eq!(App::status_key(&json!({"workers": []})), json!({"workerMemory": 0}));
        assert_eq!(App::status_key(&json!({"workers": "none"})), json!({}));
    }

    #[test]
    fn rescan_plugins_retriggers_scan_after_initial_scan_started() {
        let screen0 = crate::tests::Screen::new();
        let screen1 = crate::tests::Screen::new();
        let profile = crate::profile::Profile::load(Some("fantom-07")).unwrap();
        start(0, &screen0.ui, "/nonexistent/engine.sock".into(), &profile, |_| {}).unwrap();
        start(1, &screen1.ui, "/nonexistent/engine.sock".into(), &profile, |_| {}).unwrap();

        let base_gen = SCAN_GENERATION.get();
        with_app(0, |app| {
            assert!(!app.scan_started);
            app.start_scan();
            assert!(app.scan_started);
            assert_eq!(SCAN_GENERATION.get(), base_gen.wrapping_add(1));

            // A repeat start_scan() is a no-op while scan_started is true.
            app.start_scan();
            assert_eq!(SCAN_GENERATION.get(), base_gen.wrapping_add(1));
        });

        // A package install/uninstall in Window 1 bumps SCAN_GENERATION and fans results out to Window 0 too.
        let stale_gen = SCAN_GENERATION.get();
        with_app(1, |app| app.rescan_plugins());
        let latest_gen = SCAN_GENERATION.get();
        assert_eq!(latest_gen, stale_gen.wrapping_add(1));

        let stale = crate::scan::Plugin { id: "org.example.stale".into(), name: "Stale".into(), ..Default::default() };
        let fresh = crate::scan::Plugin { id: "org.oscairn.organ".into(), name: "Organ".into(), ..Default::default() };
        deliver_scan(stale_gen, vec![stale]);
        with_app(0, |app| assert!(app.chain.found().0.is_empty(), "stale scan must be ignored"));

        deliver_scan(latest_gen, vec![fresh.clone()]);
        with_app(0, |app| {
            assert!(app.scan_started);
            assert_eq!(app.chain.found().0, std::slice::from_ref(&fresh), "Window 0 receives rescan from Window 1");
        });
        with_app(1, |app| {
            assert!(app.scan_started);
            assert_eq!(app.chain.found().0, std::slice::from_ref(&fresh), "Window 1 receives its own rescan");
        });

        stop(1);
        stop(0);
    }

    #[test]
    fn the_meters_are_asked_again_only_after_what_may_make_a_sound_or_move_a_meter() {
        for (method, wakes) in [
            ("parts.meters", false), // the answer itself: no signal in its own asking
            ("parts.info", true), ("notes.on", true), ("notes.send", true),
            ("scenes.select", true), ("controls.setlevel", true), ("master.volume", true),
            ("params.set", true), ("params.get", false), ("edit.undo", true),
            ("library.load", true), ("performance.play", true), ("audition.note", true),
            ("record.start", true), ("record.stop", false), ("transport.get", false),
            ("", false), ("foo.parts", false), // no prefix matches
        ] {
            assert_eq!(wakes_meters(method), wakes, "{method}");
        }
    }

    #[test]
    fn the_meter_requests_are_which_screens_read_a_signal() {
        assert!(is_meters(&Request::Play(play::Request::Meters)));
        assert!(is_meters(&Request::Parts(parts::Request::Meters)));
        assert!(is_meters(&Request::Mixer(mixer::Request::Meters)));
        assert!(is_meters(&Request::Routing(routing::Request::Meters)));
        assert!(!is_meters(&Request::Play(play::Request::Edit)));
        assert!(!is_meters(&Request::Info));
    }

    #[test]
    fn the_bar_draws_a_level_by_the_same_three_colors_as_the_meters() {
        assert_eq!((level(Meter(Some(50))), level(Meter(Some(74)))), (0, 0)); // green
        assert_eq!(level(Meter(Some(75))), 1); // yellow
        assert_eq!(level(Meter(Some(90))), 2); // red
        assert_eq!(level(Meter(None)), 0);
    }

    #[test]
    fn a_request_the_musician_waits_on_is_a_long_load() {
        assert!(Request::Reopen.waited_on());
        assert!(Request::Setlist(setlist::Request::Load(0)).waited_on());
        assert!(!Request::Setlist(setlist::Request::Performances).waited_on());
        assert!(!Request::Info.waited_on());
        assert!(!Request::View.waited_on());
    }

    #[test]
    fn open_menu_clears_stale_bar_menu_and_quick_flags() {
        let screen = crate::tests::Screen::sized(1280, 900);
        let profile = crate::profile::Profile::load(Some("fantom-07")).unwrap();
        start(0, &screen.ui, "/nonexistent/engine.sock".into(), &profile, |_| {}).unwrap();
        with_app(0, |a| {
            a.bar_menu = true;
            a.play_output_menu = true;
            a.quick = vec![quick_glue::Quick::NotesOff];
            a.open_menu(Screen::Play, "Play view", vec![menu::Item::choice("Mixer", 0)]);
            assert!(!a.bar_menu, "bar_menu cleared when a new menu opens");
            assert!(!a.play_output_menu, "play_output_menu cleared when a new menu opens");
            assert!(a.quick.is_empty(), "quick cleared when a new menu opens");
            assert!(a.edit_adds.is_empty(), "edit_adds cleared when a new menu opens");
        });
        stop(0);
    }

    #[test]
    fn panel_take_reply_refreshes_performance_graph() {
        let screen = crate::tests::Screen::sized(1280, 900);
        let profile = crate::profile::Profile::load(Some("fantom-07")).unwrap();
        start(0, &screen.ui, "/nonexistent/engine.sock".into(), &profile, |_| {}).unwrap();
        with_app(0, |a| {
            a.stale = true;
            a.reply(Request::Panel(panel::Request::Take), Ok(json!({})));
            assert!(!a.stale, "ask_performance clears stale and requests graph.get on panel::Request::Take");
        });
        stop(0);
    }
}

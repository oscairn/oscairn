// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin's parameter pages, host-drawn on the grid (grid.rs, slint/grid.slint; the JUCE
//! ParameterGrid, RFC 0019's generated editor): this is how most plugins are edited. The parameters
//! (`params.list`, with the plugin's `oscairn.ui` layout data) without the hidden ones become pages,
//! one per top-level CLAP module path ("Main" for parameters with none; numbered pages of one kind
//! together); a plugin of more than 24 parameters without module paths gets modules from its names'
//! leading words; a page of more than 24 has a tab per second-level module. A page's tiles are laid
//! out by grid.rs: views first, linked runs kept together, by priority, each tile the control the
//! plugin asks for (or its values suggest) and its value as the plugin writes it (`params.text`).
//!
//! Without touch: the cursor moves over the tiles in reading order (the dial), by columns (pane 0,
//! the left knob) and rows (pane 1, the right knob), or by the arrows; past the last tile it turns to
//! the next page, before the first to the one before; Page turns pages. A press selects the tile: a
//! knob or slider then takes the dial (a gesture begins, each step is sent, a press or Cancel ends
//! it), a range takes its low end then on a second press its high end, split buttons step their
//! stops, a dropdown opens its list (dial, press chooses, Cancel closes), a switch flips. Cancel backs
//! out one layer, then goes back. Touch: drag knobs and sliders, tap switches, stops and dropdowns,
//! the pages and tabs; a drag on the background scrolls. The shown tiles are published by priority
//! (`controllers.view` `screen`), which the device's screen knobs play (engine side, RFC 0011).
//! Values follow the engine (`params.changed`) except the one being changed.
//!
//! A plugin without a layout file that fits (the generated editor) is a compact list instead (#509, `lists`): a row per
//! parameter (grid.rs `list_layout`) drawn by the shared list row, the headings over their rows. The dial and the left
//! knob move the cursor over the rows, the right knob, left and right change the row's value; a tap chooses a row, a drag
//! or a wheel changes it; Backspace puts the row back at the default the plugin reported, marked while the value
//! differs from it (#511). A layout page's tile is marked the same way, and Backspace puts the cursor's tile back at
//! the defaults. The engine is told the screen shows a list, so those knobs navigate rather than play.

use crate::grid::{self, by_priority, Control, Laid, Param};
use crate::knobs::Override;
use crate::menu::Item;
use crate::modulation::Wiring;
use crate::nav::{Action, Cursor};
use crate::plugin_layout;
use crate::tabs::{self, Entry, Model};
use crate::views;
use crate::{GridCard, GridHeading, GridLabel, GridPanel, GridPoint, GridShape, GridState, GridTile, Shell};
use serde_json::{json, Value};
use slint::{ComponentHandle, Model as _, ModelRc, VecModel};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

/// A path's commands (M, L, A and Z, in the panel's pixels) as the box they lie in, and the same commands in that box's own
/// pixels: a path that is as large as its panel repaints the whole panel when it changes, one in its own box only that
/// (#289). Commands of another kind keep the whole panel (`whole`).
fn localize(commands: &str, whole: (f32, f32)) -> (f32, f32, f32, f32, String) {
    const PAD: f32 = 4.; // the stroke's half width and the antialiasing, with room
    let tokens: Vec<&str> = commands.split_whitespace().collect();
    let mut points: Vec<(usize, f32, f32, f32)> = Vec::new(); // the token of an x, then x, y and the radius it may reach
    let mut k = 0;
    while k < tokens.len() {
        let (take, at, reach) = match tokens[k] {
            "M" | "L" => (2, 0, 0.),
            "A" => (7, 5, tokens.get(k + 1).and_then(|r| r.parse().ok()).unwrap_or(0.)),
            "Z" => (0, 0, 0.),
            _ => return (0., 0., whole.0, whole.1, commands.to_string()),
        };
        if take > 0 {
            let (Some(x), Some(y)) = (tokens.get(k + 1 + at).and_then(|t| t.parse::<f32>().ok()), tokens.get(k + 2 + at).and_then(|t| t.parse::<f32>().ok())) else {
                return (0., 0., whole.0, whole.1, commands.to_string());
            };
            points.push((k + 1 + at, x, y, reach));
        }
        k += 1 + take;
    }
    if points.is_empty() {
        return (0., 0., whole.0, whole.1, commands.to_string());
    }
    let left = points.iter().map(|p| p.1 - p.3).fold(f32::MAX, f32::min).floor() - PAD;
    let top = points.iter().map(|p| p.2 - p.3).fold(f32::MAX, f32::min).floor() - PAD;
    let right = points.iter().map(|p| p.1 + p.3).fold(f32::MIN, f32::max).ceil() + PAD;
    let bottom = points.iter().map(|p| p.2 + p.3).fold(f32::MIN, f32::max).ceil() + PAD;
    let mut out: Vec<String> = tokens.iter().map(|t| t.to_string()).collect();
    for (at, x, y, _) in points {
        out[at] = format!("{:.2}", x - left);
        out[at + 1] = format!("{:.2}", y - top);
    }
    (left, top, right - left, bottom - top, out.join(" "))
}

/// `new` as the rows of `current`: written into its rows where it is a model of as many (only the rows that differ, so only
/// those are repainted), else a model of its own, which the caller sets.
fn sync<T: Clone + 'static>(current: ModelRc<T>, new: Vec<T>, same: impl Fn(&T, &T) -> bool) -> Option<ModelRc<T>> {
    if let Some(m) = current.as_any().downcast_ref::<VecModel<T>>() {
        if m.row_count() == new.len() {
            for (k, row) in new.into_iter().enumerate() {
                if m.row_data(k).is_none_or(|old| !same(&old, &row)) {
                    m.set_row_data(k, row);
                }
            }
            return None;
        }
    }
    Some(Rc::new(VecModel::from(new)).into())
}

fn rows_same<T: PartialEq + Clone + 'static>(a: &ModelRc<T>, b: &ModelRc<T>) -> bool {
    a.row_count() == b.row_count() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

fn tile_same(a: &GridTile, b: &GridTile) -> bool {
    let (mut x, mut y) = (a.clone(), b.clone());
    (x.choices, y.choices) = (ModelRc::default(), ModelRc::default());
    (x.icons, y.icons) = (ModelRc::default(), ModelRc::default());
    x == y && rows_same(&a.choices, &b.choices) && rows_same(&a.icons, &b.icons)
}

/// The panels as the rows of `current`: a panel whose frame and title held has each of its drawn lists written into place (only
/// the shapes, labels, boxes and points that differ repaint), else the panel's row is replaced.
fn sync_panels(current: ModelRc<GridPanel>, new: Vec<GridPanel>) -> Option<ModelRc<GridPanel>> {
    let Some(m) = current.as_any().downcast_ref::<VecModel<GridPanel>>().filter(|m| m.row_count() == new.len()) else { return Some(Rc::new(VecModel::from(new)).into()) };
    for (k, mut row) in new.into_iter().enumerate() {
        let Some(old) = m.row_data(k) else { continue };
        if (old.x, old.y, old.w, old.h) != (row.x, row.y, row.w, row.h) || old.title != row.title {
            m.set_row_data(k, row);
            continue;
        }
        let (shapes, points, labels) = (sync(old.shapes.clone(), row.shapes.iter().collect(), |a, b| a == b), sync(old.points.clone(), row.points.iter().collect(), |a, b| a == b), sync(old.labels.clone(), row.labels.iter().collect(), |a, b| a == b));
        // A list whose length changed is a model of its own: the row takes it (and keeps the others in place).
        if shapes.is_some() || points.is_some() || labels.is_some() {
            row.shapes = shapes.unwrap_or(old.shapes);
            row.points = points.unwrap_or(old.points);
            row.labels = labels.unwrap_or(old.labels);
            m.set_row_data(k, row);
        }
    }
    None
}

/// The learn button's icon (`GridTile.symbol`): the host's own, after a layout file's `ICONS`.
const LEARN_ICON: i32 = oscairn_layout::ICONS.len() as i32 + 1;

/// How often the keys held are asked for while a range's end is learned.
pub const LEARN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(30);

/// A page with more parameters than this has tabs.
const TABBED_ABOVE: usize = 24;

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    List,
    Values,
    /// A change; its refusal is said.
    Set,
    Gesture,
    /// assignments.takeUp of this plugin (its node): what the panel plays of it by default becomes the Performance's (#287).
    TakeUp(u64),
    /// assignments.get: the physical controls assigned to the plugin's parameters, among what modulates them.
    Assignments,
    /// assignments.controls, for the menu of the controls this parameter (of this plugin) may be given to; assignments.set of the one chosen.
    Assignable(u64, u32),
    Assign,
    /// An edit of the part's two versions (#497) from this plugin's page: accepted, the graph is read again, as no
    /// controls.* request commits.
    Morph(u64),
    /// controls.set of the morph's position, from this plugin's page: nothing to read again.
    MorphAt(u64),
    /// session.status while a range's end is learned: the keys held (`heldNotes`).
    Held,
    /// params.text for this parameter and value.
    Text(u32, u64),
    /// controllers.view: the page shown, for the screen knobs.
    View,
    /// assets.chosen: what each item picker of the layout plays (RFC 0052).
    Chosen(ChosenRequest),
    /// widgets.data of this node: the feeds the page's widgets (RFC 0051) and LEDs (#906) draw.
    Data(u64),
    /// assets.choose for one picker, scoped to the page and layout generation that asked for it.
    Choose(ChooseRequest),
    /// window.info of this node: the UI of its own its package declares (RFC 0048 step 3).
    OwnUi(u64),
}

/// The identity of one assets.chosen request. `pick` is the open Library picker when there is one; a page-wide read has none.
#[derive(Clone, Debug, PartialEq)]
pub struct ChosenRequest {
    pub node: u64,
    pub generation: u64,
    pub pick: Option<crate::library::Pick>,
}

/// The identity of one assets.choose request. A late answer for another node, picker or layout generation is ignored.
#[derive(Clone, Debug, PartialEq)]
pub struct ChooseRequest {
    pub node: u64,
    pub picker: String,
    pub generation: u64,
}

/// What `assets.chosen` says a picker plays: its name, whether it is the built-in, and the load rule's state (`changed`
/// or `missing` mark the element).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chosen {
    pub picker: String,
    pub id: String,
    pub sha256: String,
    pub name: String,
    pub state: String,
    pub filter_value: Option<i64>,
}

pub type Out = (Request, &'static str, Value);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Back,
    /// The on-screen keyboard for the search: its title and the text now.
    Prompt(String, String),
}

/// An action of the page on the top bar.
#[derive(Clone, Copy, Debug, PartialEq)]
enum BarTool {
    Default,
    Search,
    Morph,
    View,
    OwnUi,
    TakeUp,
    Assign,
}

/// The part's two versions of its sound as `graph.get`'s controls give them (#497): the morph's control, its position
/// (0 is A, 1 is B) and in how many parameters the versions differ.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Morph {
    control: u64,
    at: f64,
    apart: u64,
}

impl Morph {
    fn label(&self) -> String {
        match self.at {
            at if at <= 0. => "Morph A".into(),
            at if at >= 1. => "Morph B".into(),
            at => format!("Morph {}%", (at * 100.).round().clamp(1., 99.)),
        }
    }
}

/// The choices of the Morph menu; the positions follow, a tenth apart.
const COPY_TO_B: usize = 0;
const COPY_TO_A: usize = 1;
const REMOVE_MORPH: usize = 2;
const MORPH_AT: usize = 3;

/// A row of tabs the cursor can be on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Strip {
    Pages,
    Tabs,
    /// A third level's tabs (a layout file's nested pages): those under the tab shown.
    Subs,
}

/// A stop of the cursor above the tiles: a row of tabs (the search is the top bar's).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stop {
    Row(Strip),
}

/// Where the cursor is: on a stop (and the entry in it), or on a tile.
#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Bar(Stop, usize),
    Tile(usize),
}

/// What the dial and a press do now.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Edit {
    None,
    /// A tile takes the dial; for a range, its end (0 low, 1 high).
    Value(usize, usize),
    /// A tile's dropdown is open.
    List(usize),
    /// A range's learn button is lit (#531): the next key played or tapped, or the key the dial moves to and a press, sets
    /// that end (`Learn`).
    Learn(usize),
}

/// A range's end being learned: its parameter, the key the dial has moved to, the keys held as last answered (None before
/// the first answer: what is down already is no choice), and whether an answer is out.
#[derive(Default)]
struct Learn {
    param: u32,
    key: i64,
    held: Option<Vec<u64>>,
    asked: bool,
}

/// The labels of a row or rail of tabs: each name's short form on one and on two lines, and the heading the names share
/// (src/tabs.rs `abbreviate`); the names themselves stay what the path, the cursor and a screen reader use.
fn labels(names: &[String]) -> (Vec<crate::TabLabel>, String) {
    let tabs::Abbreviated { heading, shorts } = tabs::abbreviate(names);
    let labels = shorts
        .into_iter()
        .map(|short| {
            let (top, bottom) = tabs::two_lines(&short);
            crate::TabLabel { short: short.into(), top: top.into(), bottom: bottom.into() }
        })
        .collect();
    (labels, heading)
}

/// The path below a module path's first n levels.
pub fn after(module: &str, n: usize) -> String {
    module.split('/').skip(n).collect::<Vec<_>>().join("/")
}

pub struct Screen {
    /// The part the plugin is in (`set_part`); 0: none known.
    part: u32,
    /// The part's morph between two versions, if it has one, and its menu or the Assign one ready to open.
    morph: Option<Morph>,
    ready_menu: Option<(String, Vec<Item>)>,
    shared: bool,
    ui: slint::Weak<Shell>,
    node: u64,
    name: String,
    /// The plugin's parameters, then the host's own of the layout drawn: one for each of its `selection` elements
    /// (#716), which only this page reads and sets.
    params: Vec<Param>,
    /// How many of `params` are the plugin's.
    own: usize,
    /// The pages and their tabs, from the module paths or the plugin's declaration (src/tabs.rs).
    model: Model,
    /// What the page keys step through: a page, or a tab of one.
    entries: Vec<Entry>,
    entry: usize,
    /// The cursor on the pages' or the tabs' row (one cursor at a time with the tiles' and the search's).
    strip: Option<(Strip, usize)>,
    /// The side each level of tabs is drawn on (the pages', the tabs', the third level's): 0 top, 1 left, 2 bottom (Part
    /// Edit's pane, RFC 0051), 3 right; a layout file may place each itself.
    sides: [i32; 3],
    values: HashMap<u32, f64>,
    /// The plugin's text for a parameter's value, by value's bits.
    texts: HashMap<(u32, u64), String>,
    /// Texts taken since the last clearing of those nothing shows any more (`TEXTS_PASSING`).
    texts_taken: usize,
    laid: Laid,
    width: f32,
    /// The gap between sections the layout was made with (the theme's: none where sections join).
    gap: f32,
    cursor: Option<usize>,
    /// True after pointer interactions so the visual orange cursor box stays hidden while `cursor` still tracks focus.
    pointer_focused: bool,
    edit: Edit,
    learn: Learn,
    scroll: f32,
    list_cursor: usize,
    /// The dropdown's view over its values, continuous (see `Cursor`).
    list_scroll: Cursor,
    /// Whether the view follows the cursor's value: a move of the cursor does, a touch's scroll does not.
    list_follow: bool,
    /// The search text (a name or module on any page); its button is on the top bar.
    search: String,
    /// The page to show by its name once the plugin's pages are known (one Play offers, #513).
    wanted: Option<String>,
    /// The parameters whose gestures are open.
    gestures: Vec<u32>,
    /// A view's handle held by touch: the panel and the handle.
    view_held: Option<(usize, views::Held)>,
    message: String,
    /// The parameter the menu of controls ready to open (`ready_menu`) is for, and the controls its choices give it to.
    assigning: (u64, u32, Vec<String>),
    /// The page last published to the screen knobs.
    published: Value,
    height: f32,
    /// The height for the tiles, the strips of tabs and the message line together (`GridState.room-height`).
    room: f32,
    /// The page is taller than the view: the shared scroll bar shows, in the lane the tiles were laid out
    /// narrower by (issue #269).
    long: bool,
    /// The parameters (node, id) a physical control plays but has not picked up, and where the control sits (0 to 1
    /// across the range): each of this node's tiles draws a hollow handle there (#545).
    waiting: Vec<(u64, u32, f64)>,
    /// What modulates each parameter of the plugin, by its id (modulation.rs), from the graph and the assignments last read.
    modulated: HashMap<u32, String>,
    wiring: Wiring,
    assignments: Vec<Override>,
    pub out: Vec<Out>,
    /// params.text requests sent and not yet answered, and the ones waiting for an answer to make room: a page asks the text of
    /// every value of every stepped parameter (hundreds for an FM plugin), paced so no burst is out at once (#341).
    texts_out: usize,
    backlog: VecDeque<Out>,
    /// Changes within one frame make one update (the shell sets it: a drag or a burst of `params.changed` is many a frame):
    /// the screen is shown by `settle` a frame later, and a drag is applied then at its latest place.
    coalesce: bool,
    due: bool,
    drag_at: Option<(i32, i32, f32)>,
    /// Coalesced widget `Event::Set` updates during an active drag (`self.coalesce`), keyed by parameter ID and flushed by `settle` or gesture boundaries.
    widget_sets: Vec<(u32, f64)>,
    settle_timer: slint::Timer,
    /// The plugin's layout files as read (docs/layout-file.md), those that read against its parameters, and the one
    /// shown for the screen's size (None: the generated editor).
    layout_texts: Vec<String>,
    layouts: Vec<plugin_layout::Layout>,
    picked: Option<usize>,
    /// The view toggle: the generated editor though a layout fits (RFC 0048 "The pick").
    generated: bool,
    /// The UI of its own the plugin's package declares (`window.info`), and the toggle that turns its preference around.
    /// shortcut: the toggle lasts while the page is open; keep it per plugin and part in the shell's settings (RFC 0048).
    own_ui: Option<oscairn_package::ui::Ui>,
    own_toggled: bool,
    /// The selected row of each table or selection on each page of the layout drawn, by `(page, id)` (1 where none was chosen).
    selected: HashMap<(usize, String), u64>,
    /// A layout `range`'s pair: the low parameter's id to its high end's.
    ranges: HashMap<u32, u32>,
    /// What the plugin declares of its pages and tabs, for the generated editor.
    declared: Option<tabs::Declared>,
    /// The `parameterRevision` of the plugin the list is of (`graph`).
    revision: Option<u64>,
    /// The host's own page (the PART page, #531): its parameters, values and texts are given whole (`local`), nothing is
    /// asked of the engine, and its pages are tabs along the bottom.
    local: bool,
    /// The host page's parameters that differ from their reference (the last save, the part's sound): its edited marks.
    edited: std::collections::HashSet<u32>,
    /// What each item picker of the layout plays (`assets.chosen`), and the picker a press opened, for the shell to show.
    chosen: Vec<Chosen>,
    /// Replies from an older node, layout or filter generation are ignored.
    chosen_generation: u64,
    pick: Option<crate::library::Pick>,
    /// The identity of the picker that opened the Library; `shown` finds that picker again after a relayout.
    pick_return: Option<crate::library::Pick>,
    /// The plugin's id and version and its `Layouts` folder: a widget's file and its compiled definition's key (RFC 0051).
    plugin: (String, String, Option<std::path::PathBuf>),
    /// Each widget of the page drawn (`LayoutPage::widgets` order): its stops when it is drawn, None while its fallback is.
    stops: Vec<Option<Vec<plugin_layout::Stop>>>,
    /// Why a widget of the page shows its fallback for good, said calmly where the page's message goes.
    widget_note: String,
    /// The widgets drawn, and the runtime's count of what it finished when the page was laid out.
    #[cfg(feature = "widgets")]
    lives: Vec<Option<crate::widgets::Live>>,
    #[cfg(feature = "widgets")]
    epoch: u64,
    /// The page's widgets waiting for the idle compile (`LayoutPage::widgets` order).
    #[cfg(feature = "widgets")]
    waits: Vec<Option<(crate::widgets::Key, std::path::PathBuf)>>,
    /// Each placed widget's last `(w, h)` so `place_widgets` can trigger `restop()` on resize.
    #[cfg(feature = "widgets")]
    widget_sizes: Vec<Option<(f32, f32)>>,
    /// The plugin's feeds as last answered (`widgets.data`): each one's revision and numbers.
    feeds: HashMap<String, (u64, plugin_layout::Numbers)>,
    /// The next time the feeds are asked for (while a request is out, when it is given up as lost), and how long after an answer.
    feed_timer: slint::Timer,
    feed_out: bool,
    feed_wait: std::time::Duration,
    /// The grid's own tests: the generated pages drawn on the grid a layout file's flowed elements use (`on_grid`).
    #[cfg(test)]
    grid: bool,
}

/// The most values a parameter has to be asked the text of all of them at once (a switch's or buttons'; a longer list's
/// are asked when it opens): for an FM plugin this was over a thousand requests on opening the page.
const BUTTONS_MOST: usize = 8;

/// How many params.text requests a page has out at once.
const TEXTS_AT_ONCE: usize = 32;
/// A continuous parameter that keeps moving (a pedal, a curve) brings a text for every value it passes, for as long as the
/// page is open: after this many texts those of values it has left are let go. A stepped parameter's are kept, its list shows them.
const TEXTS_PASSING: usize = 1024;

/// How soon the feeds the page's widgets draw are asked for again after an answer that brought new numbers (at most 30 a
/// second, RFC 0051). An answer that brought none doubles it, up to `FEED_LATE`; a value that moves makes it soon again.
/// A page with an LED (#906) always asks this soon: a blink can come at any time and be shorter than `FEED_LATE`.
/// shortcut: the feeds are polled, four times a second at rest; a notification from the engine if that shows on a device.
const FEED_SOON: std::time::Duration = std::time::Duration::from_millis(34);
const FEED_LATE: std::time::Duration = std::time::Duration::from_millis(250);
/// A request for the feeds with no answer this long is taken for lost (one the engine's full queue dropped has none).
const FEED_LOST: std::time::Duration = std::time::Duration::from_secs(5);

/// A heading and the parameters under it.
type Group = (String, Vec<usize>);

impl Screen {
    pub fn new(ui: &Shell) -> Screen {
        Screen { ui: ui.as_weak(), ..Screen::new_detached() }
    }

    pub fn open(&mut self, node: u64, name: &str) {
        let ui = self.ui.clone();
        let generation = self.chosen_generation.wrapping_add(1);
        #[cfg(test)]
        let grid = self.grid;
        *self = Screen { ui, node, name: name.into(), shared: false, coalesce: self.coalesce, chosen_generation: generation, ..Screen::new_detached() };
        #[cfg(test)]
        {
            self.grid = grid;
        }
        self.out.push((Request::List, "params.list", json!({"node": node})));
        self.show();
    }

    /// The page's plugin is `node` now (its Performance loaded again): all of it is read again, and the page, the tab and the
    /// cursor stay. What was being held or asked was the old one's.
    pub fn rebind(&mut self, node: u64) {
        self.node = node;
        self.revision = None;
        self.gestures.clear();
        self.view_held = None;
        self.drag_at = None;
        self.widget_sets.clear();
        self.backlog.clear();
        self.message.clear();
        self.feeds.clear();
        self.feed_timer.stop();
        self.own_ui = None;
        self.own_toggled = false;
        if let Some(pick) = self.pick_return.as_mut() {
            pick.node = node;
        }
        self.out.push((Request::List, "params.list", json!({"node": node})));
        self.out.push((Request::OwnUi(node), "window.info", json!({"node": node})));
        self.values_again();
        self.show();
    }

    /// The host's own page drawn from its layout file (the PART page, #531): nothing is asked of the engine; `local` gives
    /// the parameters, and the values set go out as `params.set` for the shell to apply.
    pub fn open_local(&mut self, name: &str, layout: &str) {
        let ui = self.ui.clone();
        let generation = self.chosen_generation.wrapping_add(1);
        #[cfg(test)]
        let grid = self.grid;
        *self = Screen { ui, name: name.into(), coalesce: self.coalesce, local: true, layout_texts: vec![layout.to_string()], chosen_generation: generation, ..Screen::new_detached() };
        #[cfg(test)]
        {
            self.grid = grid;
        }
        self.show();
    }

    pub fn is_local(&self) -> bool {
        self.local
    }

    pub fn node(&self) -> u64 {
        self.node
    }

    /// The host page's parameters (as `params.list` words them), values and value texts, whole: listed again only when
    /// the parameters changed (the page and tab stay), a value being changed kept.
    pub fn local(&mut self, list: &Value, values: &[(u32, f64)], texts: HashMap<(u32, u64), String>, edited: std::collections::HashSet<u32>, message: &str) {
        self.message = message.to_string();
        self.edited = edited;
        if listed_parameters(list) != self.params[..self.own] {
            let entry = self.entry;
            self.listed(list);
            self.out.clear();
            self.entry = entry.min(self.entries.len().saturating_sub(1));
            self.keep_cursor(Screen::relayout);
        }
        self.texts = texts;
        let mut watched = false;
        for &(id, v) in values {
            if !self.gestures.contains(&id) && self.values.insert(id, v) != Some(v) {
                watched |= self.picked.is_some_and(|k| self.params.iter().position(|p| p.id == id).is_some_and(|i| self.layouts[k].watches(i)));
            }
        }
        if watched {
            self.keep_cursor(Screen::relayout);
        }
        self.show();
    }

    fn new_detached() -> Screen {
        Screen {
            ui: slint::Weak::default(),
            part: 0,
            morph: None,
            ready_menu: None,
            shared: false,
            node: 0,
            name: String::new(),
            params: vec![],
            own: 0,
            model: Model::default(),
            entries: vec![],
            entry: 0,
            strip: None,
            sides: [0; 3],
            values: HashMap::new(),
            texts: HashMap::new(),
            texts_taken: 0,
            laid: Laid::default(),
            width: 0.,
            gap: grid::SECTION_GAP,
            cursor: None,
            pointer_focused: false,
            edit: Edit::None,
            learn: Learn::default(),
            scroll: 0.,
            list_cursor: 0,
            list_scroll: Cursor::default(),
            list_follow: true,
            search: String::new(),
            wanted: None,
            gestures: vec![],
            view_held: None,
            message: String::new(),
            assigning: Default::default(),
            published: Value::Null,
            height: 0.,
            room: 0.,
            long: false,
            waiting: vec![],
            modulated: HashMap::new(),
            wiring: Wiring::default(),
            assignments: vec![],
            out: vec![],
            texts_out: 0,
            backlog: VecDeque::new(),
            coalesce: false,
            due: false,
            drag_at: None,
            widget_sets: vec![],
            settle_timer: slint::Timer::default(),
            layout_texts: vec![],
            layouts: vec![],
            picked: None,
            generated: false,
            own_ui: None,
            own_toggled: false,
            selected: HashMap::new(),
            ranges: HashMap::new(),
            declared: None,
            local: false,
            edited: Default::default(),
            chosen: vec![],
            chosen_generation: 0,
            revision: None,
            pick: None,
            pick_return: None,
            plugin: Default::default(),
            stops: vec![],
            widget_note: String::new(),
            #[cfg(feature = "widgets")]
            lives: vec![],
            #[cfg(feature = "widgets")]
            epoch: 0,
            #[cfg(feature = "widgets")]
            waits: vec![],
            #[cfg(feature = "widgets")]
            widget_sizes: vec![],
            feeds: HashMap::new(),
            feed_timer: slint::Timer::default(),
            feed_out: false,
            feed_wait: FEED_SOON,
            #[cfg(test)]
            grid: false,
        }
    }

    /// The headings and parameters of the page (or tab) shown; while searching, the parameters of every
    /// page whose name or module has the text, each module's under its whole path.
    fn groups(&self) -> Vec<(String, Vec<usize>)> {
        if !self.search.is_empty() {
            let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
            let query = self.search.to_lowercase();
            for (i, p) in self.params.iter().enumerate() {
                if !p.hidden() && (p.name.to_lowercase().contains(&query) || p.module.to_lowercase().contains(&query)) {
                    let heading = if p.module.is_empty() { "Main".to_string() } else { p.module.clone() };
                    match groups.iter_mut().find(|g| g.0 == heading) {
                        Some(g) => g.1.push(i),
                        None => groups.push((heading, vec![i])),
                    }
                }
            }
            return groups;
        }
        let Some(e) = self.entries.get(self.entry) else { return vec![] };
        let mut groups = self.model.groups(e.page, e.tab);
        if let Some(l) = self.picked.map(|k| &self.layouts[k]) {
            for g in &mut groups {
                let heading = g.0.clone();
                g.1.retain(|&i| !self.params[i].hidden() && l.shown(e.page, e.tab, &heading, i, &|q| self.value(&self.params[q]), &|t| self.selected_row(t)));
            }
            groups.retain(|g| !g.1.is_empty());
        }
        groups
    }

    /// The layout files of the plugin opened (read beside its build): drawn instead of the generated editor for the
    /// screen modes they cover.
    pub fn set_layouts(&mut self, texts: Vec<String>) {
        self.layout_texts = texts;
        // A page opened: each of its widgets is compiled at most once while it is shown.
        #[cfg(feature = "widgets")]
        crate::widgets::page_opened(&self.ui);
    }

    /// The plugin whose layouts these are: its id, its version and its `Layouts` folder (a widget's file is there).
    pub fn set_plugin(&mut self, id: &str, version: &str, layouts: Option<std::path::PathBuf>) {
        self.plugin = (id.into(), version.into(), layouts);
    }

    /// The widgets of the page (or nested page) shown (none while searching or on the generated editor).
    fn page_widgets(&self) -> Vec<plugin_layout::Widget> {
        let (page, tab) = self.entries.get(self.entry).map_or((0, None), |e| (e.page, e.tab));
        match (self.picked, self.search.is_empty()) {
            (Some(k), true) => self.layouts[k].pages.get(page).map_or(vec![], |p| p.widgets.iter().filter(|w| w.tab == tab && !self.widget_hidden(w)).cloned().collect()),
            _ => vec![],
        }
    }

    /// Whether every parameter a widget binds is hidden: it is not drawn, nor its fallback's heading.
    fn widget_hidden(&self, w: &plugin_layout::Widget) -> bool {
        !w.params.is_empty() && w.params.iter().all(|&i| self.params[i].hidden())
    }

    /// The parameters the page's widgets map onto the screen knobs for their selections' chosen entries (#736), in
    /// widget order, duplicates once: each entry's indices into that widget's bound parameters, resolved by the reader.
    fn widget_knobs(&self) -> Vec<usize> {
        let mut out = Vec::new();
        for w in self.page_widgets() {
            let Some(id) = w.selection.as_deref() else { continue };
            let row = self.selected_row(id).saturating_sub(1) as usize;
            let Some(entry) = w.knobs.get(row) else { continue };
            for &i in entry {
                if i < self.own && !self.params[i].hidden() && !out.contains(&i) {
                    out.push(i);
                }
            }
        }
        out
    }

    /// Which of the page's widgets are drawn (the runtime's compiled ones), and the others' fallbacks. Without the
    /// `widgets` feature every widget is its fallback.
    fn look_widgets(&mut self) {
        let n = self.page_widgets().len();
        self.stops = vec![None; n];
        self.widget_note.clear();
        #[cfg(feature = "widgets")]
        {
            use crate::widgets::{look, Live, Look};
            self.epoch = crate::widgets::epoch();
            self.lives.resize_with(n, || None);
            self.widget_sizes.resize(n, None);
            self.waits = vec![None; n];
            let Some(ui) = self.ui.upgrade() else { return };
            let widgets = self.page_widgets().to_vec();
            for (w, widget) in widgets.iter().enumerate() {
                // A page draws at most as many widgets as the cache holds, so its own never push each other out.
                let look = if w < crate::widgets::CACHED {
                    look(&self.plugin.0, &self.plugin.1, self.plugin.2.as_deref(), widget)
                } else {
                    Look::Fallback(format!("a page draws at most {} widgets", crate::widgets::CACHED))
                };
                match look {
                    Look::Ready(ready) => {
                        let palette = self.picked.map_or(&[][..], |k| &self.layouts[k].palette);
                        if self.lives[w].as_ref().is_none_or(|l| l.key != ready.key || !l.has_palette(palette)) {
                            let names: Vec<String> = widget.params.iter().map(|&i| self.params[i].name.clone()).collect();
                            self.lives[w] = Some(Live::new(&ui, ready, widget.params.len(), widget.data.len(), palette.to_vec(), names));
                            self.widget_sizes[w] = None;
                        }
                        self.stops[w] = self.lives[w].as_ref().map(Live::stops);
                    }
                    Look::Waiting(key, folder) => {
                        self.lives[w] = None;
                        self.widget_sizes[w] = None;
                        self.waits[w] = Some((key, folder));
                    }
                    Look::Fallback(why) => {
                        self.lives[w] = None;
                        self.widget_sizes[w] = None;
                        self.widget_note = format!("{} is shown as plain controls: {why}.", widget.source);
                    }
                }
            }
        }
    }

    /// The waiting widgets queued for the idle compile at the size they were laid out at, and the drawn ones placed.
    #[cfg(feature = "widgets")]
    fn place_widgets(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let widgets = self.page_widgets().to_vec();
        for (w, widget) in widgets.iter().enumerate() {
            if let (Some((key, folder)), Some(r)) = (self.waits.get(w).cloned().flatten(), self.laid.widgets.get(w)) {
                let choices = widget.selection.as_deref().and_then(|id| self.entries_of(id)).unwrap_or(0) as usize;
                crate::widgets::want(&ui, key, folder, (r.w, r.h), widget.params.len(), widget.data.len(), choices);
            }
        }
        let places: Vec<crate::WidgetPlace> = self
            .lives
            .iter()
            .zip(&self.laid.widgets)
            .filter_map(|(l, r)| l.as_ref().map(|l| crate::WidgetPlace { x: r.x, y: r.y, w: r.w, h: r.h, factory: l.factory.clone() }))
            .collect();
        self.widget_sizes.resize(self.lives.len(), None);
        for ((l, r), last) in self.lives.iter().zip(&self.laid.widgets).zip(&mut self.widget_sizes) {
            if let Some(live) = l {
                let size = (r.w, r.h);
                if last.is_some_and(|prev| (prev.0 - size.0).abs() > 0.5 || (prev.1 - size.1).abs() > 0.5) {
                    live.mark_restop();
                }
                *last = Some(size);
            } else {
                *last = None;
            }
        }
        let state = ui.global::<crate::WidgetState>();
        if let Some(m) = sync(state.get_places(), places, |a, b| (a.x, a.y, a.w, a.h) == (b.x, b.y, b.w, b.h) && a.factory == b.factory) {
            state.set_places(m);
        }
    }

    /// The page index of the layout entry currently drawn (0 if none).
    fn current_page(&self) -> usize {
        self.entries.get(self.entry).map_or(0, |e| e.page)
    }

    /// The selected row (from 1) of a table of the layout, or the entry of a selection, on the page drawn.
    fn selected_row(&self, table: &str) -> u64 {
        let page = self.current_page();
        self.selected.iter().find(|((p, k), _)| *p == page && k == table).map_or(1, |(_, &r)| r)
    }

    /// The layout's selection a parameter of the host's own stands for (#716).
    fn selection_of(&self, id: u32) -> Option<&plugin_layout::Selection> {
        let k = self.params.get(self.own..)?.iter().position(|p| p.id == id)?;
        self.layouts.get(self.picked?)?.selections.get(k)
    }

    /// The layout's item picker a parameter of the host's own stands for (RFC 0052): after the selections.
    fn picker_of(&self, id: u32) -> Option<&plugin_layout::Picker> {
        let l = self.layouts.get(self.picked?)?;
        let k = self.params.get(self.own..)?.iter().position(|p| p.id == id)?;
        l.pickers.get(k.checked_sub(l.selections.len())?)
    }

    /// The pickers of the layout drawn.
    fn pickers(&self) -> &[plugin_layout::Picker] {
        self.picked.and_then(|k| self.layouts.get(k)).map_or(&[], |l| &l.pickers[..])
    }

    /// What a picker plays, as `assets.chosen` said.
    fn chosen_of(&self, picker: &str) -> Option<&Chosen> {
        self.chosen.iter().find(|c| c.picker == picker)
    }

    /// `assets.chosen` asked again (the page entered, a choice made or undone, a filter's parameter moved), when the
    /// layout drawn has pickers. Each request invalidates older answers, including ones already in flight; an unsent
    /// older request is replaced rather than left to answer a stale filter.
    pub fn ask_chosen(&mut self) {
        if self.pickers().is_empty() || self.local {
            return;
        }
        self.chosen_generation = self.chosen_generation.wrapping_add(1);
        self.out.retain(|o| !matches!(&o.0, Request::Chosen(_)));
        let request = self.chosen_request();
        self.out.push((request, "assets.chosen", json!({"node": self.node})));
    }

    /// The request for the current page and, while its Library picker is open, that picker's identity and filter.
    pub(crate) fn chosen_request(&self) -> Request {
        Request::Chosen(ChosenRequest { node: self.node, generation: self.chosen_generation, pick: self.current_pick() })
    }

    /// The opening picker as it is now: a relayout may regenerate host parameter IDs, but not this picker's identity.
    fn current_pick(&self) -> Option<crate::library::Pick> {
        let returned = self.pick_return.as_ref()?;
        let picker = self.pickers().iter().find(|p| {
            p.id == returned.picker && p.item_type == returned.item_type && p.max_version == returned.max_version
        })?;
        let mut pick = returned.clone();
        pick.filter = picker.filter.clone().map(|(field, _)| field);
        pick.fits = self.filter_value(picker);
        Some(pick)
    }

    fn chosen_request_current(&self, request: &ChosenRequest) -> bool {
        if request.node != self.node || request.generation != self.chosen_generation {
            return false;
        }
        match (&request.pick, self.pick_return.as_ref()) {
            // A page-wide answer describes every picker of this node and layout; the shell checks the current row.
            (None, _) => true,
            (Some(want), Some(_)) => self.current_pick().is_some_and(|have| want.same_picker(&have) && want.same_filter(&have)),
            _ => false,
        }
    }

    /// Whether an answer can update the Library's currently open picker, not merely the same-named picker on another node.
    /// A page-wide answer is also valid: it carries every picker of this node and layout, and the answer is checked below.
    pub(crate) fn chosen_request_matches_pick(&self, request: &ChosenRequest, pick: &crate::library::Pick) -> bool {
        request.node == self.node
            && request.generation == self.chosen_generation
            && request.pick.as_ref().is_none_or(|want| want.same_picker(pick) && want.same_filter(pick))
            && pick.node == self.node
    }

    /// The picker a press opened, for the shell to show (the Library's list for its type, library/pick.rs).
    pub fn take_pick(&mut self) -> Option<crate::library::Pick> {
        self.pick.take()
    }

    /// A picker left by a route other than Back or Picked: its saved focus and answers are no longer current.
    pub fn cancel_pick_return(&mut self) {
        self.pick_return = None;
        self.pick = None;
        self.chosen_generation = self.chosen_generation.wrapping_add(1);
    }

    #[cfg(test)]
    pub fn picker_return_pending(&self) -> bool {
        self.pick_return.is_some()
    }

    /// The picker's choice: one `assets.choose`; the element's name follows when `assets.chosen` answers again.
    pub fn choose_item(&mut self, picker: &str, id: &str, sha256: &str) {
        self.message.clear();
        let request = ChooseRequest { node: self.node, picker: picker.into(), generation: self.chosen_generation };
        self.out.push((Request::Choose(request), "assets.choose", json!({"node": self.node, "picker": picker, "id": id, "sha256": sha256})));
    }

    /// Whether an assets.choose answer still belongs to this page and picker generation.
    pub(crate) fn choose_request_current(&self, request: &ChooseRequest) -> bool {
        request.node == self.node
            && request.generation == self.chosen_generation
            && self.pickers().iter().any(|p| p.id == request.picker)
    }

    /// The filter parameter's value of picker `p` now: the page's value, else what `assets.chosen` said.
    fn filter_value(&self, p: &plugin_layout::Picker) -> Option<(String, i64)> {
        let (field, param) = p.filter.clone()?;
        let value = self.values.get(&param).map(|v| v.round() as i64).or_else(|| self.chosen_of(&p.id)?.filter_value)?;
        Some((field, value))
    }

    /// The value the open picker filters by, when `param` is its filter's parameter.
    pub fn fits_now(&self, picker: &str) -> Option<i64> {
        self.pickers().iter().find(|p| p.id == picker).and_then(|p| self.filter_value(p)).map(|f| f.1)
    }

    /// Whether a parameter is the host's own (a selection's), which the engine never hears of.
    fn host_param(&self, id: u32) -> bool {
        self.params.get(self.own..).is_some_and(|ps| ps.iter().any(|p| p.id == id))
    }

    /// A selection (or a table) set to its entry `row` (from 1; one it does not have is dropped): the page laid out again
    /// for what follows it, the cursor and an edit staying on the tile they were on.
    fn choose_entry(&mut self, id: &str, row: u64) {
        let Some(count) = self.entries_of(id) else { return };
        if !(1..=count).contains(&row) || self.selected_row(id) == row {
            return;
        }
        self.selected.insert((self.current_page(), id.to_owned()), row);
        self.keep_cursor(Screen::relayout);
    }

    /// The tiles changed by `change`, the cursor and an edit staying on the parameter's stop they were on. A widget's stop is
    /// found by the parameter it names, wherever it is listed now, else by its place in the widget's list; a gesture and an
    /// edit never go on to another parameter.
    fn keep_cursor(&mut self, change: impl FnOnce(&mut Screen)) {
        self.apply_drag(); // a drag waiting to be sent names its tile by its place on the page as it was
        let on = |s: &Screen, c: usize| s.laid.tiles.get(c).and_then(|t| Some((s.params.get(t.param)?.id, t.stop)));
        let old = self.cursor;
        let at = old.and_then(|c| on(self, c));
        change(self);
        let widget = |stop: Option<(usize, usize)>| stop.map(|s| s.0);
        let find = |same: &dyn Fn(u32, Option<(usize, usize)>) -> bool| (0..self.laid.tiles.len()).find(|&c| on(self, c).is_some_and(|(id, stop)| same(id, stop)));
        self.cursor = at.and_then(|(param, stop)| {
            find(&|p, s| (p, s) == (param, stop))
                .or_else(|| find(&|p, s| p == param && widget(s) == widget(stop)))
                .or_else(|| find(&|_, s| stop.is_some() && s == stop))
        });
        let held = self.cursor.filter(|&c| at.is_some_and(|at| on(self, c).is_some_and(|now| now.0 == at.0)));
        self.edit = match self.edit {
            Edit::Value(e, part) if Some(e) == old => held.map_or(Edit::None, |c| Edit::Value(c, part)),
            Edit::List(e) if Some(e) == old => held.map_or(Edit::None, Edit::List),
            Edit::Learn(e) if Some(e) == old => held.map_or(Edit::None, Edit::Learn),
            edit => edit,
        };
        if at.is_some() && held.is_none() {
            self.end_gestures();
        }
    }

    /// How many entries a selection on the page drawn has, or rows a table on it, by its id.
    fn entries_of(&self, id: &str) -> Option<u64> {
        let l = self.layouts.get(self.picked?)?;
        let p = l.pages.get(self.current_page())?;
        p.items
            .iter()
            .filter_map(|i| i.param.checked_sub(self.own).and_then(|k| l.selections.get(k)))
            .find(|s| s.id == id)
            .map(|s| s.count)
            .or_else(|| p.items.iter().filter_map(|i| i.table.as_ref()).filter(|(t, _)| t == id).map(|(_, r)| *r).max())
    }

    /// The table row the cursor is on, with its table: the row selected follows the cursor onto a table's tile, and stays
    /// where it was while the cursor is elsewhere. The page is laid out again where the selection changed.
    fn follow_row(&mut self) {
        let Some(k) = self.picked else { return };
        let page = self.entries.get(self.entry).map_or(0, |e| e.page);
        let Some(param) = self.cursor.and_then(|c| self.laid.tiles.get(c)).map(|t| t.param) else { return };
        let Some((table, row)) = self.layouts[k].pages.get(page).and_then(|p| p.items.iter().find(|i| i.param == param && i.table.is_some())).and_then(|i| i.table.clone()) else { return };
        if self.selected_row(&table) != row {
            self.selected.insert((page, table), row);
            self.relayout();
            // The tiles after the table changed: the cursor stays on its parameter.
            self.cursor = self.laid.tiles.iter().position(|t| t.param == param);
        }
    }

    /// The host's pick between the plugin's own UI and the generated editor, for the room the page has below the top bar.
    pub fn own_pick(&self) -> oscairn_package::ui::Pick {
        let platform = oscairn_package::rules::platform();
        oscairn_package::ui::pick(self.own_ui.as_ref(), &platform, self.width as u32, self.room as u32, self.own_toggled)
    }

    /// The calm line the pick puts in the editor's header, where it says one.
    fn own_line(&self) -> Option<&'static str> {
        use oscairn_package::ui::Pick;
        match self.own_pick() {
            Pick::Generated(why) => why.line(),
            // The module's surface covers the editor while it shows (on a desktop, a window of its own).
            Pick::Custom { .. } => None,
        }
    }

    /// The UI module to run for the page's plugin, where the pick is its own screen (RFC 0048 step 7).
    pub fn own_module(&self) -> Option<&oscairn_package::ui::Module> {
        match self.own_pick() {
            oscairn_package::ui::Pick::Custom { module, .. } if !self.local => self.own_ui.as_ref()?.modules.get(module),
            _ => None,
        }
    }

    /// Performance inputs declared in the plugin's `ui.inputs` manifest (RFC 0048 step 7a).
    pub fn own_inputs(&self) -> &[String] {
        self.own_ui.as_ref().map_or(&[], |u| u.inputs.as_slice())
    }

    /// Back held, the module stopped or hung: the generated editor, as the bar's toggle gives it (RFC 0048 "Input on devices").
    pub fn own_generated(&mut self) {
        if self.own_module().is_some() {
            self.own_toggled = !self.own_toggled;
            self.show();
        }
    }

    /// The view toggle of the top bar: the layout, or the generated editor.
    fn toggle_view(&mut self) {
        self.generated = !self.generated;
        self.cursor = None;
        self.scroll = 0.;
        self.relayout();
        self.ask_values();
        self.show();
    }

    /// The height layout `l` would have: the room less its own strips of tabs, not those of the page shown now nor the message
    /// line, which are the generated editor's while it is drawn and would keep a layout that fits out (#825).
    fn layout_height(&self, l: &plugin_layout::Layout) -> f32 {
        let Some(ui) = self.ui.upgrade().filter(|_| self.room > 0.) else { return 405. };
        let (g, t) = (ui.global::<GridState>(), ui.global::<crate::Theme>());
        let levels = [
            l.pages.len() > 1,
            l.pages.iter().any(|p| if p.groups.is_empty() { p.tabs.len() > 1 } else { p.groups.len() > 1 }),
            l.pages.iter().any(|p| p.groups.iter().any(|g| g.1.len() > 1)),
        ];
        // A level's side is its own, else the one of the level over it, else the host's (TabPages).
        let mut side = g.get_layout();
        let mut height = self.room;
        for (has, place) in levels.into_iter().zip(l.places) {
            side = if place >= 0 { place } else { side };
            height -= match side {
                0 if has => t.get_touch() + t.get_gap(),
                2 if has => g.get_strip_height(),
                _ => 0.,
            };
        }
        height
    }

    /// The layout for the screen's size, or the generated editor: the pages built again when the choice changes.
    fn pick_layout(&mut self) {
        let pick = plugin_layout::pick(&self.layouts, self.width, |l| self.layout_height(l)).filter(|_| !self.generated);
        if pick == self.picked && !self.model.pages.is_empty() {
            return;
        }
        if pick != self.picked {
            self.chosen_generation = self.chosen_generation.wrapping_add(1);
        }
        self.picked = pick;
        self.ranges.clear();
        // The layout's selections, each a parameter of the host's own after the plugin's (`Layout::selections`), with an
        // id no parameter of the plugin has.
        self.params.truncate(self.own);
        let selections = pick.map_or(vec![], |k| self.layouts[k].selections.clone());
        let used: Vec<u32> = self.params.iter().map(|p| p.id).collect();
        let mut free = (0..u32::MAX).rev().filter(move |id| !used.contains(id));
        for s in selections {
            let Some(id) = free.next() else { break };
            self.params.push(Param { id, name: s.name, min: 1., max: s.count as f64, default: 1., stepped: true, widget: "buttons".into(), ..Param::default() });
        }
        // Then its item pickers (RFC 0052), each one focus stop that opens the picker.
        for p in pick.map_or(vec![], |k| self.layouts[k].pickers.clone()) {
            let Some(id) = free.next() else { break };
            self.params.push(Param { id, name: p.label, widget: "picker".into(), ..Param::default() });
        }
        // Then its keyboards (#531), which show the page's key ranges and set nothing of their own.
        for id in free.take(pick.map_or(0, |k| self.layouts[k].keyboards)) {
            self.params.push(Param { id, name: "Keyboard".into(), max: 127., stepped: true, widget: "keyboard".into(), ..Param::default() });
        }
        if let Some(k) = pick {
            for item in self.layouts[k].pages.iter().flat_map(|p| &p.items) {
                if let Some(high) = item.high {
                    self.ranges.insert(self.params[item.param].id, self.params[high].id);
                }
            }
        }
        self.model = match pick {
            Some(k) => plugin_layout::model(&self.layouts[k]),
            // The hidden parameters come after the others (`listed_parameters`).
            None => Model::build(&self.params[..self.params.iter().position(Param::hidden).unwrap_or(self.params.len())], self.declared.as_ref()),
        };
        self.entries = self.model.entries();
        self.entry = self.entry.min(self.entries.len().saturating_sub(1));
    }

    /// The value texts of a stepped parameter's values: the plugin's where known, else the numbers;
    /// and whether all are the plugin's.
    fn labels(&self, p: &Param) -> (Vec<String>, bool) {
        let mut all = true;
        let labels = (0..p.values().min(64))
            .map(|k| {
                let v = p.min + k as f64;
                self.texts.get(&(p.id, v.to_bits())).cloned().unwrap_or_else(|| {
                    all = false;
                    tidy(v)
                })
            })
            .collect();
        (labels, all)
    }

    fn control(&self, i: usize) -> Control {
        let p = &self.params[i];
        let (labels, known) = self.labels(p);
        let labels = if known { &labels[..] } else { &[] };
        // A layout's element names the control (shortcut: a parameter in two elements of a page takes the first's).
        let page = self.entries.get(self.entry).map_or(0, |e| e.page);
        let named = self.picked.and_then(|k| self.layouts[k].pages.get(page)?.items.iter().find(|x| x.param == i && !x.widget.is_empty()));
        match named {
            Some(x) => {
                let widget = match (x.widget, x.style) {
                    ("slider", Some("vertical")) => "vslider",
                    ("list", Some("segmented")) => "buttons",
                    (w, _) => w,
                };
                let mut q = Param { widget: widget.into(), ..p.clone() };
                if let Some(high) = x.high {
                    q.range_high = Some(self.params[high].id);
                }
                grid::control(&q, labels, &self.params)
            }
            None => grid::control(p, labels, &self.params),
        }
    }

    fn relayout(&mut self) {
        self.pick_layout();
        self.look_widgets();
        let groups = self.groups();
        let (placed, groups) = self.split_placed(groups);
        // The page can be taller than the view: the shared scroll bar shows, in the lane the tiles leave by the
        // theme's scroll gap (issue #269). Laid out first at the width given, to know; if it overflows, again
        // narrower by the lane so the bar never draws over a tile.
        self.laid = self.lay(&groups, &placed, self.width);
        let view = if self.height > 0. { self.height } else { 405. };
        let lane = self.scroll_lane();
        self.long = lane > 0. && self.laid.height > view;
        if self.long {
            self.laid = self.lay(&groups, &placed, (self.width - lane).max(0.));
        }
        if self.cursor.is_some_and(|c| c >= self.laid.tiles.len()) {
            self.cursor = None;
        }
        #[cfg(feature = "widgets")]
        self.place_widgets();
        self.publish();
    }

    /// The page's controls with a `place` (the parameter and its cells), and the groups without them. While searching
    /// nothing is placed.
    fn split_placed(&self, groups: Vec<Group>) -> (Vec<(usize, plugin_layout::Place)>, Vec<Group>) {
        let (Some(l), true) = (self.picked.map(|k| &self.layouts[k]), self.search.is_empty()) else { return (vec![], groups) };
        let (page, tab) = self.entries.get(self.entry).map_or((0, None), |e| (e.page, e.tab));
        // A widget drawn hides its fallback's controls (a parameter this page shows elsewhere too stays, at its place there).
        let items = l.pages.get(page).map_or(&[][..], |p| &p.items[..]);
        let widgets = self.page_widgets();
        let drawn: Vec<&plugin_layout::Widget> = widgets.iter().zip(&self.stops).filter(|(_, s)| s.is_some()).map(|(w, _)| w).collect();
        let fallback = |k: usize| drawn.iter().any(|w| w.items.contains(&k));
        let shown = |i: usize| items.iter().enumerate().find(|(k, x)| x.param == i && x.tab == tab && !fallback(*k)).map(|(_, x)| x);
        let hidden = |i: usize| items.iter().enumerate().any(|(k, x)| x.param == i && fallback(k)) && shown(i).is_none();
        let groups: Vec<Group> = groups.into_iter().map(|(h, m)| (h, m.into_iter().filter(|&i| !hidden(i)).collect::<Vec<_>>())).filter(|g| !g.1.is_empty()).collect();
        let mut placed: Vec<(usize, plugin_layout::Place)> = vec![];
        for i in groups.iter().flat_map(|g| g.1.iter().copied()) {
            if let Some(at) = shown(i).and_then(|x| x.place) {
                placed.push((i, at));
            }
        }
        placed.sort_by_key(|p| (p.1.y, p.1.x)); // the dial walks them in reading order
        let groups = groups.into_iter().map(|(h, m)| (h, m.into_iter().filter(|i| !placed.iter().any(|p| p.0 == *i)).collect::<Vec<_>>())).filter(|g| !g.1.is_empty()).collect();
        (placed, groups)
    }

    /// The groups flowed on the grid, the placed controls at their cells of the layout's grid above them (a row of cells is
    /// as high as its controls need and its share of the view's height left: a page that does not fit scrolls).
    fn lay(&self, groups: &[(String, Vec<usize>)], placed: &[(usize, plugin_layout::Place)], width: f32) -> grid::Laid {
        if self.lists() {
            let (row, gap) = self.ui.upgrade().map_or((22., 4.), |ui| {
                let theme = ui.global::<crate::Theme>();
                (theme.get_list_row(), theme.get_list_gap())
            });
            return grid::list_layout(&self.params, groups, width, row, gap, &|i| self.control(i));
        }
        let mut flowed = grid::layout(&self.params, groups, width, self.gap, &|i| self.control(i));
        let page = self.entries.get(self.entry).map_or(0, |e| e.page);
        let tab = self.entries.get(self.entry).and_then(|e| e.tab);
        // The page's widgets at their places (each a drawn one's stops or its fallback's controls); a drawn one's
        // fallback headings are left out.
        let widgets = self.page_widgets();
        let drawn = |k: usize| widgets.iter().zip(&self.stops).any(|(w, s)| s.is_some() && w.labels.contains(&k));
        let labels: Vec<(String, plugin_layout::Place)> = self
            .picked
            .and_then(|k| self.layouts[k].pages.get(page))
            .filter(|_| self.search.is_empty())
            .map_or(vec![], |p| p.labels.iter().enumerate().filter(|(k, l)| l.2 == tab && !drawn(*k) && !p.widgets.iter().any(|w| w.labels.contains(k) && self.widget_hidden(w))).map(|(_, l)| (l.0.clone(), l.1)).collect());
        let leds = self
            .picked
            .filter(|_| self.search.is_empty())
            .map_or(vec![], |k| self.layouts[k].leds(page, tab, &|q| self.value(&self.params[q]), &|t| self.selected_row(t)));
        let Some(l) = self.picked.map(|k| &self.layouts[k]).filter(|_| !placed.is_empty() || !widgets.is_empty() || !leds.is_empty()) else { return flowed };
        let columns = l.grid.0 as f32;
        let column = ((width - self.gap * (columns - 1.)) / columns).max(1.);
        // Each row of cells as high as the controls on it need (a tile, a knob's tile, a drawbar two tiles, each shared
        // over the rows it spans; a heading's height where only a placed heading is; a tile where none is).
        // The rows down to the last one the page uses: a page shorter than the file's grid is not padded to it.
        let rows = placed.iter().map(|(_, at)| at.y + at.h).chain(labels.iter().map(|(_, at)| at.y + at.h)).chain(widgets.iter().map(|w| w.place.y + w.place.h)).chain(leds.iter().map(|l| l.place.y + l.place.h)).max().unwrap_or(1).min(l.grid.1) as usize;
        let mut row_h = vec![0f32; rows];
        let mut headed = vec![false; rows];
        for at in labels.iter().map(|l| l.1).chain(leds.iter().map(|l| l.place)) {
            headed[at.y as usize] = true;
            row_h[at.y as usize] = row_h[at.y as usize].max(grid::HEADING);
        }
        for &(param, at) in placed {
            // A button or a read-only value says all it has on one line.
            let need = match self.control(param) {
                Control::Knob => grid::TILE + grid::KNOB_EXTRA,
                Control::Drawbar | Control::VSlider => 2. * grid::TILE,
                Control::Button | Control::Value | Control::Picker => grid::LINE,
                Control::Jack => grid::JACK,
                _ => grid::TILE,
            } / at.h as f32;
            for r in &mut row_h[at.y as usize..(at.y + at.h) as usize] {
                *r = r.max(need);
            }
        }
        // A widget is drawn at least a tile high a row, and takes its rows' share of the view as an upright control does.
        for at in widgets.iter().map(|w| w.place) {
            for r in &mut row_h[at.y as usize..(at.y + at.h) as usize] {
                *r = r.max(grid::TILE);
            }
        }
        // A row whose controls are all hidden, by their rules or as parameters, takes no room, nor the gap under it.
        let covers = |at: plugin_layout::Place, r: usize| (at.y as usize..(at.y + at.h) as usize).contains(&r);
        let ruled = |r: usize| l.pages.get(page).is_some_and(|p| p.items.iter().any(|x| x.tab == tab && x.place.is_some_and(|at| covers(at, r))) || p.widgets.iter().any(|w| w.tab == tab && covers(w.place, r)) || p.leds.iter().any(|x| x.tab == tab && covers(x.place, r)));
        let gone: Vec<bool> = (0..rows).map(|r| row_h[r] == 0. && ruled(r)).collect();
        let live = gone.iter().filter(|g| !**g).count().max(1) as f32;
        for (h, gone) in row_h.iter_mut().zip(&gone).filter(|(h, _)| **h == 0.) {
            *h = if *gone { -self.gap } else { grid::TILE };
        }
        let view = if self.height > 0. { self.height } else { 405. };
        // A page whose rows do not fit the view as tiles draws a row of one-row controls on one line each (`grid::LINE`):
        // a knob, a drawbar or an upright slider keeps its tile, and the page scrolls if it still does not fit.
        // A row of buttons and values alone is a line wherever the page is.
        let fits = |row_h: &[f32]| row_h.iter().sum::<f32>() + self.gap * (rows as f32 - 1.) <= view + 0.5;
        let squeeze = !fits(&row_h);
        let mut lined = vec![false; rows];
        for (r, h) in row_h.iter_mut().enumerate() {
            let on: Vec<_> = placed.iter().filter(|(_, at)| (at.y as usize..(at.y + at.h) as usize).contains(&r)).collect();
            if gone[r] {
                continue;
            }
            let tall = on.iter().any(|&&(param, at)| at.h > 1 || matches!(self.control(param), Control::Knob | Control::Drawbar | Control::VSlider | Control::Keys))
                || widgets.iter().any(|w| (w.place.y as usize..(w.place.y + w.place.h) as usize).contains(&r));
            let short = on.iter().all(|&&(param, _)| matches!(self.control(param), Control::Button | Control::Value | Control::Picker));
            if !tall && !on.is_empty() && (squeeze || short) {
                *h = grid::LINE.max(if headed[r] { grid::HEADING } else { 0. });
                lined[r] = true;
            } else if squeeze && on.is_empty() && !headed[r] && !tall {
                *h = grid::LINE;
            }
        }
        // What the view has left is shared among the rows: in full by a row of drawbars or upright sliders (a longer
        // column to pull), at most a fifth of a tile by any other, so a page that fits is not stretched to a tall
        // window's height with its tiles mostly empty.
        let share = ((view - self.gap * (rows as f32 - 1.) - row_h.iter().sum::<f32>()) / live).max(0.);
        let spare: Vec<f32> = (0..rows)
            .map(|r| {
                let upright = placed.iter().any(|&(param, at)| (at.y as usize..(at.y + at.h) as usize).contains(&r) && matches!(self.control(param), Control::Drawbar | Control::VSlider))
                    || widgets.iter().any(|w| (w.place.y as usize..(w.place.y + w.place.h) as usize).contains(&r));
                if gone[r] { 0. } else if upright { share } else { share.min(grid::TILE / 5.) }
            })
            .collect();
        let row_y: Vec<f32> = row_h.iter().zip(&spare).scan(0., |y, (h, s)| Some(std::mem::replace(y, *y + h + s + self.gap))).collect();
        let cells = |at: plugin_layout::Place| {
            let (top, end) = (at.y as usize, (at.y + at.h) as usize - 1);
            grid::Rect { x: at.x as f32 * (column + self.gap), y: row_y[top], w: at.w as f32 * column + (at.w - 1) as f32 * self.gap, h: row_y[end] + row_h[end] + spare[end] - row_y[top] }
        };
        let learns = |param: usize| l.pages.get(page).and_then(|p| p.items.iter().find(|x| x.param == param)).filter(|x| x.learn).and_then(|x| x.high);
        let mut tiles: Vec<grid::Tile> = placed
            .iter()
            .flat_map(|&(param, at)| {
                let (rect, control) = (cells(at), self.control(param));
                let tile = |param, rect, control| grid::Tile { param, rect, control, linked: false, line: lined[at.y as usize], stop: None };
                match learns(param).filter(|_| control == Control::Range) {
                    // A learn button at each end, a touch target wide, and the range between them.
                    Some(high) => {
                        let end = grid::TOUCH + self.gap;
                        let button = |x| grid::Rect { x, w: grid::TOUCH, ..rect };
                        let lane = grid::Rect { x: rect.x + end, w: (rect.w - 2. * end).max(1.), ..rect };
                        vec![tile(param, button(rect.x), Control::Learn), tile(param, lane, control), tile(high, button(rect.x + rect.w - grid::TOUCH), Control::Learn)]
                    }
                    None => vec![tile(param, rect, control)],
                }
            })
            .collect();
        // A drawn widget's stops are tiles at their rectangles, in the widget's order, where its place comes in reading order.
        let widget_rects: Vec<grid::Rect> = widgets.iter().map(|w| cells(w.place)).collect();
        for (w, (widget, stops)) in widgets.iter().zip(&self.stops).enumerate() {
            let Some(stops) = stops else { continue };
            let r = widget_rects[w];
            let at = tiles.iter().position(|t| t.stop.is_none() && placed.iter().find(|p| p.0 == t.param).is_some_and(|p| (p.1.y, p.1.x) > (widget.place.y, widget.place.x))).unwrap_or(tiles.len());
            // A stop names one of the widget's bound parameters (the runtime refuses one that does not); a hidden one has none.
            let stop_tiles = stops.iter().enumerate().filter_map(|(k, s)| Some((k, s, *widget.params.get(s.index)?))).filter(|&(_, _, param)| !self.params[param].hidden()).map(|(k, s, param)| grid::Tile {
                param,
                rect: grid::Rect { x: r.x + s.x * r.w, y: r.y + s.y * r.h, w: s.w * r.w, h: s.h * r.h },
                control: Control::Stop,
                linked: false,
                line: false,
                stop: Some((w, k)),
            });
            tiles.splice(at..at, stop_tiles);
        }
        // A heading sits at the foot of its row, over the controls under it.
        let foot = |at: plugin_layout::Place| {
            let r = at.y as usize;
            grid::Rect { x: at.x as f32 * (column + self.gap), y: row_y[r] + row_h[r] + spare[r] - grid::HEADING, w: at.w as f32 * column + (at.w - 1) as f32 * self.gap, h: grid::HEADING }
        };
        let headings: Vec<(grid::Rect, String)> = labels.iter().map(|(text, at)| (foot(*at), text.clone())).collect();
        // An LED sits as a heading does, so one beside a heading is on its line.
        let leds: Vec<(grid::Rect, String, String)> = leds.iter().map(|l| (foot(l.place), l.label.clone(), l.feed.clone())).collect();
        let bottom = tiles.iter().map(|t| t.rect).chain(widget_rects.iter().copied()).chain(leds.iter().map(|l| l.0)).map(|r| r.y + r.h).fold(0., f32::max);
        if flowed.tiles.is_empty() && flowed.panels.is_empty() && flowed.headings.is_empty() {
            return grid::Laid { tiles, placed_headings: headings, height: bottom.max(1.), widgets: widget_rects, leds, ..Default::default() };
        }
        // What the page flows goes under the placed controls.
        let down = bottom + self.gap;
        flowed.headings.iter_mut().for_each(|h| h.0 += down);
        flowed.placed_headings = headings;
        flowed.cards.iter_mut().for_each(|c| c.y += down);
        flowed.panels.iter_mut().for_each(|p| p.rect.y += down);
        flowed.tiles.iter_mut().for_each(|t| t.rect.y += down);
        flowed.height += down;
        flowed.widgets = widget_rects;
        flowed.leds = leds;
        flowed.tiles.splice(0..0, tiles);
        flowed
    }

    /// The generated editor is a compact list (#509): no layout file is drawn. The dial and the left knob (pane 0) move
    /// the cursor over its rows, the right knob (pane 1) changes the row's value; the engine is told the screen shows a
    /// list, so those knobs navigate rather than play.
    pub fn lists(&self) -> bool {
        #[cfg(test)]
        if self.grid {
            return false;
        }
        self.picked.is_none()
    }

    /// For the grid's own tests (views, masters, every control kind): pages without a layout file drawn on the grid that
    /// draws a layout file's flowed elements, as the generated editor was before it became a list (#509).
    #[cfg(test)]
    pub fn on_grid(mut self) -> Screen {
        self.grid = true;
        self
    }

    /// The right knob (or a wheel) on the cursor's row: its value `by` steps on, in a gesture that ends when the cursor
    /// leaves the row. With no cursor, the first move shows it on the first row in view.
    fn edit_row(&mut self, by: i32) {
        let Some(k) = self.cursor else {
            if self.strip.is_none() {
                self.cursor = self.laid.tiles.iter().position(|t| t.rect.y >= self.scroll - 0.5);
            }
            return;
        };
        let Some(p) = self.param_of(k, 0).filter(|p| !p.readonly()) else { return };
        if !self.gestures.contains(&p.id) {
            self.end_gestures();
            self.begin(p.id);
        }
        self.dial(k, 0, by);
    }

    fn cursor_can_reset(&self) -> bool {
        let Some(k) = self.cursor else { return false };
        let Some(t) = self.laid.tiles.get(k) else { return false };
        let low = &self.params[t.param];
        let high = if t.control == Control::Range { self.high(low) } else { None };
        std::iter::once(low).chain(high).any(|p| !p.readonly() && differs_from_default(p, self.value(p)))
    }

    /// Puts the cursor's tile back at the default the plugin reported (`params.list` `defaultValue`), through the same
    /// `params.set` an edit sends (#511). A read-only parameter, and one already at its default, are left alone; a
    /// range's two ends are each put back.
    fn reset_tile(&mut self) {
        let Some(k) = self.cursor else { return };
        let Some(t) = self.laid.tiles.get(k) else { return };
        let low = self.params[t.param].clone();
        let high = if t.control == Control::Range { self.high(&low).cloned() } else { None };
        for p in high.into_iter().chain(std::iter::once(low)) {
            let to = default_of(&p);
            if !p.readonly() && to != self.value(&p) {
                self.set_once(&p, to);
            }
        }
    }

    /// A wheel turned over a row of the list: the row takes the cursor and its value moves `by` steps.
    pub fn wheel(&mut self, tile: i32, by: i32) {
        let k = tile.max(0) as usize;
        if k >= self.laid.tiles.len() {
            return;
        }
        if self.cursor != Some(k) {
            self.end_gestures();
        }
        self.edit = Edit::None;
        self.strip = None;
        self.cursor = Some(k);
        self.edit_row(by);
        self.show();
    }

    /// The shared scroll bar's lane: its own width and the gap the tiles leave between them and it.
    fn scroll_lane(&self) -> f32 {
        let Some(ui) = self.ui.upgrade() else { return 0. };
        let theme = ui.global::<crate::Theme>();
        theme.get_scroll_lane() + theme.get_scroll_gap()
    }

    /// The engine's `controllers` notification: what its physical controls wait to pick up (`waiting`). The page keeps
    /// the parameters' and repaints only when this node's changed and the page is on screen (`shown` draws them later).
    pub fn controllers(&mut self, state: &Value, on_screen: bool) {
        let waiting: Vec<(u64, u32, f64)> = state["waiting"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|w| w["kind"] == "parameter")
            .filter_map(|w| Some((w["node"].as_u64()?, w["param"].as_u64()? as u32, w["position"].as_f64()?)))
            .collect();
        if waiting != self.waiting {
            let mine = |l: &[(u64, u32, f64)]| l.iter().filter(|w| w.0 == self.node).copied().collect::<Vec<_>>();
            let moved = mine(&waiting) != mine(&self.waiting);
            self.waiting = waiting;
            if on_screen && moved {
                self.show_soon();
            }
        }
    }

    /// The tiles shown, by priority, for the device's screen knobs (as ParameterGrid::publishScreen).
    fn shown_params(&self) -> Vec<usize> {
        if self.params.is_empty() {
            return Vec::new();
        }
        if let Some(knobs) = self.page_knobs() {
            return knobs.iter().map(|k| k.param).collect();
        }
        // A button is pressed, not turned, and a jack is plugged: no knob plays them.
        // A selection is the host's own (no screen knob plays it: the engine does not know it).
        let mut shown: Vec<usize> = self.laid.tiles.iter().filter(|t| !matches!(t.control, Control::Button | Control::Learn | Control::Jack) && t.param < self.own).map(|t| t.param).collect();
        by_priority(&self.params, &mut shown);
        // A layout's selected table row and its detail come first, so the knobs play the row in view.
        let mut first: Vec<usize> = Vec::new();
        let picked = self.picked.is_some();
        if let Some(l) = self.picked.map(|k| &self.layouts[k]) {
            let page = self.entries.get(self.entry).map_or(0, |e| e.page);
            let selected: Vec<usize> = l.pages.get(page).map_or(vec![], |p| p.items.iter().filter(|i| i.table.as_ref().is_some_and(|(t, r)| self.selected_row(t) == *r) || i.detail.as_ref().is_some_and(|(t, r)| self.selected_row(t) == *r)).map(|i| i.param).collect());
            let mut rest = Vec::with_capacity(shown.len());
            for i in shown {
                if selected.contains(&i) {
                    first.push(i);
                } else {
                    rest.push(i);
                }
            }
            shown = rest;
        }
        // A widget sharing a selection maps the chosen entry's parameters onto the knobs (#736), after any detail's.
        let mapped = self.widget_knobs();
        if !mapped.is_empty() {
            for i in mapped {
                if !first.contains(&i) {
                    first.push(i);
                }
            }
            shown.retain(|i| !first.contains(i));
        }
        if picked || !first.is_empty() {
            let mut all = first;
            all.extend(shown);
            let mut seen = Vec::new();
            all.retain(|i| !seen.contains(i) && {
                seen.push(*i);
                true
            });
            shown = all;
        }
        shown
    }

    /// The knobs the layout file names for the page shown itself (its `knobs`); None: the page's order.
    fn page_knobs(&self) -> Option<Vec<&crate::plugin_layout::Knob>> {
        let (l, e) = (&self.layouts[self.picked?], self.entries.get(self.entry)?);
        let knobs: Vec<_> = l.pages.get(e.page)?.knobs.iter().filter(|k| k.tab == e.tab && !self.params[k.param].hidden()).collect();
        (self.search.is_empty() && !knobs.is_empty()).then_some(knobs)
    }

    /// What the bar of the screen's knobs says (issue #473): the name and the live value of the parameter
    /// each knob would change, in the order the knobs play them, and nothing for a knob with none.
    pub fn knob_labels(&self, count: usize) -> Vec<String> {
        let own = self.page_knobs().unwrap_or_default();
        self.shown_params()
            .into_iter()
            .take(count)
            .enumerate()
            .map(|(k, i)| {
                let p = &self.params[i];
                let name = own.get(k).and_then(|o| o.label.as_ref()).unwrap_or(&p.name);
                let value = self.value_text(p);
                if value.is_empty() { name.clone() } else { format!("{name} {value}") }
            })
            .chain(std::iter::repeat(String::new()))
            .take(count)
            .collect()
    }

    fn publish(&mut self) {
        if self.params.is_empty() {
            return;
        }
        let shown = self.shown_params();
        let name = self.entries.get(self.entry).map(|e| self.model.pages[e.page].name.clone()).unwrap_or_default();
        // A range's tile publishes its high end too, so a screen knob on it stops where a drag and the dial do.
        let params: Vec<Value> = shown
            .iter()
            .take(64)
            .map(|&i| {
                let p = &self.params[i];
                let mut entry = json!({"kind": "parameter", "node": self.node, "param": p.id});
                if let Some(h) = self.high(p) {
                    entry["high"] = json!(h.id);
                }
                entry
            })
            .collect();
        let screen = json!({"name": name, "params": params});
        if screen != self.published {
            self.published = screen.clone();
            self.out.push((Request::View, "controllers.view", json!({"screen": screen})));
        }
    }

    /// The parameters of the page shown and a range's high ends: their values asked for, and the
    /// texts of every value of a stepped one of up to 64.
    fn ask_values(&mut self) {
        let mut ids: Vec<u32> = Vec::new();
        for (_, members) in self.groups() {
            let own = self.own;
            for i in members.into_iter().filter(|&i| i < own) {
                let p = self.params[i].clone();
                // A layout range's high end is no group member: its value and texts are asked here too.
                let high = self.high(&p).cloned();
                for q in std::iter::once(p).chain(high) {
                    if !ids.contains(&q.id) {
                        ids.push(q.id);
                    }
                    // Only the ones a tile spells out all of (switch or buttons: few values); a list's are asked when it opens.
                    if q.stepped && q.values() <= BUTTONS_MOST && !q.readonly() {
                        self.ask_labels(&q);
                    }
                }
            }
        }
        // A visibility rule may follow a hidden parameter, which no tile asks the value of.
        if let Some(p) = self.picked.and_then(|k| self.layouts[k].pages.get(self.current_page())) {
            for id in p.items.iter().filter_map(|i| i.visible).map(|(q, _)| &self.params[q]).filter(|q| q.hidden()).map(|q| q.id) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        // Parameters bound to widgets on this page (whose fallback may carry no parameter items, #973).
        let own = self.own;
        for w in self.page_widgets() {
            for i in w.params.into_iter().filter(|&i| i < own) {
                let id = self.params[i].id;
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        if !ids.is_empty() {
            let values: Vec<Value> = ids.iter().map(|id| json!({"node": self.node, "param": id})).collect();
            for chunk in values.chunks(128) {
                self.out.push((Request::Values, "params.get", json!({"values": chunk})));
            }
        }
    }

    /// The texts of every value of a stepped parameter of up to 64.
    fn ask_labels(&mut self, p: &Param) {
        if p.stepped && p.values() <= 64 && !p.readonly() {
            for k in 0..p.values() {
                self.ask_text(p.id, p.min + k as f64);
            }
        }
    }

    /// Every value read again: after an Undo or a Redo, which the engine does not always say with a `params.changed` (the undo of
    /// a request that set two values said nothing against the real engine).
    pub fn values_again(&mut self) {
        // Every parameter of the plugin, not only those with a tile: a view (an envelope, an operator table) holds the rest.
        // (The engine takes 128 values to a request: `limits.parameterChanges`.)
        let values: Vec<Value> = self.params[..self.own].iter().map(|p| json!({"node": self.node, "param": p.id})).collect();
        for chunk in values.chunks(128) {
            self.out.push((Request::Values, "params.get", json!({"values": chunk})));
        }
    }

    /// The plugin plays one sound of an instance other nodes share (`graph.get`'s `shared`): the host sets its Output bus, and
    /// the engine puts back a value a client sets, so the parameter is shown and not offered.
    pub fn set_shared(&mut self, shared: bool) {
        self.shared = shared;
    }

    /// The part the plugin is in, whose panel mapping the bar's Take up takes (0: none, no such action).
    pub fn set_part(&mut self, part: u32) {
        self.part = part;
    }

    /// The graph read: its plugin's parameter info at a new revision (a loaded model's names, defaults, hidden ones or
    /// tabs) is listed again.
    pub fn graph(&mut self, graph: &Value) {
        if !self.local {
            self.wiring = Wiring::read(graph);
            self.modulate();
            // An assignment is announced by no graph.changed: read again with each graph (a screen opened, any edit).
            self.out.push((Request::Assignments, "assignments.get", json!({})));
        }
        let morph = graph["controls"].as_array().into_iter().flatten().find(|c| c["part"].as_u64() == Some(u64::from(self.part)) && c["morph"].is_u64());
        self.morph = morph.and_then(|c| Some(Morph { control: c["id"].as_u64()?, at: c["value"].as_f64()?, apart: c["morph"].as_u64()? }));
        let node = graph["nodes"].as_array().and_then(|n| n.iter().find(|n| n["id"].as_u64() == Some(self.node)));
        let Some(now) = node.and_then(|n| n["parameterRevision"].as_u64()) else { return };
        if self.revision.replace(now).is_some_and(|was| was != now) {
            self.out.push((Request::List, "params.list", json!({"node": self.node})));
        }
    }

    /// What modulates the parameters worked out again, and shown where it changed.
    fn modulate(&mut self) {
        let now = self.wiring.sources(&self.assignments, self.node);
        if now != self.modulated {
            self.modulated = now;
            self.show_soon();
        }
    }

    /// params.list's answer: the pages, and the values of the first; one listed again keeps the page, the cursor, an edit
    /// and an open item picker.
    fn listed(&mut self, list: &Value) {
        if self.own == 0 {
            self.chosen_generation = self.chosen_generation.wrapping_add(1);
            self.take_list(list);
        } else {
            let (picked, generation) = (self.picked, self.chosen_generation);
            self.keep_cursor(|s| s.take_list(list));
            if self.picked == picked {
                self.chosen_generation = generation;
            }
        }
        self.ask_values();
        self.ask_chosen();
    }

    fn take_list(&mut self, list: &Value) {
        self.params = listed_parameters(list);
        self.own = self.params.len();
        if self.shared {
            for p in self.params.iter_mut().filter(|p| p.role == "outputBus") {
                p.flags |= grid::FLAG_READONLY;
            }
        }
        self.declared = tabs::declared_in(list);
        // A layout reads the plugin's own module paths, not those `editor_parameters` makes from the names.
        let mut modules: HashMap<u32, String> = grid::parse(list).into_iter().map(|p| (p.id, p.module)).collect();
        let given: Vec<Param> = self.params.iter().map(|p| Param { module: modules.remove(&p.id).unwrap_or_default(), ..p.clone() }).collect();
        // A file that does not read against these parameters is left out: its mode gets the generated editor.
        self.layouts = self.layout_texts.iter().filter_map(|t| plugin_layout::parse(t, &given).inspect_err(|e| eprintln!("oscairn-ui: {}: layout file left out: {e}", self.name)).ok()).filter(|l| !l.pages.is_empty()).collect();
        let (was, entry) = (std::mem::take(&mut self.model), self.entry);
        self.picked = None;
        self.pick_layout();
        self.keep_page(&was, entry);
        self.relayout();
        self.go_wanted();
    }

    /// The pages listed again as they were in `was`: some may have gone or come back with the parameters hidden, so the page
    /// and tab shown and each table's selected row stay with their page by its name, and the cursor on a row of tabs on it.
    fn keep_page(&mut self, was: &Model, entry: usize) {
        if was.pages.is_empty() {
            return;
        }
        // The same place where it still has the name (two pages may share one), else the first that has it.
        fn find<T: PartialEq>(now: &[T], at: usize, named: &T) -> Option<usize> {
            if now.get(at) == Some(named) { Some(at) } else { now.iter().position(|n| n == named) }
        }
        let paths = |m: &Model| -> Vec<(String, Option<(String, String)>)> {
            m.entries().iter().map(|e| (m.pages[e.page].name.clone(), e.tab.map(|t| (m.pages[e.page].second()[m.pages[e.page].group_of(t)].clone(), m.pages[e.page].tabs[t].clone())))).collect()
        };
        let names = |m: &Model| -> Vec<String> { m.pages.iter().map(|p| p.name.clone()).collect() };
        let (old, now) = (names(was), names(&self.model));
        self.selected = std::mem::take(&mut self.selected).into_iter().filter_map(|((page, id), row)| Some(((find(&now, page, old.get(page)?)?, id), row))).collect();
        let (old, now) = (paths(was), paths(&self.model));
        if let Some(entry) = old.get(entry).and_then(|path| find(&now, entry, path)) {
            self.entry = entry;
        }
        if let Some((row, i)) = self.strip {
            if !self.bars().contains(&Stop::Row(row)) {
                self.strip = None;
            } else if i >= self.row_len(row) {
                self.go(self.selected(Stop::Row(row)));
            }
        }
    }

    pub fn reply(&mut self, request: Request, result: Result<Value, crate::client::Error>) -> bool {
        if matches!(request, Request::Text(..)) {
            self.texts_out = self.texts_out.saturating_sub(1);
            while self.texts_out < TEXTS_AT_ONCE {
                let Some(next) = self.backlog.pop_front() else { break };
                self.texts_out += 1;
                self.out.push(next);
            }
        }
        if let Request::Data(node) = request {
            self.data_arrived(node, result.ok());
            return false;
        }
        if request == Request::Held {
            self.learn.asked = false;
            if let Ok(status) = &result {
                self.held(status);
            }
        }
        match (request, result) {
            (Request::List, Ok(r)) => self.listed(&r),
            // Read again as hostile: a block that breaks the rules is no UI of its own.
            (Request::OwnUi(node), Ok(r)) if node == self.node => {
                let text = serde_json::to_vec(&r["ui"]).unwrap_or_default();
                self.own_ui = oscairn_package::ui::Ui::read(&text, &self.plugin.0).ok().filter(|_| r["ui"].is_object());
                self.show();
            }
            (Request::OwnUi(node), Err(_)) if node == self.node => {
                self.own_ui = None;
                self.show();
            }
            (Request::Assignments, Ok(r)) => {
                self.assignments = Override::parse(&r);
                self.modulate();
                return false;
            }
            (Request::Values, Ok(r)) => {
                for v in r["values"].as_array().into_iter().flatten() {
                    if let (Some(p), Some(x)) = (v["param"].as_u64(), v["value"].as_f64()) {
                        self.value_arrived(p as u32, x);
                    }
                }
            }
            (Request::Text(p, bits), Ok(r)) => {
                if let Some(t) = r["text"].as_str() {
                    self.texts.insert((p, bits), t.to_string());
                    self.texts_taken += 1;
                    if self.texts_taken >= TEXTS_PASSING {
                        self.texts_taken = 0;
                        let (params, values) = (&self.params, &self.values);
                        self.texts.retain(|(p, bits), _| values.get(p).is_some_and(|v| v.to_bits() == *bits) || params.iter().any(|q| q.id == *p && q.stepped));
                    }
                    // Off and On told apart from two buttons only once the texts are in.
                    if self.params.iter().any(|q| q.id == p && q.values() == 2) {
                        self.keep_cursor(Screen::relayout);
                    }
                    // A text nothing shows (a value no tile stands at) costs no update.
                    let shown = self.values.get(&p).is_some_and(|v| v.to_bits() == bits) || self.params.iter().any(|q| q.id == p && q.values() <= BUTTONS_MOST) || matches!(self.edit, Edit::List(k) if self.laid.tiles.get(k).is_some_and(|t| self.params[t.param].id == p));
                    if !shown {
                        return false;
                    }
                }
            }
            (Request::Chosen(request), Ok(r)) if self.chosen_request_current(&request) => {
                let text = |c: &Value, k: &str| c[k].as_str().unwrap_or_default().to_string();
                self.chosen = r["choices"].as_array().into_iter().flatten().map(|c| Chosen { picker: text(c, "picker"), id: text(c, "id"), sha256: text(c, "sha256"), name: text(c, "name"), state: text(c, "state"), filter_value: c["filterValue"].as_i64() }).collect();
            }
            // A choice taken: what plays is asked again (a graph.changed may not come before the frame does).
            (Request::Choose(request), Ok(_)) if self.choose_request_current(&request) => self.ask_chosen(),
            (Request::Choose(request), Err(e)) if self.choose_request_current(&request) && e.code != 0 => {
                self.message = crate::client::refusal(&e);
                self.show();
                return true;
            }
            (Request::Morph(node), Ok(_)) => {
                if node == self.node {
                    self.message.clear();
                    self.show();
                }
                return true;
            }
            (Request::TakeUp(node) | Request::Morph(node) | Request::MorphAt(node), _) if node != self.node => {} // another plugin's page by now
            (Request::Assignable(node, _), _) if node != self.node => {}
            (Request::Assignable(node, param), Ok(r)) => {
                let (labels, controls): (Vec<_>, Vec<_>) = crate::panel::assignable(&r).into_iter().unzip();
                if controls.is_empty() {
                    self.message = "This device has no controls to assign".into();
                } else {
                    let name = self.params.iter().find(|p| p.id == param).map_or("", |p| p.name.as_str());
                    self.ready_menu = Some((format!("{name} on"), labels.into_iter().enumerate().map(|(i, l)| crate::menu::Item::choice(l, i)).collect()));
                    self.assigning = (node, param, controls);
                }
            }
            (Request::Assign, Ok(_)) => self.message = "Assigned".into(),
            (Request::TakeUp(_), Ok(r)) => {
                self.message = crate::panel::took_up(&r);
                self.out.push((Request::Assignments, "assignments.get", json!({})));
            }
            (Request::Set | Request::List | Request::TakeUp(_) | Request::Assignable(..) | Request::Assign | Request::Morph(_) | Request::MorphAt(_), Err(e)) if e.code != 0 => {
                self.message = crate::client::refusal(&e);
                self.show();
                return true;
            }
            _ => {}
        }
        self.show();
        false
    }

    /// A value read or pushed: kept, its text asked for when not known, but not over one being changed.
    fn value_arrived(&mut self, param: u32, value: f64) {
        if self.gestures.contains(&param) {
            return;
        }
        let moved = self.values.insert(param, value) != Some(value);
        if moved {
            self.data_soon();
        }
        self.ask_text(param, value);
        // A layout's visibility rule on it: the page shows what it now says.
        if self.picked.is_some_and(|k| self.params.iter().position(|p| p.id == param).is_some_and(|i| self.layouts[k].watches(i))) {
            self.keep_cursor(Screen::relayout);
        }
        // A filter value arriving from params.get is just as important as params.changed: an open picker may have been
        // waiting for this value instead of issuing an unfiltered list.
        if moved && self.pickers().iter().any(|k| k.filter.as_ref().is_some_and(|f| f.1 == param)) {
            self.ask_chosen();
        }
    }

    fn ask_text(&mut self, param: u32, value: f64) {
        if self.host_param(param) {
            return;
        }
        let key = (param, value.to_bits());
        let request = Request::Text(param, value.to_bits());
        if !self.texts.contains_key(&key) && !self.out.iter().chain(&self.backlog).any(|o| o.0 == request) {
            let ask = (request, "params.text", json!({"node": self.node, "param": param, "value": value}));
            if self.texts_out < TEXTS_AT_ONCE {
                self.texts_out += 1;
                self.out.push(ask);
            } else {
                self.backlog.push_back(ask);
            }
        }
    }

    /// controls.changed: the morph moved.
    pub fn controls(&mut self, params: &Value) {
        let Some(m) = &mut self.morph else { return };
        for c in params["controls"].as_array().into_iter().flatten().filter(|c| c["control"].as_u64() == Some(m.control)) {
            m.at = c["value"].as_f64().unwrap_or(m.at);
        }
    }

    /// Which version of the part's sound the page shows and edits, or how far between the two; none with one version.
    pub fn morph_place(&self) -> Option<String> {
        self.morph.filter(|_| !self.local).map(|m| m.label())
    }

    /// The menu a press on the bar's Morph or Assign made ready.
    pub fn take_menu(&mut self) -> Option<(String, Vec<Item>)> {
        self.ready_menu.take()
    }

    fn morph_menu(m: &Morph) -> (String, Vec<Item>) {
        let places = (0..=10).map(|k| Item::ticked(format!("{}%", k * 10), MORPH_AT + k, (m.at * 10. - k as f64).abs() < 1e-6)).collect();
        let copy = |label, id| if m.apart == 0 { Item::choice(label, id).off() } else { Item::choice(label, id) };
        let items = vec![
            Item::ticked("Edit A", MORPH_AT, m.at <= 0.),
            Item::ticked("Edit B", MORPH_AT + 10, m.at >= 1.),
            Item::sub("Position", places),
            copy("Copy A to B", COPY_TO_B),
            copy("Copy B to A", COPY_TO_A),
            Item::choice("Remove, keep what plays", REMOVE_MORPH),
        ];
        let apart = match m.apart {
            0 => "A and B are the same".to_string(),
            1 => "1 parameter differs".to_string(),
            n => format!("{n} parameters differ"),
        };
        (format!("Morph: {apart}"), items)
    }

    /// A choice of the Morph menu, or of Assign's.
    pub fn chosen(&mut self, id: usize) {
        if !self.assigning.2.is_empty() {
            return self.assign(id);
        }
        let Some(m) = &mut self.morph else { return };
        let edit = Request::Morph(self.node);
        self.out.push(match id {
            COPY_TO_B => (edit, "controls.copyMorph", json!({"control": m.control, "to": "b"})),
            COPY_TO_A => (edit, "controls.copyMorph", json!({"control": m.control, "to": "a"})),
            REMOVE_MORPH => (edit, "controls.remove", json!({"control": m.control})),
            _ => {
                m.at = (id - MORPH_AT) as f64 / 10.;
                (Request::MorphAt(self.node), "controls.set", json!({"control": m.control, "value": m.at}))
            }
        });
    }

    /// params.changed: the values that moved, for this plugin.
    pub fn changed(&mut self, params: &Value) {
        let mut moved = false;
        for c in params["changes"].as_array().into_iter().flatten() {
            if c["node"].as_u64() == Some(self.node) && c["kind"] == "value" {
                if let (Some(p), Some(v)) = (c["param"].as_u64(), c["value"].as_f64()) {
                    // A value the page already shows (the plugin rewriting it, another client setting the same)
                    // costs nothing: no text asked again, no relayout, no frame.
                    if self.values.get(&(p as u32)) != Some(&v) {
                        self.value_arrived(p as u32, v);
                        moved = true;
                    }
                }
            }
        }
        if moved {
            self.show_soon();
        }
    }

    fn value(&self, p: &Param) -> f64 {
        if let Some(s) = self.selection_of(p.id) {
            return self.selected_row(&s.id) as f64;
        }
        self.values.get(&p.id).copied().unwrap_or_else(|| default_of(p))
    }

    fn value_text(&self, p: &Param) -> String {
        if let Some(s) = self.selection_of(p.id) {
            return self.selected_row(&s.id).to_string();
        }
        // A picker says what it plays: the item's name, or its built-in name until `assets.chosen` says otherwise.
        if let Some(k) = self.picker_of(p.id) {
            return self.chosen_of(&k.id).map_or_else(|| k.none.clone(), |c| c.name.clone());
        }
        match self.values.get(&p.id) {
            Some(v) => self.texts.get(&(p.id, v.to_bits())).cloned().unwrap_or_else(|| tidy(*v)),
            None => String::new(),
        }
    }

    fn high(&self, p: &Param) -> Option<&Param> {
        let id = self.ranges.get(&p.id).copied().or(p.range_high)?;
        self.params.iter().find(|q| q.id == id && !q.hidden())
    }

    /// A range's text: the pair of ends. Keys are named as notes ("C-1–G9"), as the keyboard and the Parts list name
    /// them (`play::note_name`); other pairs read as the plugin writes each end.
    fn range_text(&self, low: &Param, high: &Param) -> String {
        if matches!(low.field.as_str(), "keyLow" | "keyHigh") {
            let key = |p: &Param| crate::play::note_name(self.value(p).round() as i64);
            format!("{}–{}", key(low), key(high))
        } else {
            format!("{}–{}", self.value_text(low), self.value_text(high))
        }
    }

    /// The parameter a tile's part sets: a range's high end for part 1.
    fn param_of(&self, tile: usize, part: usize) -> Option<Param> {
        let t = self.laid.tiles.get(tile)?;
        let p = &self.params[t.param];
        Some(if part == 1 && t.control == Control::Range { self.high(p)?.clone() } else { p.clone() })
    }

    /// What modulates a tile's parameter; a range's, either end's.
    fn modulated_by(&self, t: &grid::Tile) -> String {
        if t.param >= self.own {
            return String::new(); // the host's own: no plugin parameter, whatever its id
        }
        let p = &self.params[t.param];
        let high = self.high(p).filter(|_| t.control == Control::Range);
        let mut by: Vec<&str> = std::iter::once(p).chain(high).filter_map(|p| self.modulated.get(&p.id).map(String::as_str)).collect();
        by.dedup();
        by.join(", ")
    }

    fn tile_data(&self, k: usize) -> GridTile {
        let t = &self.laid.tiles[k];
        let p = &self.params[t.param];
        let v = self.value(p);
        let norm = p.norm(v);
        let mut value = self.value_text(p);
        let mut name = self.picked.and_then(|k| self.layouts[k].pages.get(self.entries.get(self.entry)?.page)?.items.iter().find(|x| x.param == t.param && x.label.is_some())?.label.clone()).unwrap_or_else(|| p.name.clone());
        // A widget's stop is named by its label (a stop with none, the widget's one stop, by its parameter).
        if let Some(label) = t.stop.and_then(|(w, k)| self.stops.get(w)?.as_ref()?.get(k)).map(|s| s.label.clone()).filter(|l| !l.is_empty()) {
            name = label;
        }
        let mut high = 0.;
        if t.control == Control::Range {
            if let Some(h) = self.high(p) {
                high = h.norm(self.value(h)) as f32;
                value = self.range_text(p, h);
            }
        }
        if t.control == Control::Switch {
            value = match value.as_str() {
                "1" => "On".into(),
                "0" | "" => "Off".into(),
                _ => value,
            };
        }
        // A button says its element's text (empty: its icon alone), else its value's text.
        let item = self.picked.and_then(|k| self.layouts[k].pages.get(self.entries.get(self.entry)?.page)?.items.iter().find(|x| x.param == t.param));
        let mut symbol = item.filter(|_| t.control == Control::Button).map_or(0, |x| x.icon);
        // A picker's mark: 1 the load rule found a different item (changed), 2 none (missing: the built-in plays).
        if t.control == Control::Picker {
            symbol = self.picker_of(p.id).and_then(|k| self.chosen_of(&k.id)).map_or(0, |c| match c.state.as_str() {
                "changed" => 1,
                "missing" => 2,
                _ => 0,
            });
        }
        // A jack's cable: 0 unpatched (the parameter's least value), -1 dead-patched (plugged, no signal), else the color of
        // the group its source is in, from 1.
        if t.control == Control::Jack {
            if self.jack_dead(t.param).is_some_and(|d| (v - d as f64).abs() < 0.5) {
                symbol = -1;
            } else if v > p.min {
                let at = (v - p.min).round() as usize;
                symbol = 1 + self.jack_groups(t.param).iter().rposition(|g| g.1 <= at).unwrap_or(0) as i32;
            }
        }
        let accessible: slint::SharedString = if t.control == Control::Picker {
            let state = match symbol {
                1 => ", Changed: a different version plays",
                2 => ", Missing: not installed; the built-in plays",
                _ => "",
            };
            format!("{name}: {value}{state}").into()
        } else {
            "".into()
        };
        if let Some(text) = item.filter(|_| t.control == Control::Button).and_then(|x| x.text.clone()) {
            value = text;
        }
        let labels: Vec<String> = if t.control == Control::Buttons { self.labels(p).0 } else { vec![] };
        let icons: Vec<i32> = grid::icons_for(p, &labels);
        let icon = if t.control == Control::List {
            let all = grid::icons_for(p, &self.labels(p).0);
            all.get((v - p.min).round().max(0.) as usize).copied().unwrap_or_else(|| grid::icon(None, &value))
        } else {
            0
        };
        let choices: Vec<slint::SharedString> = labels.into_iter().map(Into::into).collect();
        let (editing, part) = match self.edit {
            Edit::Value(e, part) if e == k => (true, part as i32),
            Edit::List(e) if e == k => (true, 0),
            _ => (false, 0),
        };
        if matches!(t.control, Control::Learn | Control::Keys) {
            let learning = self.learning();
            let on = learning == Some(k);
            let keys = t.control == Control::Keys;
            let key = learning.filter(|_| keys).map(|_| self.learn.key);
            let value = key.map_or(String::new(), crate::play::note_name);
            let name = if keys { name } else { format!("Learn {}", p.name) };
            let face = grid::Face { control: if keys { t.control } else { Control::Button }, name: &name, value: &value, norm: 0., on, cursor: self.cursor == Some(k), editing: false };
            return GridTile { line: t.line, symbol: if keys { 0 } else { LEARN_ICON }, chosen: key.map_or(-1, |k| k as i32), ..grid::row_tile(t.rect, &face) };
        }
        // The end being learned is drawn as the one the dial has.
        let (editing, part) = match self.learning().map(|l| self.learned_end(l)) {
            Some((range, end)) if range == k => (true, end as i32),
            _ => (editing, part),
        };
        let is_stop = t.control == Control::Stop;
        let item_style = item.and_then(|x| x.style);
        let style = match (t.control, item_style) {
            (Control::Switch, Some("pill")) => 1,
            (Control::Switch, Some("led")) => 2,
            (Control::Switch, Some("rocker")) => 3,
            (Control::Switch, Some("flat")) => 4,
            (Control::Switch, Some("stop-tab")) => 5,
            (Control::Slider, Some("compact")) => 1,
            (Control::Slider, Some("bipolar")) => 2,
            (Control::Buttons, Some("segmented")) => 1,
            _ => 0,
        };
        let is_bipolar = !is_stop && (p.bipolar() || item_style == Some("bipolar"));
        let from = if is_bipolar { 0.5 } else { 0. };
        GridTile {
            x: t.rect.x,
            y: t.rect.y,
            w: t.rect.w,
            h: t.rect.h,
            kind: t.control as i32,
            name: name.as_str().into(),
            value: value.into(),
            norm: if is_stop { 0. } else { norm as f32 },
            high,
            bipolar: is_bipolar,
            arc: if is_stop { Default::default() } else { grid::arc(from, norm).into() },
            choices: ModelRc::new(VecModel::from(choices)),
            icons: ModelRc::new(VecModel::from(icons)),
            icon,
            chosen: if is_stop { 0 } else { (v - p.min).round() as i32 },
            on: !is_stop && v > p.min,
            cursor: self.cursor == Some(k),
            editing,
            part,
            linked: t.linked,
            line: t.line,
            symbol,
            style,
            accessible,
            // A range is marked when either end differs; only a range tile shows (and resets) the high end. A host page's
            // values have no plugin default to differ from: it says which differ from their reference (#531).
            default: if is_stop || t.param >= self.own {
                false
            } else if self.local {
                self.edited.contains(&p.id) || (t.control == Control::Range && self.high(p).is_some_and(|h| self.edited.contains(&h.id)))
            } else { differs_from_default(p, v) || (t.control == Control::Range && self.high(p).is_some_and(|h| differs_from_default(h, self.value(h)))) },
            // A physical control waiting to pick this parameter up: where it sits, on the value's scale.
            ghost: if is_stop { -1. } else { self.waiting.iter().find(|w| w.0 == self.node && w.1 == p.id).map_or(-1., |w| w.2 as f32) },
            modulated: self.modulated_by(t).into(),
        }
    }

    /// The groups of a patch-jack's list (#906): each one's label and the place in the list of the value it begins at.
    fn jack_groups(&self, param: usize) -> Vec<(String, usize)> {
        let p = &self.params[param];
        let jack = self.picked.and_then(|k| self.layouts[k].jacks.iter().find(|j| j.param == param));
        jack.map_or(vec![], |j| j.groups.iter().map(|(label, first)| (label.clone(), (*first as f64 - p.min).max(0.) as usize)).filter(|g| g.1 < p.values()).collect())
    }

    /// A patch-jack's optional dead-patch value (#906).
    fn jack_dead(&self, param: usize) -> Option<i64> {
        self.picked.and_then(|k| self.layouts[k].jacks.iter().find(|j| j.param == param)).and_then(|j| j.dead)
    }

    /// The groups of the list open over tile `k`: a jack's, none for a dropdown.
    fn list_groups(&self, k: usize) -> Vec<(String, usize)> {
        self.laid.tiles.get(k).filter(|t| t.control == Control::Jack).map_or(vec![], |t| self.jack_groups(t.param))
    }

    /// The page's LEDs as drawn: each lit by its feed's first number, in eighths so that a slow swing repaints only when it shows.
    fn leds(&self) -> Vec<crate::GridLed> {
        let level = |feed: &str| self.feeds.get(feed).and_then(|f| f.1.first()).map_or(0., |v| (v.clamp(0., 1.) * 8.).round() as f32 / 8.);
        self.laid.leds.iter().map(|(r, label, feed)| crate::GridLed { x: r.x, y: r.y, w: r.w, h: r.h, text: label.as_str().into(), level: level(feed) }).collect()
    }

    /// The learn button lit, while the page has it (a page laid out anew may not).
    pub fn learning(&self) -> Option<usize> {
        let Edit::Learn(k) = self.edit else { return None };
        self.laid.tiles.get(k).filter(|t| t.control == Control::Learn && self.params[t.param].id == self.learn.param).map(|_| k)
    }

    /// The range tile a learn button is beside, and the end it sets (0 low, 1 high).
    fn learned_end(&self, button: usize) -> (usize, usize) {
        match self.laid.tiles.get(button + 1) {
            Some(r) if r.control == Control::Range && r.param == self.laid.tiles[button].param => (button + 1, 0),
            _ => (button.saturating_sub(1), 1),
        }
    }

    /// The end being learned set to `key`, the other end with it where the key is past it; learning is over.
    fn learned(&mut self, key: i64) {
        let Some((range, end)) = self.learning().map(|k| self.learned_end(k)) else { return };
        self.edit = Edit::None;
        let Some(low) = self.param_of(range, 0) else { return };
        let Some(high) = self.param_of(range, 1) else { return };
        let key = key as f64;
        let ends = if end == 0 { (key, self.value(&high).max(key)) } else { (self.value(&low).min(key), key) };
        for (p, to) in [(low, ends.0), (high, ends.1)] {
            let to = to.clamp(p.min, p.max);
            if to != self.value(&p) {
                self.set_once(&p, to);
            }
        }
    }

    /// Whether to ask the engine which keys are held: an end is being learned and the last answer is in.
    pub fn ask_held(&mut self) -> bool {
        self.learning().is_some() && !std::mem::replace(&mut self.learn.asked, true)
    }

    /// The keys held (`session.status`): one that was not held at the last answer is the key played.
    /// shortcut: a key down and up between two answers (30 ms) is missed; a notification of played keys would catch it.
    fn held(&mut self, status: &Value) {
        let now: Vec<u64> = status["heldNotes"].as_array().into_iter().flatten().flat_map(|h| h["keys"].as_array().into_iter().flatten()).filter_map(Value::as_u64).filter(|k| *k < 128).collect();
        let played = self.learn.held.as_ref().and_then(|before| now.iter().find(|k| !before.contains(k)).copied());
        self.learn.held = Some(now);
        if let Some(key) = played {
            self.learned(key as i64);
        }
    }

    /// Each key's tint on the page's keyboard: 2 in the key range on the cursor's row (else the page's first), 1 in another's,
    /// 0 in none.
    fn key_tints(&self) -> Vec<i32> {
        let ranges: Vec<&grid::Tile> = self.laid.tiles.iter().filter(|t| t.control == Control::Range && self.params[t.param].field == "keyLow").collect();
        let row = self.cursor.and_then(|c| self.laid.tiles.get(c)).map(|t| t.rect.y);
        let chosen = ranges.iter().position(|t| Some(t.rect.y) == row).unwrap_or(0);
        let mut tints = vec![0; 128];
        for (k, t) in ranges.iter().enumerate() {
            let low = &self.params[t.param];
            let Some(high) = self.high(low) else { continue };
            for (key, tint) in tints.iter_mut().enumerate() {
                if (self.value(low)..=self.value(high)).contains(&(key as f64)) {
                    *tint = (*tint).max(if k == chosen { 2 } else { 1 });
                }
            }
        }
        tints
    }

    /// A panel's view drawn from the values now, and what `f` makes of it with what it reads.
    fn with_view<R>(&self, panel: &grid::Panel, f: impl FnOnce(&views::Ctx) -> R) -> R {
        let (scale, spacing) = self.ui.upgrade().map_or((1., 1.), |ui| {
            let theme = ui.global::<crate::Theme>();
            (theme.get_font_scale(), theme.get_spacing())
        });
        let norm = |i: usize| self.params[i].norm(self.value(&self.params[i]));
        let text = |i: usize| self.value_text(&self.params[i]);
        let ctx = views::Ctx {
            params: &self.params,
            members: &panel.params,
            norm: &norm,
            text: &text,
            focus: self.cursor.and_then(|c| self.laid.tiles.get(c)).map(|t| t.param),
            w: panel.rect.w,
            h: panel.rect.h,
            top: grid::envelope_top(scale, spacing),
        };
        f(&ctx)
    }

    fn panel_data(&self, k: usize) -> GridPanel {
        let panel = &self.laid.panels[k];
        let held = self.view_held.as_ref().filter(|h| h.0 == k).map(|h| &h.1);
        let drawn = self.with_view(panel, |c| (views::draw(&panel.view, c), held.map(|h| views::touched(&panel.view, c, h)).unwrap_or_default(), c.focus));
        let (d, taken, focus) = drawn;
        let whole = (panel.rect.w, panel.rect.h);
        let shapes: Vec<GridShape> = d
            .shapes
            .into_iter()
            .map(|s| {
                let (x, y, w, h, local) = localize(&s.commands, whole);
                GridShape { x, y, w, h, local: local.into(), ink: s.ink.0, fill: s.fill, width: s.width, commands: s.commands.into() }
            })
            .collect();
        let points: Vec<GridPoint> = d.handles.iter().map(|h| GridPoint { x: h.at.0, y: h.at.1, lit: focus.is_some_and(|f| h.params.contains(&f)), held: !taken.is_empty() && h.params == taken }).collect();
        let labels: Vec<GridLabel> = d.labels.into_iter().map(|l| GridLabel { x: l.x, y: l.y, w: l.w, h: l.h, text: l.text.into(), ink: l.ink.0, bold: l.bold, align: l.align }).collect();
        let title = match panel.title.as_deref().filter(|t| !t.is_empty()) {
            Some(t) => match d.title.split_once("  \u{b7}  ") {
                Some((_, suffix)) => format!("{t}  \u{b7}  {suffix}"),
                None => t.to_string(),
            },
            None => d.title,
        };
        GridPanel {
            x: panel.rect.x,
            y: panel.rect.y,
            w: panel.rect.w,
            h: panel.rect.h,
            title: title.into(),
            shapes: ModelRc::new(VecModel::from(shapes)),
            points: ModelRc::new(VecModel::from(points)),
            labels: ModelRc::new(VecModel::from(labels)),
        }
    }

    /// Keeps the cursor's tile in view.
    fn follow(&mut self, view: f32) {
        if let Some(t) = self.cursor.and_then(|c| self.laid.tiles.get(c)) {
            if t.rect.y < self.scroll {
                self.scroll = t.rect.y;
            } else if t.rect.y + t.rect.h > self.scroll + view {
                self.scroll = t.rect.y + t.rect.h - view;
            }
        }
        self.scroll = self.scroll.clamp(0., (self.laid.height - view).max(0.));
    }

    fn show(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        // Coalesced settle and replies can arrive while the Library picker covers this page. Do not relayout behind it:
        // the return stop and chosen generation stay valid until the actual Params return.
        if self.pick_return.is_some() && ui.get_screen() != crate::shell::Screen::Params as i32 {
            return;
        }
        self.due = false;
        // A widget compiled (or refused) since the page was laid out: drawn in its fallback's place.
        #[cfg(feature = "widgets")]
        if self.epoch != crate::widgets::epoch() && !self.laid.widgets.is_empty() {
            self.relayout();
        }
        let g = ui.global::<GridState>();
        let width = g.get_view_width();
        // Laid out again when the area's width changed, or the theme's gap between sections (a theme
        // whose sections join has none).
        let gap = crate::theme::section_gap(&ui, grid::SECTION_GAP);
        let height = g.get_view_height();
        let room = g.get_room_height();
        if (width - self.width).abs() > 0.5 || (height - self.height).abs() > 0.5 || (room - self.room).abs() > 0.5 || gap != self.gap {
            self.width = width;
            self.height = height;
            self.room = room;
            self.gap = gap;
            self.relayout();
        }
        // The widgets' inputs first: their stops may move with them, and the page's tiles are where the stops are.
        #[cfg(feature = "widgets")]
        {
            self.feed_widgets();
            if self.restop() {
                self.feed_widgets(); // a stop that went took the cursor with it
            }
        }
        self.follow_row();
        self.follow(g.get_view_height());
        g.set_name(self.name.as_str().into());
        self.placed();
        let page = self.entries.get(self.entry).map_or(0, |e| e.page);
        let searching = !self.search.is_empty();
        let pages: Vec<slint::SharedString> = self.model.pages.iter().map(|p| p.name.as_str().into()).collect();
        // A search has no tabs, and no page is the one shown.
        let tabs: Vec<slint::SharedString> = self.tab_names().iter().map(|t| t.as_str().into()).collect();
        let tab = self.shown_group();
        let subs: Vec<slint::SharedString> = self.sub_names().iter().map(|t| t.as_str().into()).collect();
        g.set_page_cursor(self.strip.filter(|s| s.0 == Strip::Pages).map_or(-1, |s| s.1 as i32));
        g.set_tab_cursor(self.strip.filter(|s| s.0 == Strip::Tabs).map_or(-1, |s| s.1 as i32));
        g.set_sub_cursor(self.strip.filter(|s| s.0 == Strip::Subs).map_or(-1, |s| s.1 as i32));
        g.set_cursor_visible(!self.pointer_focused);
        let places = self.picked.map_or([-1; 3], |k| self.layouts[k].places);
        g.set_page_place(places[0]);
        g.set_tab_place(places[1]);
        g.set_sub_place(places[2]);
        let (page_names, tab_names): (Vec<String>, Vec<String>) = (self.model.pages.iter().map(|p| p.name.clone()).collect(), tabs.iter().map(|t| t.to_string()).collect());
        let (page_labels, page_heading) = labels(&page_names);
        let (tab_labels, tab_heading) = labels(&tab_names);
        let (sub_labels, sub_heading) = labels(&self.sub_names());
        // Each model is updated in place, row by row, where its length held: a row that is the same costs no repaint (a
        // model set anew rebuilds its rows and repaints the whole page: #289).
        macro_rules! put {
            ($get:ident, $set:ident, $rows:expr) => {
                if let Some(m) = sync(g.$get(), $rows, |a, b| a == b) {
                    g.$set(m);
                }
            };
        }
        put!(get_page_labels, set_page_labels, page_labels);
        g.set_page_heading(page_heading.into());
        put!(get_tab_labels, set_tab_labels, tab_labels);
        g.set_tab_heading(tab_heading.into());
        put!(get_sub_labels, set_sub_labels, sub_labels);
        g.set_sub_heading(sub_heading.into());
        put!(get_pages, set_pages, pages);
        g.set_page(if searching { -1 } else { page as i32 });
        g.set_search_shown(self.search_shown());
        g.set_search(self.search.as_str().into());
        put!(get_tabs, set_tabs, tabs);
        g.set_tab(tab as i32);
        put!(get_subs, set_subs, subs);
        g.set_sub(self.shown_sub() as i32);
        let tiles: Vec<GridTile> = (0..self.laid.tiles.len()).map(|k| self.tile_data(k)).collect();
        if let Some(m) = sync(g.get_tiles(), tiles, tile_same) {
            g.set_tiles(m);
        }
        if self.laid.tiles.iter().any(|t| t.control == Control::Keys) {
            put!(get_key_tints, set_key_tints, self.key_tints());
        }
        let cards: Vec<GridCard> = self.laid.cards.iter().map(|c| GridCard { x: c.x, y: c.y, w: c.w, h: c.h }).collect();
        put!(get_cards, set_cards, cards);
        let mut headings: Vec<GridHeading> = self.laid.headings.iter().map(|(y, t)| GridHeading { x: 0., y: *y, w: -1., text: t.as_str().into() }).collect();
        headings.extend(self.laid.placed_headings.iter().map(|(r, t)| GridHeading { x: r.x, y: r.y, w: r.w, text: t.as_str().into() }));
        put!(get_headings, set_headings, headings);
        put!(get_leds, set_leds, self.leds());
        let panels: Vec<GridPanel> = (0..self.laid.panels.len()).map(|k| self.panel_data(k)).collect();
        if let Some(m) = sync_panels(g.get_panels(), panels) {
            g.set_panels(m);
        }
        if !self.feed_timer.running() {
            self.ask_data();
        }
        g.set_list_rows(self.lists());
        g.set_scroll(self.scroll);
        g.set_content(self.laid.height);
        let message = if self.params.is_empty() && self.entries.is_empty() && self.message.is_empty() {
            "Reading the parameters...".to_string()
        } else if self.message.is_empty() && !self.widget_note.is_empty() {
            self.widget_note.clone()
        } else if let Some(line) = self.own_line().filter(|_| self.message.is_empty()) {
            line.to_string()
        } else if self.message.is_empty() && self.picked.is_none() && !self.generated && !self.layouts.is_empty() {
            // The plugin has a layout, for a larger display than this: the generated editor is no fault.
            "This plugin's own layout needs a larger display.".to_string()
        } else {
            self.message.clone()
        };
        g.set_message(message.into());
        match self.edit {
            Edit::List(k) => {
                let p = &self.params[self.laid.tiles[k].param];
                let mut labels = self.labels(p).0;
                let jack = self.laid.tiles[k].control == Control::Jack;
                let icons = if jack { vec![] } else { grid::icons_for(p, &labels) };
                // A jack's list has a row for each group's name over its values.
                let groups = self.list_groups(k);
                let mut heads = vec![false; labels.len()];
                for (label, at) in groups.iter().rev() {
                    labels.insert(*at, label.clone());
                    heads.insert(*at, true);
                }
                let row = list_row(&groups, self.list_cursor);
                // The view moves the least that keeps the cursor's value wholly in it, with the group's name over its first.
                let (count, per, view) = (labels.len(), g.get_list_per_view().max(1) as usize, g.get_list_view().max(1) as usize);
                // A list just opened is not measured yet: it begins with the name.
                let measured = g.get_list_open();
                for at in [row - usize::from(row > 0 && heads[row - 1]), row].into_iter().take(1 + usize::from(measured)) {
                    self.list_scroll = Cursor { at: Some(at).filter(|_| self.list_follow), ..self.list_scroll }.fitted(count, per, view);
                }
                let title = if jack { self.tile_data(k).name } else { p.name.as_str().into() };
                put!(get_list_icons, set_list_icons, icons);
                put!(get_list_heads, set_list_heads, heads);
                let list: Vec<slint::SharedString> = labels.into_iter().map(Into::into).collect();
                put!(get_list, set_list, list);
                g.set_list_title(title);
                g.set_list_cursor(row as i32);
                g.set_list_offset(self.list_scroll.offset() as i32);
                g.set_list_open(true);
            }
            _ => g.set_list_open(false),
        }
    }

    /// Stop `k` of the page's widget `w`, while the widget is drawn.
    fn stop(&self, w: usize, k: usize) -> Option<&plugin_layout::Stop> {
        self.stops.get(w)?.as_ref()?.get(k)
    }

    /// Calls the drawn widget `w`'s `adjust(stop, by)`, or with no `by` its `activate(stop)`, and does what it asked
    /// meanwhile.
    #[allow(unused_variables)]
    fn widget_call(&mut self, w: usize, stop: usize, by: Option<i32>) {
        #[cfg(feature = "widgets")]
        if let Some(live) = self.lives.get(w).and_then(Option::as_ref) {
            match by {
                Some(by) => live.adjust(stop, by),
                None => live.activate(stop),
            }
            let events = live.take();
            self.widget_events(w, events);
        }
    }

    /// The drawn widget `w`'s instance (the tests look into it).
    #[cfg(all(test, feature = "widgets"))]
    pub fn widget_instance(&self, w: usize) -> Option<slint_interpreter::ComponentInstance> {
        self.lives.get(w)?.as_ref()?.instance()
    }

    /// What the page's widgets asked (their `set`, `begin`, `end` and `select`), after the event that made them ask.
    pub fn widget_input(&mut self) {
        #[cfg(feature = "widgets")]
        {
            let asked: Vec<(usize, Vec<crate::widgets::Event>)> = self.lives.iter().enumerate().filter_map(|(w, l)| Some((w, l.as_ref()?.take()))).collect();
            for (w, events) in asked {
                self.widget_events(w, events);
            }
            self.publish();
            self.show_soon();
        }
    }

    #[cfg(feature = "widgets")]
    fn widget_events(&mut self, w: usize, events: Vec<crate::widgets::Event>) {
        use crate::widgets::Event;
        let bound = self.page_widgets().get(w).map(|x| x.params.clone()).unwrap_or_default();
        for event in events {
            match event {
                Event::Set(i, v) => {
                    let Some(&idx) = bound.get(i) else { continue };
                    let p = self.params[idx].clone();
                    if p.readonly() {
                        continue;
                    }
                    let mut to = p.min + v * (p.max - p.min);
                    if p.stepped {
                        to = to.round();
                    }
                    let current = self.widget_sets.iter().find(|(id, _)| *id == p.id).map(|(_, val)| *val).unwrap_or_else(|| self.value(&p));
                    if (to - current).abs() == 0.0 {
                        continue;
                    }
                    if self.gestures.contains(&p.id) {
                        if self.coalesce {
                            if let Some(slot) = self.widget_sets.iter_mut().find(|(id, _)| *id == p.id) {
                                slot.1 = to;
                            } else {
                                self.widget_sets.push((p.id, to));
                            }
                            self.settle_later();
                        } else {
                            self.set(&p, to);
                        }
                    } else {
                        self.apply_widget_sets();
                        self.set_once(&p, to);
                    }
                }
                Event::Begin(i) => {
                    self.apply_widget_sets();
                    if let Some(id) = bound.get(i).map(|&i| &self.params[i]).filter(|p| !p.readonly()).map(|p| p.id) {
                        self.begin(id);
                    }
                }
                Event::End(i) => {
                    self.apply_widget_sets();
                    if let Some(id) = bound.get(i).map(|&i| self.params[i].id).filter(|id| self.gestures.contains(id)) {
                        self.gestures.retain(|g| *g != id);
                        self.out.push((Request::Gesture, "params.gesture", json!({"node": self.node, "param": id, "begin": false})));
                    }
                }
                Event::Choose(k) => {
                    self.apply_widget_sets();
                    if let Some(id) = self.page_widgets().get(w).and_then(|x| x.selection.clone()) {
                        self.choose_entry(&id, (k as u64).saturating_add(1));
                    }
                }
                Event::Select(k) => {
                    self.apply_widget_sets();
                    if let Some(c) = self.laid.tiles.iter().position(|t| t.stop == Some((w, k))) {
                        self.end_gestures();
                        self.edit = Edit::None;
                        self.strip = None;
                        self.cursor = Some(c);
                        self.pointer_focused = true;
                    }
                }
            }
        }
    }

    /// The drawn widgets' inputs now: their bound parameters' values (0 to 1), texts, step counts and waiting controls,
    /// and the stop the cursor is on.
    #[cfg(feature = "widgets")]
    fn feed_widgets(&self) {
        let widgets = self.page_widgets();
        for (w, live) in self.lives.iter().enumerate() {
            let (Some(live), Some(widget)) = (live, widgets.get(w)) else { continue };
            let ps: Vec<&Param> = widget.params.iter().map(|&i| &self.params[i]).collect();
            let values: Vec<f64> = ps.iter().map(|p| p.norm(self.value(p))).collect();
            let texts: Vec<String> = ps.iter().map(|p| self.value_text(p)).collect();
            let steps: Vec<i32> = ps.iter().map(|p| if p.stepped { p.values() as i32 } else { 0 }).collect();
            let waiting: Vec<f64> = ps.iter().map(|p| self.waiting.iter().find(|x| x.0 == self.node && x.1 == p.id).map_or(-1., |x| x.2)).collect();
            let focused = self.cursor.and_then(|c| self.laid.tiles.get(c)?.stop).filter(|s| s.0 == w).map_or(-1, |s| s.1 as i32);
            // The entry of the selection it shares, from 0 (-1: it shares none).
            let selected = widget.selection.as_deref().map_or(-1, |id| self.selected_row(id) as i32 - 1);
            let data: Vec<plugin_layout::Numbers> = widget.data.iter().take(plugin_layout::MOST_FEEDS).map(|f| self.feeds.get(f).map_or_else(|| Rc::new([]) as _, |f| f.1.clone())).collect();
            live.update(&values, &texts, &steps, &waiting, &data, focused, selected);
        }
    }

    /// The page laid out again when its widgets' stops moved with their inputs: whether they did.
    #[cfg(feature = "widgets")]
    fn restop(&mut self) -> bool {
        let moved = self.lives.iter().flatten().fold(false, |moved, l| l.restop() | moved);
        if moved {
            self.keep_cursor(Screen::relayout);
        }
        moved
    }

    /// `widgets.data` asked for the feeds the page's LEDs and drawn widgets name: only while the page is shown, and never while a
    /// request is out.
    pub fn ask_data(&mut self) {
        self.feed_out = false;
        self.feed_timer.stop();
        if self.local || self.ui.upgrade().is_none_or(|ui| ui.get_screen() != crate::shell::Screen::Params as i32) {
            return;
        }
        let mut names: Vec<String> = vec![];
        let named = self.laid.leds.iter().map(|l| l.2.clone());
        #[cfg(feature = "widgets")]
        let named = named.chain(self.page_widgets().into_iter().zip(&self.lives).filter(|(_, l)| l.is_some()).flat_map(|(w, _)| w.data));
        for name in named {
            if names.len() < plugin_layout::MOST_FEEDS && !names.contains(&name) {
                names.push(name);
            }
        }
        if names.is_empty() {
            return;
        }
        let feeds: Vec<Value> = names.iter().map(|n| self.feeds.get(n).map_or_else(|| json!({"name": n}), |f| json!({"name": n, "revision": f.0}))).collect();
        self.out.push((Request::Data(self.node), "widgets.data", json!({"node": self.node, "feeds": feeds})));
        self.feed_out = true;
        self.data_later(FEED_LOST);
    }

    /// The feeds' numbers arrived. One left out (its plugin did not answer in time), or no answer at all, keeps its last.
    fn data_arrived(&mut self, node: u64, answer: Option<Value>) {
        if node != self.node {
            return; // an answer for a page left
        }
        let mut new = false;
        for f in answer.iter().flat_map(|r| r["feeds"].as_array().into_iter().flatten()) {
            if let (Some(name), Some(revision), Some(values)) = (f["name"].as_str(), f["revision"].as_u64(), f["values"].as_array()) {
                let values = values.iter().take(plugin_layout::MOST_NUMBERS).map(|v| v.as_f64().unwrap_or(0.)).collect();
                self.feeds.insert(name.to_string(), (revision, values));
                new = true;
            }
        }
        self.feed_out = false;
        self.feed_wait = if new || !self.laid.leds.is_empty() { FEED_SOON } else { (self.feed_wait * 2).min(FEED_LATE) };
        if !self.local && self.ui.upgrade().is_some_and(|ui| ui.get_screen() == crate::shell::Screen::Params as i32) {
            self.data_later(self.feed_wait);
        }
        if new {
            if let Some(ui) = self.ui.upgrade() {
                let g = ui.global::<GridState>();
                if let Some(leds) = sync(g.get_leds(), self.leds(), |a, b| a == b) {
                    g.set_leds(leds);
                }
            }
            #[cfg(feature = "widgets")]
            {
                self.feed_widgets();
                if self.restop() {
                    self.show();
                }
            }
        }
    }

    /// How long after an answer the feeds are asked for again.
    #[cfg(test)]
    pub fn data_wait(&self) -> std::time::Duration {
        self.feed_wait
    }

    /// A value moved: a feed that follows it is asked for soon.
    fn data_soon(&mut self) {
        if self.feed_wait > FEED_SOON {
            self.feed_wait = FEED_SOON;
            if self.feed_timer.running() && !self.feed_out {
                self.data_later(FEED_SOON);
            }
        }
    }

    fn data_later(&self, wait: std::time::Duration) {
        self.feed_timer.start(slint::TimerMode::SingleShot, wait, crate::shell::later(|a| a.on_params(|p| p.ask_data())));
    }

    fn begin(&mut self, id: u32) {
        if !self.gestures.contains(&id) && !self.host_param(id) {
            self.gestures.push(id);
            self.out.push((Request::Gesture, "params.gesture", json!({"node": self.node, "param": id, "begin": true})));
        }
    }

    fn end_gestures(&mut self) {
        self.apply_drag();
        for id in std::mem::take(&mut self.gestures) {
            self.out.push((Request::Gesture, "params.gesture", json!({"node": self.node, "param": id, "begin": false})));
        }
    }

    fn set(&mut self, p: &Param, to: f64) {
        // A selection is the page's own: chosen here, never sent.
        if let Some(id) = self.selection_of(p.id).map(|s| s.id.clone()) {
            self.choose_entry(&id, to.round().max(1.) as u64);
            return;
        }
        // A picker has no value to set: it is chosen in its picker.
        if self.host_param(p.id) {
            return;
        }
        let moved = self.values.insert(p.id, to) != Some(to);
        self.data_soon();
        self.message.clear();
        self.out.push((Request::Set, "params.set", json!({"values": [{"node": self.node, "param": p.id, "value": to}]})));
        self.ask_text(p.id, to);
        if moved {
            if self.picked.is_some_and(|k| self.params.iter().position(|q| q.id == p.id).is_some_and(|i| self.layouts[k].watches(i))) {
                self.keep_cursor(Screen::relayout);
            }
            if self.pickers().iter().any(|k| k.filter.as_ref().is_some_and(|f| f.1 == p.id)) {
                self.ask_chosen();
            }
        }
    }

    /// A change in a gesture of its own (a tap, a flip, a choice).
    fn set_once(&mut self, p: &Param, to: f64) {
        self.begin(p.id);
        self.set(p, to);
        self.end_gestures();
    }

    /// The value of a tile's part stepped `by`: a stepped value's step, else a hundredth of the range.
    fn dial(&mut self, tile: usize, part: usize, by: i32) {
        if let Some((w, k)) = self.laid.tiles.get(tile).and_then(|t| t.stop).filter(|&(w, k)| self.stop(w, k).is_some_and(|s| s.adjust)) {
            self.widget_call(w, k, Some(by));
            return;
        }
        let Some(p) = self.param_of(tile, part) else { return };
        let now = self.value(&p);
        let step = if p.stepped { 1. } else { (p.max - p.min) / 100. };
        let mut to = (now + step * by as f64).clamp(p.min.min(p.max), p.max.max(p.min));
        if p.stepped {
            to = to.round();
        }
        // A range's ends do not cross.
        if self.laid.tiles[tile].control == Control::Range {
            let low = self.params[self.laid.tiles[tile].param].clone();
            if let Some(h) = self.high(&low).cloned() {
                to = if part == 0 { to.min(self.value(&h)) } else { to.max(self.value(&low)) };
            }
        }
        if to != now {
            self.set(&p, to);
        }
    }

    /// A press on the cursor's tile.
    fn press(&mut self, k: usize) {
        let Some(t) = self.laid.tiles.get(k).cloned() else { return };
        let p = self.params[t.param].clone();
        // A press on a widget's stop is the widget's `activate`; then the knobs change it, as a knob's tile.
        if let Some((w, stop)) = t.stop {
            self.widget_call(w, stop, None);
            if self.stop(w, stop).is_some_and(|s| s.adjust) {
                self.edit = Edit::Value(k, 0);
                return;
            }
        }
        match t.control {
            Control::Value | Control::Keys => {}
            Control::Learn => {
                self.learn = Learn { param: p.id, key: self.value(&p).round() as i64, ..Learn::default() };
                self.edit = Edit::Learn(k);
            }
            // An item picker opens its picker over the page (the shell shows it); nothing changes until a choice there.
            Control::Picker => {
                if let Some(k) = self.picker_of(p.id).cloned() {
                    let (chosen, chosen_hash) = self.chosen_of(&k.id).map(|c| (c.id.clone(), c.sha256.clone())).unwrap_or_default();
                    let filter = k.filter.clone().map(|(field, _)| field);
                    let fits = self.filter_value(&k);
                    let pick = crate::library::Pick { node: self.node, picker: k.id, item_type: k.item_type, label: k.label, none: k.none, max_version: k.max_version, filter, fits, chosen, chosen_hash };
                    self.pick_return = Some(pick.clone());
                    self.pick = Some(pick);
                }
            }
            Control::Switch | Control::Button => {
                let to = if self.value(&p) > p.min { p.min } else { p.max };
                self.set_once(&p, to);
            }
            Control::List | Control::Jack => {
                self.ask_labels(&p);
                self.edit = Edit::List(k);
                self.list_cursor = (self.value(&p) - p.min).round().max(0.) as usize;
                self.list_scroll = Cursor { first: self.list_cursor, ..Cursor::default() };
                self.list_follow = true;
            }
            _ => {
                self.edit = Edit::Value(k, 0);
                self.begin(p.id);
            }
        }
    }

    /// The page keys' step: to the entry `by` away, a page or a tab, at once (a key pressed for it, not a
    /// cursor moved). A page chosen while searching ends the search, as the reference's showPage does.
    fn turn_page(&mut self, by: i32) -> bool {
        let to = (self.entry as i32 + by).clamp(0, (self.entries.len() as i32 - 1).max(0)) as usize; // none before the list came
        let searching = !std::mem::take(&mut self.search).is_empty();
        if self.entries.is_empty() || (to == self.entry && !searching) {
            return false;
        }
        self.end_gestures();
        self.edit = Edit::None;
        self.entry = to;
        self.scroll = 0.;
        self.cursor = None;
        self.strip = None;
        self.relayout();
        self.ask_values();
        true
    }

    /// The rows above the tiles, top to bottom, as they are drawn: the search, the pages, the tabs.
    fn bars(&self) -> Vec<Stop> {
        let mut out = Vec::new();
        if self.model.pages.len() > 1 {
            out.push(Stop::Row(Strip::Pages));
        }
        if self.tab_names().len() > 1 {
            out.push(Stop::Row(Strip::Tabs));
        }
        if self.sub_names().len() > 1 {
            out.push(Stop::Row(Strip::Subs));
        }
        out
    }

    /// The sides drawn now (the screen's `grid-*-side`, evaluated at once: the context may have changed since the last
    /// frame), as the cursor needs them.
    fn placed(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.sides = [ui.get_grid_page_side(), ui.get_grid_tab_side(), ui.get_grid_sub_side()];
    }

    /// The side a row is drawn on.
    fn side_of(&self, row: Strip) -> i32 {
        match row {
            Strip::Pages => self.sides[0],
            Strip::Tabs => self.sides[1],
            Strip::Subs => self.sides[2],
        }
    }

    /// The rows on one side, outermost first (the overview innermost over the tiles).
    fn stack(&self, side: i32) -> Vec<Stop> {
        self.bars().into_iter().filter(|&Stop::Row(row)| self.side_of(row) == side).collect()
    }

    /// The rows after the tiles in reading order: those along the bottom and at the right, innermost first.
    fn below(&self) -> Vec<Stop> {
        self.bars().into_iter().rev().filter(|&Stop::Row(row)| self.side_of(row) >= 2).collect()
    }

    /// The rows before the tiles in reading order: those on top and at the left, outermost first.
    fn above(&self) -> Vec<Stop> {
        self.bars().into_iter().filter(|&Stop::Row(row)| self.side_of(row) < 2).collect()
    }

    /// The second level's names on the page shown (none while searching).
    fn tab_names(&self) -> Vec<String> {
        match (self.entries.get(self.entry), self.search.is_empty()) {
            (Some(e), true) => self.model.pages[e.page].second(),
            _ => vec![],
        }
    }

    /// The third level's names under the tab shown (none without one).
    fn sub_names(&self) -> Vec<String> {
        match (self.entries.get(self.entry), self.search.is_empty()) {
            (Some(e), true) => {
                let p = &self.model.pages[e.page];
                p.tabs[p.third(e.tab.unwrap_or(0))].to_vec()
            }
            _ => vec![],
        }
    }

    /// The page shown (None while searching: no page is the one).
    fn shown_page(&self) -> Option<usize> {
        self.entries.get(self.entry).map(|e| e.page).filter(|_| self.search.is_empty())
    }

    /// The second level's entry shown, and the third level's (from 0 in its row).
    fn shown_group(&self) -> usize {
        self.entries.get(self.entry).map_or(0, |e| self.model.pages[e.page].group_of(e.tab.unwrap_or(0)))
    }

    fn shown_sub(&self) -> usize {
        self.entries.get(self.entry).map_or(0, |e| {
            let tab = e.tab.unwrap_or(0);
            tab - self.model.pages[e.page].third(tab).start.min(tab)
        })
    }

    /// Where the cursor is, among the stops above the tiles and the tiles.
    fn at(&self) -> Option<At> {
        if let Some((row, i)) = self.strip {
            Some(At::Bar(Stop::Row(row), i))
        } else {
            self.cursor.map(At::Tile)
        }
    }

    /// Puts the cursor on a stop (one cursor at a time).
    fn go(&mut self, to: At) {
        self.strip = None;
        self.cursor = None;
        match to {
            At::Bar(Stop::Row(row), i) => self.strip = Some((row, i)),
            At::Tile(t) => self.cursor = Some(t),
        }
    }

    /// The row's stop on its selected entry.
    fn selected(&self, stop: Stop) -> At {
        match stop {
            Stop::Row(Strip::Pages) => At::Bar(stop, self.shown_page().unwrap_or(0)),
            Stop::Row(Strip::Tabs) => At::Bar(stop, self.shown_group()),
            Stop::Row(Strip::Subs) => At::Bar(stop, self.shown_sub()),
        }
    }

    /// How many entries a row has.
    fn row_len(&self, row: Strip) -> usize {
        match row {
            Strip::Pages => self.model.pages.len(),
            Strip::Tabs => self.tab_names().len(),
            Strip::Subs => self.sub_names().len(),
        }
    }

    /// The cursor moved by `by` in reading order: the rows over the tiles (the pages, the tabs), the tiles, then the rows
    /// under them (the bottom placement's tabs and pages). Nothing is chosen by it: a page or tab opens on a press, and the
    /// tiles stop at either end. Moving past a row's end goes to the next row's selected entry.
    fn step(&mut self, by: i32) {
        self.placed();
        let n = self.laid.tiles.len();
        let (above, below) = (self.above(), self.below());
        let Some(mut at) = self.at() else {
            let mut rows = above.iter().chain(&below);
            if n > 0 {
                self.cursor = Some(if by > 0 { 0 } else { n - 1 });
            } else if let Some(&row) = if by > 0 { rows.next() } else { rows.next_back() } {
                self.go(self.selected(row));
            }
            return;
        };
        // Reading order, the tiles (None) among the rows; a page without tiles (labels only) has the rows alone.
        let order: Vec<Option<Stop>> = above.iter().copied().map(Some).chain((n > 0).then_some(None)).chain(below.iter().copied().map(Some)).collect();
        for _ in 0..by.abs() {
            let forward = by > 0;
            at = match at {
                At::Tile(t) => {
                    if forward && t + 1 >= n && !below.is_empty() {
                        // Tabs along the bottom: after the last tile.
                        self.selected(below[0])
                    } else if forward {
                        At::Tile((t + 1).min(self.laid.tiles.len().saturating_sub(1)))
                    } else if t > 0 {
                        At::Tile(t - 1)
                    } else {
                        match above.last() {
                            Some(&stop) => self.selected(stop),
                            None => At::Tile(0),
                        }
                    }
                }
                At::Bar(stop, i) => {
                    let len = match stop {
                        Stop::Row(row) => self.row_len(row),
                    };
                    let place = order.iter().position(|s| *s == Some(stop)).unwrap_or(0);
                    if forward && i + 1 < len {
                        At::Bar(stop, i + 1)
                    } else if !forward && i > 0 {
                        At::Bar(stop, i - 1)
                    } else {
                        let next = if forward { order.get(place + 1) } else { place.checked_sub(1).and_then(|p| order.get(p)) };
                        match next {
                            Some(&Some(next)) => self.selected(next),
                            Some(None) => At::Tile(if forward { 0 } else { n - 1 }),
                            _ => at,
                        }
                    }
                }
            };
        }
        self.go(at);
    }

    /// The cursor across (dx) or up and down (dy): over the tiles by rows and columns; off their edge onto the innermost row
    /// of tabs on that side (top, left, bottom, right); along a row (across a strip, up and down a rail); across it toward
    /// the tiles to the next row on its side or the tiles, away from them to the row outer to it. On a page without tiles
    /// the arrow toward them goes on to the next side with a row (top, left, bottom, right, and round), so each is reached.
    fn arrow(&mut self, dx: i32, dy: i32) {
        self.placed();
        let Some(mut at) = self.at() else {
            return self.step(1); // onto the page as the dial goes
        };
        // Each side's rows, outermost first: top, left, bottom, right.
        let stacks: [Vec<Stop>; 4] = [0, 1, 2, 3].map(|side| self.stack(side));
        let side_of = |stop: Stop| stacks.iter().position(|s| s.contains(&stop)).unwrap_or(0);
        let place = |stop: Stop| stacks[side_of(stop)].iter().position(|s| *s == stop).unwrap_or(0);
        let outer = |stop: Stop| place(stop).checked_sub(1).map(|k| stacks[side_of(stop)][k]);
        let inner = |stop: Stop| stacks[side_of(stop)].get(place(stop) + 1).copied();
        let last_tile = self.laid.tiles.len().checked_sub(1).map(At::Tile);
        let (mut dx, mut dy) = (dx, dy);
        while dx != 0 || dy != 0 {
            let (sx, sy) = if dx != 0 { (dx.signum(), 0) } else { (0, dy.signum()) };
            dx -= sx;
            dy -= sy;
            at = match at {
                At::Tile(t) => match grid::arrow(&self.laid.tiles, t, sx, sy) {
                    Some(to) => At::Tile(to),
                    None => {
                        let side = if sy < 0 { 0 } else if sy > 0 { 2 } else if sx < 0 { 1 } else { 3 };
                        stacks[side].last().map_or(at, |&stop| self.selected(stop))
                    }
                },
                At::Bar(stop @ Stop::Row(row), i) => {
                    let side = side_of(stop);
                    let along = if side % 2 == 0 { sx } else { sy };
                    let toward = match side {
                        0 => sy > 0,
                        1 => sx > 0,
                        2 => sy < 0,
                        _ => sx < 0,
                    };
                    if along != 0 {
                        At::Bar(stop, (i as i32 + along).clamp(0, self.row_len(row) as i32 - 1) as usize)
                    } else if toward {
                        // The next row in, then the tiles: from under them the last, else the first.
                        match inner(stop) {
                            Some(next) => self.selected(next),
                            None => match last_tile {
                                Some(last) => if side == 2 { last } else { At::Tile(0) },
                                None => (1..4).find_map(|k| stacks[(side + k) % 4].last()).map_or(at, |&row| self.selected(row)),
                            },
                        }
                    } else {
                        outer(stop).map_or(at, |up| self.selected(up))
                    }
                }
            };
        }
        self.go(at);
    }

    /// A press on the row's entry the cursor is on: the page or tab opens (the cursor stays on it).
    fn open_entry(&mut self, row: Strip, i: usize) {
        match row {
            Strip::Pages => self.go_page(i),
            Strip::Tabs => self.go_tab(i),
            Strip::Subs => self.go_sub(i),
        }
        self.go(At::Bar(Stop::Row(row), i));
    }

    /// What the screen's first and last knobs do here (issue #473).
    pub fn knobs(&self) -> [&'static str; 2] {
        match self.edit {
            _ if self.laid.tiles.is_empty() => [""; 2],
            Edit::Value(..) | Edit::Learn(_) => ["Value"; 2],
            Edit::List(_) => ["↕"; 2],
            Edit::None if self.strip.is_some() || !self.lists() => ["↔", "↕"],
            Edit::None => ["↕", "Value"],
        }
    }

    pub fn act(&mut self, action: Action) -> Outcome {
        let outcome = self.handle(action);
        self.publish();
        self.show();
        outcome
    }

    fn handle(&mut self, action: Action) -> Outcome {
        self.pointer_focused = false;
        match (self.edit, action) {
            (Edit::List(k), Action::Move { by, .. } | Action::Arrow { dy: by, dx: 0 }) => {
                let n = self.params[self.laid.tiles[k].param].values().min(64) as i32;
                self.list_cursor = (self.list_cursor as i32 + by).clamp(0, (n - 1).max(0)) as usize;
                self.list_follow = true;
            }
            (Edit::List(k), Action::Confirm(_)) => {
                let p = self.params[self.laid.tiles[k].param].clone();
                self.set_once(&p, p.min + self.list_cursor as f64);
                self.edit = Edit::None;
            }
            (Edit::List(_), Action::Cancel(_)) => self.edit = Edit::None,
            (Edit::Learn(_), Action::Move { by, .. }) => self.learn.key = (self.learn.key + by as i64).clamp(0, 127),
            (Edit::Learn(_), Action::Arrow { dx, dy }) => self.learn.key = (self.learn.key + (dx - dy) as i64).clamp(0, 127),
            (Edit::Learn(_), Action::Confirm(_)) => {
                self.learned(self.learn.key);
                self.edit = Edit::None;
            }
            (Edit::Learn(_), Action::Cancel(_)) => self.edit = Edit::None,
            (Edit::Value(k, part), Action::Move { by, .. }) => self.dial(k, part, by),
            (Edit::Value(k, part), Action::Arrow { dx, dy }) => self.dial(k, part, dx - dy),
            (Edit::Value(k, 0), Action::Confirm(_)) if self.laid.tiles[k].control == Control::Range => {
                if let Some(h) = self.param_of(k, 1) {
                    self.begin(h.id);
                }
                self.edit = Edit::Value(k, 1);
            }
            (Edit::Value(..), Action::Confirm(_) | Action::Cancel(_)) => {
                self.end_gestures();
                self.edit = Edit::None;
            }
            // A press on a page or a tab opens that one, and the cursor stays on it.
            (Edit::None, Action::Confirm(_)) if self.strip.is_some() => {
                if let Some((row, i)) = self.strip {
                    self.open_entry(row, i);
                }
            }
            // The list's rows: the right knob and left and right change the row's value; the dial, the left knob, up and down
            // move. On the pages' or the tabs' row the knobs walk it as before.
            // Backspace puts the cursor's tile back at its default, through the same `params.set` an edit sends (#511).
            (Edit::None, Action::Reset) if self.strip.is_none() => self.reset_tile(),
            (Edit::None, Action::Move { pane: Some(1), by } | Action::Arrow { dx: by, dy: 0 }) if self.lists() && self.strip.is_none() => self.edit_row(by),
            (Edit::None, Action::Move { by, .. } | Action::Arrow { dx: 0, dy: by }) if self.lists() && self.strip.is_none() => {
                self.end_gestures();
                self.step(by);
            }
            // The right knob on a widget's stop changes it, in a gesture that ends when the cursor leaves it (RFC 0051).
            (Edit::None, Action::Move { pane: Some(1), by }) if self.strip.is_none() && self.cursor.and_then(|c| self.laid.tiles.get(c)).is_some_and(|t| t.stop.is_some()) => self.edit_row(by),
            (Edit::None, Action::Move { pane: Some(0), by }) => self.arrow(by, 0),
            (Edit::None, Action::Move { pane: Some(1), by }) => self.arrow(0, by),
            (Edit::None, Action::Move { by, .. }) => self.step(by),
            (Edit::None, Action::Arrow { dx, dy }) => self.arrow(dx, dy),
            (_, Action::Page(by)) => {
                let _ = self.turn_page(by);
            }
            (Edit::None, Action::End(by)) => {
                let last = self.laid.tiles.len().checked_sub(1);
                self.go(At::Tile(0));
                self.cursor = last.map(|last| if by < 0 { 0 } else { last });
            }
            (Edit::None, Action::Confirm(_)) => match self.cursor {
                Some(c) => self.press(c),
                None => self.cursor = (!self.laid.tiles.is_empty()).then_some(0),
            },
            // Cancel backs out a layer: the cursor on the search, a row of tabs or a tile, the search (the
            // reference's Escape), then the screen.
            (Edit::None, Action::Cancel(_)) => {
                self.end_gestures();
                if self.at().is_some() {
                    self.go(At::Tile(0));
                    self.cursor = None;
                } else {
                    if self.search.is_empty() {
                        return Outcome::Back;
                    }
                    self.set_search(String::new());
                }
            }
            _ => {}
        }
        Outcome::Stay
    }

    /// Whether the page has a search field: a plugin of more than 24 parameters, as the reference's.
    fn search_shown(&self) -> bool {
        self.params.len() > TABBED_ABOVE && !self.local
    }

    /// The search text changed: its matches from every page are laid out from the top.
    fn set_search(&mut self, text: String) {
        self.search = text.trim().to_string();
        self.end_gestures();
        self.edit = Edit::None;
        self.scroll = 0.;
        self.cursor = None;
        self.relayout();
        self.ask_values();
    }

    /// The keyboard's text for the search (Done): an empty one ends the search.
    pub fn entered(&mut self, text: &str) {
        self.set_search(text.to_string());
        self.show();
    }

    /// The keyboard was closed with nothing (Cancel).
    pub fn not_entered(&mut self) {}

    // Touch.

    /// The plugin's name, for the bar's title.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The page's actions, which the top bar carries: Default (enabled when the cursor's tile differs, #511),
    /// the search, the morph between the part's two versions (#497), the view toggle, Take up and Assign.
    fn bar(&self) -> Vec<(BarTool, crate::topbar::Tool)> {
        use crate::topbar::Tool;
        let mut tools = vec![];
        if !self.local {
            tools.push((BarTool::Default, Tool { enabled: self.cursor_can_reset(), ..Tool::new("Default") }));
        }
        if self.search_shown() {
            tools.push((BarTool::Search, Tool::new(if self.search.is_empty() { "Search".to_string() } else { format!("Search: {}", self.search) })));
        }
        if self.part != 0 && !self.local {
            tools.push((BarTool::Morph, Tool::new(if self.morph.is_some() { "Morph" } else { "+ Morph" })));
        }
        // The view toggle, where the plugin has a layout: on while the generated editor is shown.
        if !self.layouts.is_empty() && !self.local {
            tools.push((BarTool::View, Tool { on: self.generated, ..Tool::new("Generated editor") }));
        }
        // The plugin's own screen, where it has one for this platform: on while the person's choice is it.
        if self.own_pick() != oscairn_package::ui::Pick::Generated(oscairn_package::ui::Why::NoUi) && !self.local {
            let on = self.own_ui.as_ref().is_some_and(|u| u.prefer_custom != self.own_toggled);
            tools.push((BarTool::OwnUi, Tool { on, ..Tool::new("Plugin's screen") }));
        }
        // The panel's mapping of this plugin, kept for the Performance with the page closed (#287).
        if self.part != 0 && !self.local {
            tools.push((BarTool::TakeUp, Tool::new("Take up")));
            tools.push((BarTool::Assign, Tool::new("Assign")));
        }
        tools
    }

    pub fn bar_tools(&self) -> Vec<crate::topbar::Tool> {
        self.bar().into_iter().map(|t| t.1).collect()
    }

    /// The bar's action `i` of `bar_tools`.
    pub fn tool(&mut self, i: usize) -> Outcome {
        match self.bar().get(i).map(|t| t.0) {
            Some(BarTool::Default) => { self.reset_tile(); self.publish(); self.show(); }
            Some(BarTool::Search) => return self.search_tap(),
            Some(BarTool::Morph) => match &self.morph {
                Some(m) => (self.ready_menu, self.assigning) = (Some(Screen::morph_menu(m)), Default::default()),
                None => self.out.push((Request::Morph(self.node), "controls.addMorph", json!({"part": self.part}))),
            },
            Some(BarTool::View) => self.toggle_view(),
            Some(BarTool::OwnUi) => {
                self.own_toggled = !self.own_toggled;
                self.show();
            }
            Some(BarTool::TakeUp) => self.out.push((Request::TakeUp(self.node), "assignments.takeUp", json!({"part": self.part, "node": self.node}))),
            Some(BarTool::Assign) => self.ask_assignable(),
            None => {}
        }
        Outcome::Stay
    }

    /// The bar's Assign: which control plays the cursor's parameter (#64), asked with what each plays now.
    fn ask_assignable(&mut self) {
        let param = self.cursor.and_then(|k| self.laid.tiles.get(k)).and_then(|t| self.params.get(t.param)).filter(|p| !p.readonly());
        match param {
            Some(p) => self.out.push((Request::Assignable(self.node, p.id), "assignments.controls", json!({"part": self.part}))),
            None => {
                self.message = "Move the cursor to the value to assign".into();
                self.show();
            }
        }
    }

    /// The control chosen in the menu plays the parameter from now on.
    fn assign(&mut self, id: usize) {
        let (node, param, controls) = &std::mem::take(&mut self.assigning);
        if let Some(control) = controls.get(id) {
            self.out.push((Request::Assign, "assignments.set", json!({"control": control, "kind": "parameter", "node": node, "param": param})));
        }
    }

    /// The cursor is on the first stop, whichever it is: moving up leaves for the top bar.
    pub fn at_top(&self) -> bool {
        // Tabs along the bottom are not over the tiles: with no row over them the first tile is the top.
        let above = self.above();
        match self.at() {
            Some(At::Bar(Stop::Row(row), _)) => above.first() == Some(&Stop::Row(row)) && self.edit == Edit::None,
            Some(At::Tile(0)) => above.is_empty() && self.edit == Edit::None,
            _ => false,
        }
    }

    /// Back from anywhere on the screen: a dropdown that is open closes, else the screen goes; a value being
    /// changed is let go (its gesture ends).
    pub fn back(&mut self) -> Outcome {
        self.end_gestures();
        let open = matches!(self.edit, Edit::List(_));
        self.edit = Edit::None;
        self.cursor = None;
        self.strip = None;
        self.show();
        if open { Outcome::Stay } else { Outcome::Back }
    }

    /// The cursor goes elsewhere (Part Edit's chain column was tapped): none on the page, and a value being changed let go.
    pub fn drop_cursor(&mut self) {
        self.end_gestures();
        self.edit = Edit::None;
        self.cursor = None;
        self.strip = None;
        self.show();
    }

    /// A tap on the search button of the bar: the keyboard for its text.
    pub fn search_tap(&mut self) -> Outcome {
        self.end_gestures();
        self.edit = Edit::None;
        self.cursor = None;
        self.strip = None;
        self.show();
        Outcome::Prompt("Search parameters".into(), self.search.clone())
    }

    /// A drag begins on a tile's part.
    pub fn grab(&mut self, tile: i32, part: i32) {
        let Some(p) = self.param_of(tile as usize, part as usize) else { return };
        self.end_gestures();
        self.edit = Edit::None;
        self.strip = None;
        self.cursor = Some(tile as usize);
        self.pointer_focused = true;
        self.begin(p.id);
        self.show();
    }

    pub fn drag(&mut self, tile: i32, part: i32, norm: f32) {
        if self.coalesce {
            self.drag_at = Some((tile, part, norm));
            self.settle_later();
        } else {
            self.drag_now(tile, part, norm);
        }
    }

    fn drag_now(&mut self, tile: i32, part: i32, norm: f32) {
        let Some(p) = self.param_of(tile as usize, part as usize) else { return };
        let mut to = p.denorm(norm as f64);
        // A range's ends do not cross: the low end stays at or under the high, the high at or over the low.
        if self.laid.tiles[tile as usize].control == Control::Range {
            let low = self.params[self.laid.tiles[tile as usize].param].clone();
            if let Some(h) = self.high(&low) {
                to = if part == 1 { to.max(self.value(&low)) } else { to.min(self.value(h)) };
            }
        }
        if to != self.value(&p) {
            self.set(&p, to);
            self.show();
        }
    }

    pub fn release(&mut self, _tile: i32) {
        self.end_gestures();
        self.show();
    }

    /// A touch on a view's panel at (x, y) in the panel's pixels: whether it took a handle (its parameters'
    /// gestures begin; the cursor and a value being changed with the dial let go).
    pub fn view_down(&mut self, panel: i32, x: f32, y: f32) -> bool {
        let k = panel as usize;
        let Some(p) = self.laid.panels.get(k) else { return false };
        let Some((held, ids)) = self.with_view(p, |c| views::grab(&p.view, c, (x, y)).map(|h| (h.clone(), views::touched(&p.view, c, &h)))) else { return false };
        self.end_gestures();
        self.edit = Edit::None;
        self.cursor = None;
        self.strip = None;
        self.pointer_focused = true;
        for i in ids {
            self.begin(self.params[i].id);
        }
        self.view_held = Some((k, held));
        self.show();
        true
    }

    /// Sets what a view says (each parameter, its value), but not what already is.
    /// All of it is one `params.set`: the engine makes one undo step of the values of one request, so a handle that moves
    /// two parameters (a stage's rate and its level) is one step, not two.
    fn view_sets(&mut self, sets: Vec<(usize, f64)>) {
        let changed: Vec<(Param, f64)> = sets.into_iter().map(|(i, to)| (self.params[i].clone(), to)).filter(|(p, to)| *to != self.value(p)).collect();
        if changed.is_empty() {
            return;
        }
        self.message.clear();
        let values: Vec<Value> = changed.iter().map(|(p, to)| json!({"node": self.node, "param": p.id, "value": to})).collect();
        for (p, to) in &changed {
            self.values.insert(p.id, *to);
        }
        self.out.push((Request::Set, "params.set", json!({ "values": values })));
        for (p, to) in &changed {
            self.ask_text(p.id, *to);
        }
    }

    pub fn view_move(&mut self, panel: i32, x: f32, y: f32) {
        let k = panel as usize;
        let (Some(p), Some((held_panel, held))) = (self.laid.panels.get(k), self.view_held.clone()) else { return };
        if held_panel != k {
            return;
        }
        let sets = self.with_view(p, |c| views::drag(&p.view, c, &held, (x, y)));
        self.view_sets(sets);
        self.show();
    }

    /// The touch ends: the gestures end.
    pub fn view_up(&mut self, _panel: i32, _x: f32, _y: f32) {
        self.view_held = None;
        self.end_gestures();
        self.show();
    }

    /// A tap on a switch or a dropdown (`stop` -1), or on split buttons' stop.
    pub fn tap(&mut self, tile: i32, stop: i32) {
        let k = tile as usize;
        let Some(t) = self.laid.tiles.get(k).cloned() else { return };
        let learning = self.learning();
        if learning.is_some() && t.control == Control::Keys && stop >= 0 {
            self.learned(stop as i64);
            return self.show();
        }
        self.end_gestures();
        self.edit = Edit::None;
        self.cursor = Some(k);
        self.strip = None;
        self.pointer_focused = true;
        // A second tap on the lit button lets go.
        if learning == Some(k) {
            return self.show();
        }
        let p = self.params[t.param].clone();
        if self.lists() {
            // A row tapped is chosen; a drag or a wheel changes it.
        } else if t.control == Control::Buttons && stop >= 0 {
            self.set_once(&p, p.min + stop as f64);
        } else if t.control == Control::Stepper && stop >= 0 {
            // The minus button (stop 0) and the plus (stop 1): one whole step, kept in the parameter's range.
            let now = self.value(&p);
            let to = (now + if stop == 1 { 1. } else { -1. }).clamp(p.min.min(p.max), p.max.max(p.min));
            if to != now {
                self.set_once(&p, to);
            }
        } else {
            self.press(k);
        }
        self.show();
    }

    /// A dropdown's row tapped, or -1: closed. A group's name is no value: the list stays open.
    pub fn choose(&mut self, k: i32) {
        if let (Edit::List(tile), true) = (self.edit, k >= 0) {
            let p = self.params[self.laid.tiles[tile].param].clone();
            let groups = self.list_groups(tile);
            let Some(value) = (0..p.values()).find(|&v| list_row(&groups, v) == k as usize) else { return };
            self.set_once(&p, p.min + value as f64);
        }
        self.edit = Edit::None;
        self.show();
    }

    /// The name of the page shown (not while searching), for Play's list of plugin pages.
    pub fn page_name(&self) -> Option<&str> {
        self.entries.get(self.entry).filter(|_| !self.local && self.search.is_empty()).map(|e| self.model.pages[e.page].name.as_str())
    }

    /// The page of this name shown once the plugin's pages are known, as now if they are.
    pub fn want_page(&mut self, name: &str) {
        self.wanted = Some(name.to_string());
        self.go_wanted();
    }

    fn go_wanted(&mut self) {
        let Some(page) = self.wanted.as_ref().and_then(|w| self.model.pages.iter().position(|p| p.name == *w)) else { return };
        self.wanted = None;
        self.show_page(page as i32);
    }

    /// A tap on a page.
    pub fn show_page(&mut self, page: i32) {
        self.go_page(page as usize);
        self.show();
    }

    /// A tap on a tab of the page shown.
    pub fn show_tab(&mut self, tab: i32) {
        self.go_tab(tab as usize);
        self.show();
    }

    /// A tap on a third level's tab.
    pub fn show_sub(&mut self, sub: i32) {
        self.go_sub(sub as usize);
        self.show();
    }

    /// The first entry of a page (or of a search's end: the page chosen ends the search).
    fn go_page(&mut self, page: usize) {
        if let Some(e) = self.entries.iter().position(|e| e.page == page) {
            self.turn_page(e as i32 - self.entry as i32);
        }
    }

    /// The second level's entry (its first tab, where it has a third level).
    fn go_tab(&mut self, tab: usize) {
        let page = self.entries.get(self.entry).map_or(0, |e| e.page);
        let tab = self.model.pages.get(page).and_then(|p| p.groups.get(tab)).map_or(tab, |g| g.1.start);
        if let Some(e) = self.entries.iter().position(|e| e.page == page && e.tab == Some(tab)) {
            self.turn_page(e as i32 - self.entry as i32);
        }
    }

    /// The third level's entry under the second level's shown.
    fn go_sub(&mut self, sub: usize) {
        let Some(e) = self.entries.get(self.entry).copied() else { return };
        let start = self.model.pages[e.page].third(e.tab.unwrap_or(0)).start;
        if let Some(k) = self.entries.iter().position(|x| x.page == e.page && x.tab == Some(start + sub)) {
            self.turn_page(k as i32 - self.entry as i32);
        }
    }

    pub fn scrolled(&mut self, by: f32) {
        self.scroll += by;
        let view = self.ui.upgrade().map_or(400., |ui| ui.global::<GridState>().get_view_height());
        self.scroll = self.scroll.clamp(0., (self.laid.height - view).max(0.));
        self.show();
    }

    /// The dropdown's scroll bar or a finger drag: the view is `offset` thousandths of a value from the top (a touch only, it
    /// selects nothing yet, so the cursor drops to the first value wholly in view to stay on a shown one).
    pub fn list_scroll_to(&mut self, offset: i32) {
        let Some(ui) = self.ui.upgrade() else { return };
        let g = ui.global::<GridState>();
        let total = g.get_list().row_count();
        let c = Cursor { at: None, ..self.list_scroll }.fitted(total, g.get_list_per_view().max(1) as usize, g.get_list_view().max(1) as usize);
        self.list_scroll = c.scrolled(offset.max(0) as usize);
        let row = (self.list_scroll.first + usize::from(self.list_scroll.shift > 0)).min(total.saturating_sub(1));
        let groups = if let Edit::List(k) = self.edit { self.list_groups(k) } else { vec![] };
        self.list_cursor = (0..total - groups.len().min(total)).find(|&v| list_row(&groups, v) >= row).unwrap_or(0);
        self.list_follow = false;
        self.show();
    }

    /// The grid's shared scroll bar: the view is `offset` thousandths of a pixel from the top (a touch only; the cursor
    /// stays where it is).
    pub fn scroll_tiles(&mut self, offset: i32) {
        let view = if self.height > 0. { self.height } else { 405. };
        self.scroll = (offset.max(0) as f32 / 1000.).clamp(0., (self.laid.height - view).max(0.));
        self.show();
    }

    pub fn hidden(&mut self) {
        self.settle_timer.stop();
        self.feed_timer.stop();
        self.end_gestures();
        self.edit = Edit::None;
        if self.pick_return.is_some() {
            // The Library owns the cursor while picking; `shown` restores this exact stop on Back and Picked.
            self.cursor = None;
            self.strip = None;
        }
        // The screen knobs go back to what they play without a page.
        self.published = Value::Null;
        self.out.push((Request::View, "controllers.view", json!({"screen": {"name": "", "params": []}})));
    }

    /// Changes that came within one frame are shown once, the drag at its latest place (`coalesce`).
    pub fn settle(&mut self) {
        self.apply_drag();
        if self.due {
            self.show();
        }
    }

    fn settle_later(&mut self) {
        if !self.settle_timer.running() {
            self.settle_timer.start(slint::TimerMode::SingleShot, std::time::Duration::from_millis(16), crate::shell::later(|a| a.on_params(|p| p.settle())));
        }
    }

    fn show_soon(&mut self) {
        if self.coalesce {
            self.due = true;
            self.settle_later();
        } else {
            self.show();
        }
    }

    fn apply_widget_sets(&mut self) {
        for (id, to) in std::mem::take(&mut self.widget_sets) {
            let Some(p) = self.params.iter().find(|p| p.id == id && !p.readonly()).cloned() else { continue };
            if (to - self.value(&p)).abs() != 0.0 {
                self.set(&p, to);
                self.due = true;
            }
        }
    }

    fn apply_drag(&mut self) {
        self.apply_widget_sets();
        if let Some((tile, part, norm)) = self.drag_at.take() {
            self.drag_now(tile, part, norm);
        }
    }

    /// Value changes and drags are shown a frame later, together (the shell's).
    pub fn coalescing(mut self) -> Screen {
        self.coalesce = true;
        self
    }

    pub fn shown(&mut self) {
        // The grid's resize callback is `shown` too. While the Library picker is open (or another screen is up), that
        // transient callback is not the Params return: leave both the layout and the pending return stop alone.
        if self.ui.upgrade().is_some_and(|ui| ui.get_screen() != crate::shell::Screen::Params as i32) {
            return;
        }
        if !self.laid.tiles.is_empty() {
            self.publish();
        }
        self.show();
        if let Some(returned) = self.pick_return.take() {
            self.chosen_generation = self.chosen_generation.wrapping_add(1);
            if returned.node == self.node {
                if let Some(k) = self.laid.tiles.iter().position(|t| {
                    let id = self.params[t.param].id;
                    self.picker_of(id).is_some_and(|p| {
                        p.id == returned.picker && p.item_type == returned.item_type && p.max_version == returned.max_version
                    })
                }) {
                    self.cursor = Some(k);
                    self.strip = None;
                    self.show();
                }
            }
        }
    }
}

/// The row of a list's value `at` where each group's name has a row over its first value.
fn list_row(groups: &[(String, usize)], at: usize) -> usize {
    at + groups.iter().filter(|g| g.1 <= at).count()
}

/// The nth level of a module path, or "".
pub fn level(module: &str, n: usize) -> &str {
    module.split('/').nth(n).filter(|_| !module.is_empty()).unwrap_or("")
}

/// A name's leading word with the number after it when it has one ("Step 6"); empty when nothing would be left.
fn lead(name: &str) -> String {
    let Some(end) = name.find(' ') else { return String::new() };
    if let Some(next) = name[end + 1..].find(' ').map(|n| n + end + 1) {
        if name[end + 1..next].chars().all(|c| c.is_ascii_digit()) && next > end + 1 {
            return name[..next].to_string();
        }
    }
    name[..end].to_string()
}

/// The parameters an editor shows: hidden ones left out; and for a plugin of more than 24 that gives no
/// module paths, modules from its names' leading words, in module order, as `editorParameters`.
pub fn editor_parameters(mut params: Vec<Param>) -> Vec<Param> {
    params.retain(|p| !p.hidden());
    if params.len() <= TABBED_ABOVE || params.iter().any(|p| !p.module.is_empty()) {
        return params;
    }
    for depth in 0..2 {
        let mut count: HashMap<String, usize> = HashMap::new();
        let mut page: HashMap<String, usize> = HashMap::new();
        for p in &params {
            *page.entry(level(&p.module, 0).to_string()).or_default() += 1;
            let l = lead(&p.name);
            if !l.is_empty() {
                *count.entry(format!("{}/{}", p.module, l)).or_default() += 1;
            }
        }
        for p in &mut params {
            let l = lead(&p.name);
            if l.is_empty() || count[&format!("{}/{}", p.module, l)] < 2 || (depth == 1 && (p.module.is_empty() || page[level(&p.module, 0)] <= TABBED_ABOVE)) {
                continue;
            }
            p.module = if p.module.is_empty() { l.clone() } else { format!("{}/{}", p.module, l) };
            p.name = p.name[l.len() + 1..].to_string();
        }
    }
    params.sort_by_key(|p| natural(&p.module));
    params
}

/// A `params.list` as the screen keeps it: the parameters an editor shows, then the hidden ones, which only a layout file names.
fn listed_parameters(list: &Value) -> Vec<Param> {
    let all = grid::parse(list);
    let hidden: Vec<Param> = all.iter().filter(|p| p.hidden()).cloned().collect();
    let mut params = editor_parameters(all);
    params.extend(hidden);
    params
}

/// A natural order: runs of digits compare as numbers.
fn natural(s: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut digits = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            if !digits.is_empty() {
                out.push((std::mem::take(&mut word), digits.parse().unwrap_or(0)));
                digits.clear();
            }
            word.push(c);
        }
    }
    out.push((word, digits.parse().unwrap_or(0)));
    out
}

/// "Operator 12" is ("Operator", 12); a name without a trailing number has none.
pub fn numbered(name: &str) -> (String, i64) {
    let end = name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if end == name.len() || end == 0 || !name[..end].ends_with(' ') {
        return (name.to_string(), -1);
    }
    (name[..end - 1].to_string(), name[end..].parse().unwrap_or(-1))
}

/// A page per top-level module in the plugin's order, numbered pages of one kind together in number order.
pub fn editor_pages(params: &[Param]) -> Vec<(String, Vec<usize>)> {
    let mut pages: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, p) in params.iter().enumerate() {
        let top = if p.module.is_empty() { "Main".to_string() } else { level(&p.module, 0).to_string() };
        match pages.iter_mut().find(|(n, _)| *n == top) {
            Some(page) => page.1.push(i),
            None => pages.push((top, vec![i])),
        }
    }
    let mut family: HashMap<String, usize> = HashMap::new();
    for (i, p) in pages.iter().enumerate() {
        family.entry(numbered(&p.0).0).or_insert(i);
    }
    pages.sort_by_key(|(n, _)| {
        let (kind, number) = numbered(n);
        (family[&kind], number)
    });
    pages
}

/// The tabs of a page of more than 24 parameters: its second-level modules, when there are two or more.
pub fn tabs_for(params: &[Param], page: &[usize]) -> Vec<String> {
    if page.len() <= TABBED_ABOVE {
        return vec![];
    }
    let mut names: Vec<String> = Vec::new();
    for &i in page {
        let n = level(&params[i].module, 1).to_string();
        if !names.contains(&n) {
            names.push(n);
        }
    }
    if names.len() < 2 {
        names.clear();
    }
    names
}

/// A value without trailing zeros ("0.0100000" is "0.01"), as the JUCE tidyNumber.
fn tidy(v: f64) -> String {
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Whether a parameter's value differs from its reported default (`params.list` `defaultValue`): a stepped one by
/// equality, a continuous one by more than half of one display step — the grid's dial steps a continuous parameter by
/// `(max - min) / 100` (`dial`), so half a step is `(max - min) / 200`, the same step and not a new number.
fn differs_from_default(p: &Param, v: f64) -> bool {
    let d = default_of(p);
    if p.stepped {
        v != d
    } else {
        (v - d).abs() > (p.max - p.min) / 200.
    }
}

/// The default as `value` reads it for a parameter no value has arrived for, and as Reset sends it: clamped into the range.
fn default_of(p: &Param) -> f64 {
    p.default.clamp(p.min.min(p.max), p.max.max(p.min))
}


#[cfg(test)]
mod tests {
    use super::*;

    fn p(id: u32, name: &str, module: &str, priority: u64) -> Param {
        Param { id, name: name.into(), module: module.into(), max: 1., priority, ..Default::default() }
    }

    #[test]
    fn pages_follow_the_modules_and_numbered_ones_sit_together() {
        let params = vec![p(0, "Gain", "", 0), p(1, "Level", "Operator 2", 0), p(2, "Level", "Filter/Main", 0), p(3, "Level", "Operator 1", 0), p(4, "Mix", "Operator 1/Env", 0)];
        let pages: Vec<(String, Vec<usize>)> = editor_pages(&params);
        let expected: Vec<(String, Vec<usize>)> = vec![("Main".into(), vec![0]), ("Operator 1".into(), vec![3]), ("Operator 2".into(), vec![1]), ("Filter".into(), vec![2])];
        // "Operator 1/Env" is on the page of its top-level module, "Operator 1".
        assert_eq!(pages.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["Main", "Operator 1", "Operator 2", "Filter"]);
        assert_eq!(pages[1].1, vec![3, 4]);
        assert_eq!(pages[0], expected[0]);
    }

    #[test]
    fn priorities_first_then_the_plugins_order_and_hidden_ones_go() {
        let mut params = vec![p(0, "A", "", 0), p(1, "B", "", 2), p(2, "C", "", 1), p(3, "D", "", 0)];
        params[3].flags = grid::FLAG_HIDDEN;
        let shown = editor_parameters(params);
        assert_eq!(shown.len(), 3);
        let mut order: Vec<usize> = vec![0, 1, 2];
        by_priority(&shown, &mut order);
        assert_eq!(order, [2, 1, 0]);
    }

    #[test]
    fn a_big_plugin_without_modules_is_grouped_by_the_leading_words_of_its_names() {
        let mut params: Vec<Param> = (0..13).map(|i| p(i, &format!("Osc{} Detune", i % 2), "", 0)).collect();
        params.extend((13..30).map(|i| p(i, &format!("Filter Cutoff {i}"), "", 0)));
        params.push(p(30, "Master", "", 0));
        let shown = editor_parameters(params);
        let modules: std::collections::BTreeSet<_> = shown.iter().map(|p| p.module.clone()).collect();
        assert!(modules.contains("Filter") && modules.contains("Osc0") && modules.contains("Osc1"), "{modules:?}");
        assert!(shown.iter().any(|p| p.module == "Osc0" && p.name == "Detune"), "the leading word moves into the module");
        assert!(shown.iter().any(|p| p.module.is_empty() && p.name == "Master"), "a word that leads one name only stays in it");
    }

    #[test]
    fn a_parameter_that_keeps_moving_leaves_no_text_for_each_value_it_passed() {
        let mut s = Screen::new_detached();
        s.params = vec![p(0, "Cutoff", "", 0), Param { stepped: true, max: 3., ..p(1, "Wave", "", 0) }];
        let take = |s: &mut Screen, param: u32, value: f64| {
            s.value_arrived(param, value);
            s.out.clear();
            s.reply(Request::Text(param, value.to_bits()), Ok(json!({"text": format!("{value}")})));
        };
        for v in 0..4 {
            take(&mut s, 1, f64::from(v));
        }
        for i in 0..20 * TEXTS_PASSING {
            take(&mut s, 0, i as f64 / 1e6);
        }
        assert!(s.texts.len() < 2 * TEXTS_PASSING, "{} texts kept", s.texts.len());
        assert_eq!(s.value_text(&s.params[0]), format!("{}", (20 * TEXTS_PASSING - 1) as f64 / 1e6), "the value it stands at keeps its text");
        assert_eq!((0..4).filter(|v| s.texts.contains_key(&(1, f64::from(*v).to_bits()))).count(), 4, "a stepped parameter's texts stay");
    }

    #[test]
    fn tabs_only_on_a_page_of_more_than_24() {
        let big: Vec<Param> = (0..30).map(|i| p(i, "P", if i < 15 { "Osc/A" } else { "Osc/B" }, 0)).collect();
        let page: Vec<usize> = (0..30).collect();
        assert_eq!(tabs_for(&big, &page), ["A", "B"]);
        assert!(tabs_for(&big, &page[..20]).is_empty());
        assert_eq!(numbered("Operator 12"), ("Operator".to_string(), 12));
        assert_eq!(numbered("Cutoff"), ("Cutoff".to_string(), -1));
        assert_eq!(tidy(0.0100000), "0.01");
    }
}

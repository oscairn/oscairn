// SPDX-License-Identifier: AGPL-3.0-or-later
//! The oscairn.layout file format (docs/layout-file.md, docs/layout-file.schema.json): a plugin's screen as versioned
//! data, one file per screen mode (RFC 0048, "Layout files"). One reader for both workspaces: `check` is the plugin
//! check's (a port of core/control/src/layout.cpp's `layoutError`, function by function, its refusals and messages the
//! same), and `read` is what the UI draws (ui/src/plugin_layout.rs), built only from a file `check` passes.
//!
//! Drawn: pages; `label` (a heading over the controls after it, or at its cells with a `place`); `knob`, `slider`,
//! `drawbar`, `switch`, `list`, `patch-jack`, `stepper`, `range` and `button` (the tile's control); `led` (a light a feed drives); `table` (a heading per row, its
//! columns' parameters under it); `detail` (its controls bound to the selected row of its table); `view` (the
//! parameters of a rich view: `fm`, `envelope`, `keymap`); `visible` rules by a parameter's value or a table's row;
//! `widget` (format version 2, RFC 0051): a `.slint` file under its layout folder's `widgets/` that the UI's widget
//! runtime draws (ui/src/widgets.rs), and its `fallback`, a control, label or view (or a list of them) drawn until then and
//! wherever it cannot be; `knobs` maps a shared selection's chosen entry to the screen knobs without a detail (#736);
//! layout.cpp checks it the same (#625).

pub mod json;

use json::Value;
use std::collections::{HashMap, HashSet};

/// A parameter as the reader needs it: what `params.list` gives (docs/control-protocol.md), its oscairn.ui `field` by
/// name ("" for none).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Param {
    pub id: u32,
    pub name: String,
    pub module: String,
    pub field: String,
    pub index: u64,
    pub stepped: bool,
    pub view: u64,
    /// Its `CLAP_PARAM_IS_HIDDEN` now: a reference to it resolves, and a page with nothing else to show is left out.
    pub hidden: bool,
}

/// One layout file read against a plugin's parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// `full` or `compact`.
    pub mode: String,
    pub min: (f32, f32),
    /// The cells `place` counts in: columns and rows (12 by 8 when the file gives none).
    pub grid: (u32, u32),
    pub pages: Vec<LayoutPage>,
    /// The `tabs` block's placement of each level (format version 2, RFC 0051 step 3): -1 the host's, 0 top, 1 left,
    /// 2 bottom, 3 right (the numbers the UI's TabPages draws by).
    pub places: [i32; 3],
    /// The `selection` elements, in the file's order (RFC 0051, #716). Selection `k`'s own control is the item whose
    /// `param` is the plugin's parameter count plus `k`: the host draws it with a choice of its own, never a plugin's.
    pub selections: Vec<Selection>,
    /// The `item-picker` elements, in the file's order (RFC 0052). Picker `k`'s focus stop is the item whose `param` is
    /// the plugin's parameter count plus the selections' plus `k`: the host draws it and opens its picker on a press.
    pub pickers: Vec<Picker>,
    /// The `palette`: each name and its color as the file writes it (`#RRGGBB`), for the host to hold to its theme.
    pub palette: Vec<(String, String)>,
    /// How many `keyboard` elements the file has (#531). Keyboard `k`'s item's `param` comes after the pickers' as theirs
    /// come after the selections': a key (0 to 127) of the host's own.
    pub keyboards: usize,
    /// The `patch-jack` elements' groups (#906), one entry for each jack drawn.
    pub jacks: Vec<Jack>,
}

/// A `patch-jack` element (#906): its parameter (an index into the editor's), and its picker's groups in order, each its
/// label and the parameter's value it begins at.
#[derive(Clone, Debug, PartialEq)]
pub struct Jack {
    pub param: usize,
    pub groups: Vec<(String, i64)>,
    pub dead: Option<i64>,
}

/// An `led` element (#906): a light as bright as its feed's first number, from 0 to 1.
#[derive(Clone, Debug, PartialEq)]
pub struct Led {
    pub label: String,
    pub feed: String,
    pub place: Place,
    /// Its visibility rules and its nested page, as an `Item`'s.
    pub visible: Option<(usize, f64)>,
    pub rows: Option<(String, Vec<u64>)>,
    pub tab: Option<usize>,
}

/// An `item-picker` element as the host draws it: its id, item type, label (its `label`, else its id), built-in name
/// (its `none`, `Oscairn` by default), `maxVersion` (0: any) and filter (its field and the stepped parameter's CLAP id).
#[derive(Clone, Debug, PartialEq)]
pub struct Picker {
    pub id: String,
    pub item_type: String,
    pub label: String,
    pub none: String,
    pub max_version: u32,
    pub filter: Option<(String, u32)>,
}

/// A `selection` element: its id (shared with the page's tables: details, rules and widgets name either), how many
/// entries it has, and its name (its `label`, else its id).
#[derive(Clone, Debug, PartialEq)]
pub struct Selection {
    pub id: String,
    pub count: u64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutPage {
    /// Its `title`, or its first shown parameter's module (`titleFromModule`, #909), as `tabs` and `groups` are named too.
    pub title: String,
    /// The headings placed at their cells (`label` elements with a `place`), with the nested page they are on.
    pub labels: Vec<(String, Place, Option<usize>)>,
    /// The page's nested pages (version 2): the pages of elements under it in order, and, where there is a third level,
    /// the second level's names with their range of those.
    pub tabs: Vec<String>,
    pub groups: Vec<(String, std::ops::Range<usize>)>,
    /// In order: the heading it sits under, the parameter (an index into the editor's), the control the element
    /// names ("" for a table's column: the host's choice), and its visibility rule (a parameter and the value it
    /// must have).
    pub items: Vec<Item>,
    /// The `widget` elements (format version 2, RFC 0051), each with the fallback drawn in its place until it is ready,
    /// or for good where it cannot be.
    pub widgets: Vec<Widget>,
    /// What the screen knobs play, first to last, where the file says it itself (`knobs`, #473).
    pub knobs: Vec<Knob>,
    /// The `led` elements (#906).
    pub leds: Vec<Led>,
}

/// An entry of a page's `knobs`: the parameter, its own `label`, and the nested page it is on as an item's `tab`.
#[derive(Clone, Debug, PartialEq)]
pub struct Knob {
    pub param: usize,
    pub label: Option<String>,
    pub tab: Option<usize>,
}

/// A `widget` element.
#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    /// The file, relative to its layout folder (`widgets/...`, `widget_file`'s rule).
    pub source: String,
    pub component: String,
    /// The widget API version it was written for.
    pub api: u32,
    /// Its bound parameters, in order: the widget's `values[0]`, `values[1]`...
    pub params: Vec<usize>,
    /// The screen knobs' parameters per entry of its shared selection (#736): each entry names indices into `params`,
    /// resolved to the editor's parameters here. Empty when the widget maps none.
    pub knobs: Vec<Vec<usize>>,
    /// The page's selection or table it shares (its `selected` and `choose`), by id.
    pub selection: Option<String>,
    /// The `data` feeds it names.
    pub data: Vec<String>,
    pub place: Place,
    /// The fallback's items and placed headings on the page (`items[...]`, `labels[...]`).
    pub items: std::ops::Range<usize>,
    pub labels: std::ops::Range<usize>,
    /// The nested page it is on (an index into its page's `tabs`); None on a page of elements.
    pub tab: Option<usize>,
}

/// The most parameters a widget binds (RFC 0051, the widget element; 128 since #716, for FM's envelopes with their scaling).
pub const WIDGET_PARAMS: usize = 128;

/// The most elements a widget's `fallback` list has (#914).
const FALLBACKS: usize = 128;

/// The most entries a `selection` has (as a detail's table has rows), and the check's words past it.
pub const SELECTIONS: usize = 64;
const SELECTION_COUNT: &str = "\"count\" is not a whole number from 1 to 64";

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub heading: String,
    pub param: usize,
    /// A `range`'s high end: the second parameter of its pair.
    pub high: Option<usize>,
    pub widget: &'static str,
    pub visible: Option<(usize, f64)>,
    /// A table's selection rule: shown only while the selected row of the table (its `id`) is one of these.
    pub rows: Option<(String, Vec<u64>)>,
    /// The table row a column's parameter is of: the cursor on it selects the row.
    pub table: Option<(String, u64)>,
    /// A `detail`'s control: shown only while this row of the table (its `id`) is the selected one.
    pub detail: Option<(String, u64)>,
    /// The element's own `label`: the tile's name in place of the parameter's.
    pub label: Option<String>,
    /// Its `place`, whole cells from the top left.
    pub place: Option<Place>,
    /// A `button`'s text, its `label` as given (empty: the icon alone); None, its value's text.
    pub text: Option<String>,
    /// A `button`'s icon (`ICONS`' place from 1; 0 none).
    pub icon: i32,
    /// A key `range` with a learn button at each end (its `learn`).
    pub learn: bool,
    /// Optional visual style variant for `switch`, `list`, or `slider` (`style` field, #983).
    pub style: Option<&'static str>,
    /// The nested page it is on (an index into its page's `tabs`); None on a page of elements.
    pub tab: Option<usize>,
}

/// The icons a `button` may name (docs/layout-file.md), in the order the widgets draw them from 1.
pub const ICONS: [&str; 2] = ["power", "edit"];

/// Visual style variants for `switch` controls (`style` field, RFC 0051 / #983).
pub const SWITCH_STYLES: [&str; 6] = ["box", "pill", "led", "rocker", "flat", "stop-tab"];
/// Visual style variants for `list` controls (`style` field, RFC 0051 / #983).
pub const LIST_STYLES: [&str; 2] = ["box", "segmented"];
/// Visual style variants for `slider` controls (`style` field, RFC 0051 / #983).
pub const SLIDER_STYLES: [&str; 4] = ["bar", "compact", "bipolar", "vertical"];

/// A `tabs` level's placements, and the numbers `Layout::places` gives them (-1 the host's).
const PLACES: [(&str, i32); 5] = [("top", 0), ("bottom", 2), ("left", 1), ("right", 3), ("host", -1)];

/// The most pages in one list of them, and the most levels.
const MOST_PAGES: usize = 16;
/// The most colors a layout's `palette` names.
const PALETTE: usize = 64;
const LEVELS: usize = 3;

/// The rich views a `view` may name.
const VIEWS: [&str; 5] = ["fm", "envelope", "keymap", "waveform", "adsr"];

/// Source prefix for vocabulary widgets (the host's own, RFC 0051 step 9).
pub const VOCABULARY_PREFIX: &str = "oscairn:";

/// The most controls a layout draws: a table repeating one parameter over many rows, or many views of many
/// parameters, is refused by `read` rather than drawn out of memory.
pub const MAX_ITEMS: usize = 65536;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// The layout a screen of `width` by `height` (what each layout's own tabs leave it) shows: the first mode whose `min` fits,
/// full before compact (RFC 0048 "The pick"); None (the generated editor) when none fits.
pub fn pick(layouts: &[Layout], width: f32, height: impl Fn(&Layout) -> f32) -> Option<usize> {
    ["full", "compact"].iter().find_map(|mode| layouts.iter().position(|l| l.mode == *mode && l.min.0 <= width && l.min.1 <= height(l)))
}

/// The folder inside a layout folder that holds its layouts' widget files (RFC 0051): reserved, never a plugin id's.
pub const WIDGETS: &str = "widgets";

/// Whether a name is one path part every platform reads the same: not empty, no `\\`, `:` or NUL, not ending in a dot or
/// a space (Windows drops them, so `.. ` would be `..`), and not a Windows device name (`con`, `nul.txt`, `COM1`).
fn plain_name(p: &str) -> bool {
    const DEVICES: [&str; 22] = ["con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9"];
    let stem = p.split('.').next().unwrap_or_default().trim_end();
    !p.is_empty() && !p.contains(['\\', ':', '\0']) && !p.ends_with(['.', ' ']) && !DEVICES.iter().any(|d| stem.eq_ignore_ascii_case(d))
}

/// Whether a plugin id can name its own layout folder, `Layouts/<id>/`: ASCII letters, digits, `.`, `-` and `_`, 1 to 128
/// bytes, a plain name (so not dots only, nor ending in a dot), and not `widgets` in any case, the plain layouts' widget
/// folder (a plugin's id is outside input; no separator or `..` reaches the path). layout.cpp's `layoutFolderName` is the
/// same rule.
pub fn folder_name_ok(id: &str) -> bool {
    !id.eq_ignore_ascii_case(WIDGETS) && (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) && plain_name(id)
}

/// The `Layouts/` folder beside a build: in the build folder (for a directory bundle, falling back to `Layouts/` beside
/// the bundle when the bundle itself has none), or in the folder holding a build file.
fn layouts(build: &std::path::Path) -> std::path::PathBuf {
    if build.is_dir() {
        let inside = build.join("Layouts");
        if std::fs::symlink_metadata(&inside).is_ok() {
            return inside;
        }
        if let Some(beside) = build.parent().map(|p| p.join("Layouts")) {
            if std::fs::symlink_metadata(&beside).is_ok() {
                return beside;
            }
        }
        return inside;
    }
    build.parent().map(|p| p.to_path_buf()).unwrap_or_default().join("Layouts")
}

/// The folder a plugin's layout files are read from (docs/layout-file.md "Where the files live"): `Layouts/<id>/` beside
/// the build when the bundle has a folder of exactly that name (compared as listed, so a case-insensitive file system
/// matches as a device's does) that is not a link, else the plain `Layouts/`, the files every plugin of the bundle without
/// its own folder shares. layout.cpp's `layoutFolder` is the same lookup.
pub fn folder(build: &std::path::Path, id: &str) -> std::path::PathBuf {
    let layouts = layouts(build);
    let own = folder_name_ok(id)
        && std::fs::read_dir(&layouts).is_ok_and(|mut r| r.any(|e| e.is_ok_and(|e| e.file_name() == id && e.file_type().is_ok_and(|t| t.is_dir()))));
    if own {
        layouts.join(id)
    } else {
        layouts
    }
}

/// A plugin's layout files, by name: the `*.json` files in `folder`'s answer. A link is never followed, neither as
/// `Layouts/` nor as a file, so one plugin's folder cannot read another's (or anything else's) files.
pub fn files(build: &std::path::Path, id: &str) -> Vec<std::path::PathBuf> {
    if !std::fs::symlink_metadata(layouts(build)).is_ok_and(|m| m.is_dir()) {
        return vec![];
    }
    let Ok(read) = std::fs::read_dir(folder(build, id)) else { return vec![] };
    let mut paths: Vec<_> = read.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    paths.sort();
    paths
}

/// The file a widget element's `source` names, within the folder of the layout that uses it (`folder`'s answer): a
/// relative path under that folder's `widgets/`, of plain names only, so a layout reaches its own widgets and never
/// another plugin's folder or anything outside. None: the source is refused. layout.cpp's `layoutWidgetFile` is the same.
/// shortcut: links inside widgets/ are the widget loader's to refuse (#693), as `files` does for layouts.
pub fn widget_file(folder: &std::path::Path, source: &str) -> Option<std::path::PathBuf> {
    let mut parts = source.split('/');
    (parts.next() == Some(WIDGETS) && source.split('/').all(plain_name) && parts.next().is_some()).then(|| folder.join(source))
}

impl Layout {
    /// Whether a page's (and nested page's) parameter under a heading is shown: every element of it there whose rules hold
    /// keeps it (`selected` is a table's selected row by its id).
    pub fn shown(&self, page: usize, tab: Option<usize>, heading: &str, param: usize, value: &dyn Fn(usize) -> f64, selected: &dyn Fn(&str) -> u64) -> bool {
        self.pages.get(page).is_none_or(|p| {
            p.items.iter().filter(|i| i.param == param && i.heading == heading && i.tab == tab).any(|i| {
                i.visible.is_none_or(|(q, v)| value(q) == v)
                    && i.rows.as_ref().is_none_or(|(t, rows)| rows.contains(&selected(t)))
                    && i.detail.as_ref().is_none_or(|(t, row)| selected(t) == *row)
            })
        })
    }

    /// The LEDs a page (or nested page) shows: those whose rules hold.
    pub fn leds(&self, page: usize, tab: Option<usize>, value: &dyn Fn(usize) -> f64, selected: &dyn Fn(&str) -> u64) -> Vec<&Led> {
        let on = |l: &&Led| l.tab == tab && l.visible.is_none_or(|(q, v)| value(q) == v) && l.rows.as_ref().is_none_or(|(t, rows)| rows.contains(&selected(t)));
        self.pages.get(page).map_or(vec![], |p| p.leds.iter().filter(on).collect())
    }

    /// Whether a parameter's value decides what a page shows.
    pub fn watches(&self, param: usize) -> bool {
        self.pages.iter().flat_map(|p| p.items.iter().map(|i| i.visible).chain(p.leds.iter().map(|l| l.visible))).flatten().any(|(q, _)| q == param)
    }
}

/// oscairn.ui's view fields by name (control.h's fieldName), as a reference's `field` names them.
fn is_field(name: &str) -> bool {
    const NAMED: [&str; 24] = [
        "delay",
        "attack",
        "hold",
        "decay",
        "sustain",
        "release",
        "keyLow",
        "keyHigh",
        "velocityLow",
        "velocityHigh",
        "breakpoint",
        "leftDepth",
        "rightDepth",
        "leftCurve",
        "rightCurve",
        "velocityDepth",
        "velocityCurve",
        "algorithm",
        "feedback",
        "operatorLevel",
        "ratio",
        "fine",
        "detune",
        "fixed",
    ];
    let numbered = |prefix: &str, low: u8, high: u8| {
        name.strip_prefix(prefix).is_some_and(|n| n.len() == 1 && n.as_bytes().first().is_some_and(|d| (b'0' + low..=b'0' + high).contains(d)))
    };
    NAMED.contains(&name) || numbered("level", 0, 8) || numbered("time", 1, 8) || numbered("rate", 1, 8)
}

/// A key or velocity map field (the keymap view's): ui/src/views.rs' is_map_field.
pub fn is_map_field(field: &str) -> bool {
    matches!(
        field,
        "keyLow"
            | "keyHigh"
            | "velocityLow"
            | "velocityHigh"
            | "breakpoint"
            | "leftDepth"
            | "rightDepth"
            | "leftCurve"
            | "rightCurve"
            | "velocityDepth"
            | "velocityCurve"
    )
}

/// An envelope's field (the envelope view's): ui/src/grid.rs' is_envelope.
pub fn is_envelope(field: &str) -> bool {
    matches!(field, "delay" | "attack" | "hold" | "decay" | "sustain" | "release")
        || ["level", "time", "rate"].iter().any(|k| field.strip_prefix(k).is_some_and(|n| n.parse::<u8>().is_ok()))
}

// ---- the check: layout.cpp, function by function

type Check<T = ()> = Result<T, String>;

fn problem(file: &str, path: &str, what: &str) -> String {
    format!("{file}{path} {what}")
}
fn missing(file: &str, path: &str, key: &str) -> String {
    problem(file, path, &format!("needs a \"{key}\""))
}

/// A JSON string member with a byte limit, or the problem with {file}{path}.
fn string_member_limit<'a>(obj: &'a Value, key: &str, file: &str, path: &str, limit: usize) -> Check<&'a str> {
    let v = obj.member(key).ok_or_else(|| missing(file, path, key))?;
    let Value::String(s) = v else { return Err(problem(file, path, &format!("\"{key}\" is not a string"))) };
    if s.len() > limit {
        return Err(problem(file, path, &format!("\"{key}\" is too long")));
    }
    Ok(s)
}

/// A JSON string member, or the problem with {file}{path}.
fn string_member<'a>(obj: &'a Value, key: &str, file: &str, path: &str) -> Check<&'a str> {
    string_member_limit(obj, key, file, path, 256)
}

/// strtod over a JSON number's text: Rust's parse is correctly rounded as strtod is.
fn number(text: &str) -> f64 {
    text.parse().unwrap_or(0.)
}

fn number_member(obj: &Value, key: &str, file: &str, path: &str) -> Check<f64> {
    match obj.member(key) {
        None => Err(missing(file, path, key)),
        Some(Value::Number(n)) => Ok(number(n)),
        Some(_) => Err(problem(file, path, &format!("\"{key}\" is not a number"))),
    }
}

/// strtoll in base 10: leading white space, a sign, digits, saturating; with how much it took (none when no digits).
fn strtoll(s: &str) -> (i64, usize) {
    let b = s.as_bytes();
    let mut at = b.iter().take_while(|c| matches!(c, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')).count();
    let negative = b.get(at) == Some(&b'-');
    if matches!(b.get(at), Some(b'-' | b'+')) {
        at += 1;
    }
    let digits = b.get(at..).unwrap_or_default().iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return (0, 0);
    }
    let mut n: i64 = 0;
    let mut over = false;
    for d in b.get(at..at + digits).unwrap_or_default() {
        let d = i64::from(d - b'0');
        match n.checked_mul(10).and_then(|n| if negative { n.checked_sub(d) } else { n.checked_add(d) }) {
            Some(v) => n = v,
            None => over = true,
        }
    }
    if over {
        n = if negative { i64::MIN } else { i64::MAX };
    }
    (n, at + digits)
}

/// The format is strict: a field it does not define is refused, so a typo is never silently ignored by the renderer.
fn only_keys(obj: &Value, allowed: &[&str], file: &str, path: &str) -> Check {
    if let Value::Object(members) = obj {
        if let Some((name, _)) = members.iter().find(|(name, _)| !allowed.contains(&name.as_str())) {
            return Err(problem(file, &format!("{path}/{name}"), "is a field the format does not define"));
        }
    }
    Ok(())
}

/// The grid `place` is in cells of: screen.grid, 12 columns by 8 rows when a file gives none.
#[derive(Clone, Copy)]
struct Grid {
    columns: i64,
    rows: i64,
}

/// A whole-number member of obj, or the problem. The C++ casts the double to long long, which saturates on the arm64
/// builds; Rust's cast saturates the same way.
fn whole_member(obj: &Value, key: &str, file: &str, path: &str) -> Check<i64> {
    let d = number_member(obj, key, file, path)?;
    if d != (d as i64) as f64 {
        return Err(problem(file, &format!("{path}/{key}"), "is not a whole number"));
    }
    Ok(d as i64)
}

/// An element's `place`: x, y, w, h in grid cells, inside the grid.
fn place(v: Option<&Value>, file: &str, path: &str, grid: Grid) -> Check<Option<Place>> {
    let Some(v) = v else { return Ok(None) };
    if !matches!(v, Value::Object(_)) {
        return Err(problem(file, path, "is not an object"));
    }
    only_keys(v, &["x", "y", "w", "h"], file, path)?;
    let x = whole_member(v, "x", file, path)?;
    let y = whole_member(v, "y", file, path)?;
    let w = whole_member(v, "w", file, path)?;
    let h = whole_member(v, "h", file, path)?;
    if x < 0 || y < 0 || w < 1 || h < 1 {
        return Err(problem(file, path, "needs x and y of zero or more, w and h of one or more"));
    }
    // The C++ adds without a check: a sum past the long long's range wraps and passes there; here it does not fit.
    let past = |a: i64, b: i64, limit: i64| a.checked_add(b).is_none_or(|s| s > limit);
    if past(x, w, grid.columns) || past(y, h, grid.rows) {
        return Err(problem(file, path, &format!("does not fit the screen's grid ({} by {} cells)", grid.columns, grid.rows)));
    }
    // Inside a grid of at most 64 by 64 cells.
    let cell = |n: i64| u32::try_from(n).unwrap_or(0);
    Ok(Some(Place { x: cell(x), y: cell(y), w: cell(w), h: cell(h) }))
}

/// A parameter reference: module (a module path), field (an oscairn.ui field name or "" for a plain parameter) and
/// index (an integer, or "{i}" in a table's column or a detail). Or {"id": N}, the plugin's CLAP parameter id alone:
/// the way to tell apart plain parameters that share a module.
#[derive(Clone, Default)]
struct Ref {
    module: String,
    field: String,
    index: String,
    id: Option<u32>,
}

impl Ref {
    /// Whether the row it is resolved for changes what it names.
    fn by_row(&self) -> bool {
        self.id.is_none() && [&self.module, &self.field, &self.index].iter().any(|s| s.contains("{i}"))
    }
}

fn reference(v: Option<&Value>, file: &str, path: &str) -> Check<Ref> {
    let Some(v @ Value::Object(_)) = v else { return Err(problem(file, path, "parameter reference is not an object")) };
    let mut out = Ref::default();
    if v.member("id").is_some() {
        only_keys(v, &["id"], file, path)?;
        let n = whole_member(v, "id", file, path)?;
        out.id = Some(u32::try_from(n).map_err(|_| problem(file, path, "\"id\" is not a parameter id"))?);
        return Ok(out);
    }
    only_keys(v, &["module", "field", "index"], file, path)?;
    out.module = string_member(v, "module", file, path)?.to_owned();
    out.index = match v.member("index") {
        None => return Err(missing(file, path, "index")),
        Some(Value::Number(n) | Value::String(n)) => n.clone(),
        Some(_) => return Err(problem(file, path, "\"index\" is not a number or \"{i}\"")),
    };
    match v.member("field") {
        Some(Value::String(f)) => out.field = f.clone(),
        Some(_) => return Err(problem(file, path, "\"field\" is not a string")),
        None => {}
    }
    Ok(out)
}

/// One reference, either concrete (`row` none) or the `row`-th of a table or detail: "{i}" in the reference is
/// replaced by `row`, then it must resolve to the one parameter the plugin declares with the same module, field and
/// index. The parameter's place in `ps` when it does.
fn resolve(r: &Ref, row: Option<i64>, file: &str, path: &str, ps: &[Param]) -> Check<usize> {
    if let Some(id) = r.id {
        return ps.iter().position(|p| p.id == id).ok_or_else(|| problem(file, path, &format!("resolves to no parameter with id {id}")));
    }
    let own = |s: &str| -> Check<String> {
        if !s.contains("{i}") {
            return Ok(s.to_owned());
        }
        let row = row.ok_or_else(|| problem(file, path, "uses {i} where no table row or detail selection is bound"))?;
        Ok(s.replace("{i}", &row.to_string()))
    };
    let (module, field, index) = (own(&r.module)?, own(&r.field)?, own(&r.index)?);
    let (idx, took) = strtoll(&index);
    if took != index.len() || idx < 0 {
        return Err(problem(file, path, "\"index\" is not a whole number"));
    }
    if !field.is_empty() && !is_field(&field) {
        return Err(problem(file, path, &format!("\"field\" \"{field}\" is not an oscairn.ui field")));
    }
    let found: Vec<usize> =
        (0..ps.len()).filter(|&i| ps.get(i).is_some_and(|p| p.module == module && p.field == field && i64::try_from(p.index) == Ok(idx))).collect();
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err(problem(file, path, &format!("resolves to no parameter \"{module}\"/{}/{idx}", if field.is_empty() { "plain" } else { &field }))),
        many => {
            let names: Vec<String> = many.iter().filter_map(|&i| ps.get(i)).map(|p| format!("\"{}\" (id {})", p.name, p.id)).collect();
            Err(problem(file, path, &format!("matches {} parameters, {}; refer to one by {{\"id\": N}}", many.len(), names.join(", "))))
        }
    }
}

/// A range's ends are of one kind: a key's with a key's, a velocity's with a velocity's, and anything else with
/// anything else (a key's 0 to 127 and a velocity's 1 to 127 look alike, but name different things).
fn kind_of(p: &Param) -> u8 {
    match p.field.as_str() {
        "keyLow" | "keyHigh" => 1,
        "velocityLow" | "velocityHigh" => 2,
        _ => 0,
    }
}

/// A page's tables: id, row count (as the C++'s first pass reads it).
type Tables = Vec<(String, i64)>;

/// RFC 0052's picker id and filter field: 1 to 32 bytes of lowercase letters, digits and '-'.
fn lower_word(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// RFC 0023's reverse-DNS item type ID (the C++ reader's reverseDns), with RFC 0052's ban on
/// Oscairn's own oscairn. types. The 128-byte bound is the type manifest's bound.
fn item_type_id(id: &str) -> bool {
    if id.len() > 128 || !id.contains('.') || id.starts_with("oscairn.") {
        return false;
    }
    id.split('.').all(|word| {
        !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// An item-picker (RFC 0052): its id, item type, built-in name, document version and optional
/// stepped-parameter mode filter. The caller owns the set so ids are unique across all layouts.
fn item_picker(el: &Value, file: &str, here: &str, ps: &[Param], pickers: &mut HashSet<String>) -> Check {
    let id = string_member_limit(el, "id", file, &format!("{here}/id"), 32)?;
    if !lower_word(id) {
        return Err(problem(file, &format!("{here}/id"), "is not 1 to 32 bytes of lowercase letters, digits and '-'"));
    }
    if pickers.contains(id) {
        return Err(problem(file, &format!("{here}/id"), &format!("uses id \"{id}\" twice")));
    }
    let type_id = string_member_limit(el, "type", file, &format!("{here}/type"), 128)?;
    if !item_type_id(type_id) {
        return Err(problem(file, &format!("{here}/type"), "is not an item type's ID"));
    }
    if el.member("none").is_some() {
        let name = string_member_limit(el, "none", file, &format!("{here}/none"), 32)?;
        if name.is_empty() {
            return Err(problem(file, &format!("{here}/none"), "is not a string of 1 to 32 bytes"));
        }
    }
    if el.member("maxVersion").is_some() {
        let n = whole_member(el, "maxVersion", file, here)?;
        // The draft-5 list call and control-protocol.schema.json bound maxVersion to uint32_t.
        if !(0..=i64::from(u32::MAX)).contains(&n) {
            return Err(problem(file, &format!("{here}/maxVersion"), "is not a whole number from 0 to 4294967295"));
        }
    }
    if let Some(filter) = el.member("filter") {
        if !matches!(filter, Value::Object(_)) {
            return Err(problem(file, &format!("{here}/filter"), "is not an object"));
        }
        only_keys(filter, &["field", "param"], file, &format!("{here}/filter"))?;
        let field = string_member_limit(filter, "field", file, &format!("{here}/filter"), 32)?;
        if !lower_word(field) {
            return Err(problem(file, &format!("{here}/filter/field"), "is not 1 to 32 bytes of lowercase letters, digits and '-'"));
        }
        let param = whole_member(filter, "param", file, &format!("{here}/filter"))?;
        if !(0..=i64::from(u32::MAX)).contains(&param) {
            return Err(problem(file, &format!("{here}/filter/param"), "is not a parameter id"));
        }
        let Ok(param_id) = u32::try_from(param) else {
            return Err(problem(file, &format!("{here}/filter/param"), "is not a parameter id"));
        };
        let Some(p) = ps.iter().find(|p| p.id == param_id) else {
            return Err(problem(file, &format!("{here}/filter/param"), &format!("resolves to no parameter with id {param}")));
        };
        if !p.stepped {
            return Err(problem(file, &format!("{here}/filter/param"), "names a parameter that is not stepped"));
        }
    }
    pickers.insert(id.to_owned());
    Ok(())
}

/// A visibility rule, one of two forms: a parameter's value (`parameter`, `value`), or the selected row of one of the
/// page's tables (`table`, `rows`: the row numbers it shows for).
fn visible(v: Option<&Value>, file: &str, path: &str, ps: &[Param], tables: &Tables) -> Check {
    let Some(v) = v else { return Ok(()) };
    if !matches!(v, Value::Object(_)) {
        return Err(problem(file, path, "visibility rule is not an object"));
    }
    if v.member("table").is_some() {
        only_keys(v, &["table", "rows"], file, path)?;
        let id = string_member(v, "table", file, path)?;
        let (_, count) =
            tables.iter().find(|t| t.0 == id).ok_or_else(|| problem(file, &format!("{path}/table"), &format!("points to no table on the page: \"{id}\"")))?;
        let Some(Value::Array(rows)) = v.member("rows").filter(|r| matches!(r, Value::Array(a) if !a.is_empty())) else {
            return Err(missing(file, path, "rows"));
        };
        for (n, r) in rows.iter().enumerate() {
            let row = match r {
                Value::Number(text) => Some(strtoll(text)).filter(|&(_, took)| took == text.len()).map(|(row, _)| row),
                _ => None,
            };
            if !row.is_some_and(|row| (1..=*count).contains(&row)) {
                return Err(problem(file, &format!("{path}/rows/{n}"), &format!("is not a row of table \"{id}\" (1 to {count})")));
            }
        }
        return Ok(());
    }
    only_keys(v, &["parameter", "value"], file, path)?;
    let r = reference(v.member("parameter"), file, &format!("{path}/parameter"))?;
    resolve(&r, None, file, &format!("{path}/parameter"), ps)?;
    if !matches!(v.member("value"), Some(Value::Number(_))) {
        return Err(missing(file, path, "value"));
    }
    Ok(())
}

const CONTROLS: [&str; 8] = ["knob", "slider", "drawbar", "switch", "list", "patch-jack", "stepper", "button"];

fn allowed_styles(kind: &str) -> Option<&'static [&'static str]> {
    match kind {
        "switch" => Some(&SWITCH_STYLES),
        "list" => Some(&LIST_STYLES),
        "slider" => Some(&SLIDER_STYLES),
        _ => None,
    }
}

fn style_of(kind: &str, e: &Value) -> Option<&'static str> {
    let s = text_of(e, "style")?;
    allowed_styles(kind)?.iter().copied().find(|&v| v == s)
}

/// A patch-jack's optional dead-patch value (#906): plugged in with no signal.
fn jack_dead(el: &Value, file: &str, here: &str) -> Check<Option<i64>> {
    if el.member("dead").is_none() {
        return Ok(None);
    }
    Ok(Some(whole_member(el, "dead", file, here)?))
}

/// A patch-jack's groups (#906): each a label and the value it begins at, in ascending order.
fn jack_groups(el: &Value, file: &str, here: &str) -> Check<Vec<(String, i64)>> {
    let Some(v) = el.member("groups") else { return Ok(vec![]) };
    let path = format!("{here}/groups");
    let list = match v {
        Value::Array(list) if (1..=64).contains(&list.len()) => list,
        _ => return Err(problem(file, &path, "is not an array of 1 to 64 groups")),
    };
    let mut groups: Vec<(String, i64)> = Vec::with_capacity(list.len());
    for (k, g) in list.iter().enumerate() {
        let at = format!("{path}/{k}");
        if !matches!(g, Value::Object(_)) {
            return Err(problem(file, &at, "is not an object"));
        }
        only_keys(g, &["label", "first"], file, &at)?;
        let label = string_member(g, "label", file, &at)?;
        if label.is_empty() {
            return Err(problem(file, &format!("{at}/label"), "is empty"));
        }
        let first = whole_member(g, "first", file, &at)?;
        if groups.last().is_some_and(|before| before.1 >= first) {
            return Err(problem(file, &format!("{at}/first"), "is not after the group before it"));
        }
        groups.push((label.to_owned(), first));
    }
    Ok(groups)
}

/// The walk's state: the parameters, the page's tables, the grid, and each detail's answer once worked out (a detail
/// inside a detail checks the same for every row of the outer one, so it is checked once).
struct Walk<'a, 'p> {
    /// A version 2 file: it may have widgets.
    two: bool,
    file: &'a str,
    ps: &'a [Param],
    tables: Tables,
    grid: Grid,
    details: HashMap<*const Value, Check>,
    pickers: &'p mut HashSet<String>,
}

impl Walk<'_, '_> {
    /// A page's elements. `rows` is none for a page proper and set to a row while walking a table's or a detail's
    /// children, so "{i}" expands to it.
    fn elements(&mut self, list: &Value, path: &str, rows: Option<i64>) -> Check {
        let file = self.file;
        let Value::Array(raw) = list else { return Err(problem(file, path, "is not an array of elements")) };
        // A page proper: learn every table's id and row count first, so a detail's {i} can spell its range wherever
        // the detail comes.
        if rows.is_none() {
            for (i, e) in raw.iter().enumerate() {
                let here = format!("{path}/{i}");
                // A selection (format version 2) is a table's row choice without its columns: details, rules and widgets
                // name either.
                let kind = string_member(e, "element", file, &here).ok();
                if kind != Some("table") && kind != Some("selection") {
                    continue;
                }
                let Ok(id) = string_member(e, "id", file, &here) else { continue }; // no detail can point to it
                let key = if kind == Some("table") { "rows" } else { "count" };
                let Some(Value::Number(n)) = e.member(key) else { return Err(missing(file, &here, key)) };
                let count = strtoll(n).0;
                if count < 1 {
                    return Err(problem(file, &here, if key == "rows" { "\"rows\" is not a whole number of rows" } else { SELECTION_COUNT }));
                }
                if self.tables.iter().any(|t| t.0 == id) {
                    return Err(problem(file, &here, &format!("uses id \"{id}\" twice")));
                }
                self.tables.push((id.to_owned(), count));
            }
        }
        for (i, el) in raw.iter().enumerate() {
            let here = format!("{path}/{i}");
            let kind = string_member(el, "element", file, &here)?;
            let mut allowed = vec!["element", "label", "id", "place", "visible"];
            match kind {
                "knob" | "drawbar" | "stepper" => allowed.push("parameter"),
                "slider" | "switch" | "list" => allowed.extend(["parameter", "style"]),
                "button" => allowed.extend(["parameter", "icon"]),
                "patch-jack" => allowed.extend(["parameter", "groups", "dead"]),
                "led" => allowed.push("feed"),
                "range" => allowed.extend(["parameter", "high", "learn"]),
                "keyboard" => {}
                "label" => allowed.push("text"),
                "image" => allowed.push("source"),
                "view" => allowed.push("name"),
                "table" => allowed.extend(["rows", "columns"]),
                "detail" => allowed.extend(["from", "elements"]),
                "item-picker" => allowed.extend(["type", "none", "maxVersion", "filter"]),
                "widget" if self.two => allowed.extend(["source", "component", "api", "parameters", "knobs", "data", "selection", "fallback"]),
                "widget" => return Err(problem(file, &here, "is a widget, which needs format version 2")),
                "selection" if self.two => allowed.push("count"),
                "selection" => return Err(problem(file, &here, "is a selection, which needs format version 2")),
                _ => return Err(problem(file, &here, &format!("has an element type the format does not know: \"{kind}\""))),
            }
            if let Value::Object(members) = el {
                if let Some((name, _)) = members.iter().find(|(name, _)| !allowed.contains(&name.as_str())) {
                    return Err(problem(file, &format!("{here}/{name}"), &format!("is a field the format does not define for a {kind}")));
                }
            }
            place(el.member("place"), file, &format!("{here}/place"), self.grid)?;
            visible(el.member("visible"), file, &format!("{here}/visible"), self.ps, &self.tables)?;
            match kind {
                "table" => {
                    // A table's rows is a whole number of one or more, here as in the page's first pass: a table inside
                    // a detail is checked the same way, and a missing "rows" is refused by name.
                    let count = whole_member(el, "rows", file, &here)?;
                    if count < 1 {
                        return Err(problem(file, &here, "\"rows\" is not a whole number of rows"));
                    }
                    let Some(Value::Array(columns)) = el.member("columns") else { return Err(missing(file, &here, "columns")) };
                    for (c, col) in columns.iter().enumerate() {
                        let col_path = format!("{here}/columns/{c}");
                        if !matches!(col, Value::Object(_)) {
                            return Err(problem(file, &col_path, "is not an object"));
                        }
                        only_keys(col, &["label", "parameter"], file, &col_path)?;
                        let at = format!("{col_path}/parameter");
                        let r = reference(col.member("parameter"), file, &at)?;
                        // Each row the C++ resolves: without {i} every row names the same parameter, so one does; with
                        // it each row a different one, so past one more row than there are parameters a row fails.
                        let last = if r.by_row() { count.min(i64::try_from(self.ps.len()).unwrap_or(i64::MAX).saturating_add(1)) } else { 1 };
                        for k in 1..=last {
                            resolve(&r, Some(k), file, &at, self.ps)?;
                        }
                    }
                }
                "selection" => {
                    // A selection (RFC 0051, #716): a named choice of one of `count` on its page, which the host draws once
                    // and its widgets, details and rules share; on a page itself, not in a detail.
                    string_member(el, "id", file, &format!("{here}/id"))?;
                    if rows.is_some() {
                        return Err(problem(file, &here, "is a selection inside a detail (a selection belongs on its page)"));
                    }
                    let count = whole_member(el, "count", file, &here)?;
                    if !(1..=SELECTIONS as i64).contains(&count) {
                        return Err(problem(file, &here, SELECTION_COUNT));
                    }
                }
                "detail" => {
                    let key: *const Value = el;
                    let answer = match self.details.get(&key) {
                        Some(answer) => answer.clone(),
                        None => {
                            let answer = self.detail(el, &here);
                            self.details.insert(key, answer.clone());
                            answer
                        }
                    };
                    answer?;
                }
                _ if CONTROLS.contains(&kind) => {
                    let at = format!("{here}/parameter");
                    let r = reference(el.member("parameter"), file, &at)?;
                    let p = resolve(&r, rows, file, &at, self.ps)?;
                    if matches!(kind, "stepper" | "button" | "patch-jack") && !self.ps.get(p).is_some_and(|p| p.stepped) {
                        return Err(problem(file, &here, &format!("a {kind} needs a whole-number parameter")));
                    }
                    if let (Some(styles), Some(_)) = (allowed_styles(kind), el.member("style")) {
                        let name = string_member(el, "style", file, &format!("{here}/style"))?;
                        if !styles.contains(&name) {
                            return Err(problem(file, &format!("{here}/style"), &format!("is not a {kind} style ({}): \"{name}\"", styles.join(", "))));
                        }
                    }
                    if kind == "button" && el.member("icon").is_some() {
                        // The icons the host draws for a button (ICONS).
                        let name = string_member(el, "icon", file, &format!("{here}/icon"))?;
                        if !ICONS.contains(&name) {
                            return Err(problem(file, &here, &format!("names an icon the host does not draw: \"{name}\"")));
                        }
                    }
                    if kind == "patch-jack" {
                        jack_groups(el, file, &here)?;
                        jack_dead(el, file, &here)?;
                    }
                }
                "range" => {
                    let (lo_path, hi_path) = (format!("{here}/parameter"), format!("{here}/high"));
                    let lo = reference(el.member("parameter"), file, &lo_path)?;
                    let l = resolve(&lo, rows, file, &lo_path, self.ps)?;
                    let Some(high) = el.member("high") else { return Err(missing(file, &here, "high")) };
                    let hi = reference(Some(high), file, &hi_path)?;
                    let h = resolve(&hi, rows, file, &hi_path, self.ps)?;
                    if l == h {
                        return Err(problem(file, &here, "a range's ends are the same parameter"));
                    }
                    if self.ps.get(l).map(kind_of) != self.ps.get(h).map(kind_of) {
                        return Err(problem(file, &here, "a range's low and high ends are of different kinds"));
                    }
                    match el.member("learn") {
                        None | Some(Value::Bool(false)) => {}
                        Some(Value::Bool(true)) if self.ps.get(l).map(kind_of) != Some(1) => return Err(problem(file, &here, "\"learn\" needs a range of keys")),
                        Some(Value::Bool(true)) if el.member("place").is_none() => return Err(problem(file, &here, "\"learn\" needs a \"place\"")),
                        Some(Value::Bool(true)) => {}
                        Some(_) => return Err(problem(file, &format!("{here}/learn"), "is not true or false")),
                    }
                }
                "view" => {
                    let name = string_member(el, "name", file, &format!("{here}/name"))?;
                    if !VIEWS.contains(&name) {
                        return Err(problem(file, &here, &format!("names a rich view oscairn.ui does not use: \"{name}\"")));
                    }
                }
                "image" if !matches!(el.member("source"), Some(Value::String(s)) if !s.is_empty()) => return Err(missing(file, &here, "source")),
                "keyboard" if el.member("place").is_none() => return Err(missing(file, &here, "place")),
                "led" => {
                    if rows.is_some() {
                        return Err(problem(file, &here, "is an led inside a detail (an led belongs on its page)"));
                    }
                    if string_member(el, "feed", file, &here)?.is_empty() {
                        return Err(problem(file, &format!("{here}/feed"), "is empty"));
                    }
                    if el.member("place").is_none() {
                        return Err(missing(file, &here, "place"));
                    }
                }
                "item-picker" => item_picker(el, file, &here, self.ps, self.pickers)?,
                "widget" => self.widget(el, &here, rows)?,
                _ => {} // a label, a keyboard, or an image with its source
            }
        }
        Ok(())
    }

    /// A widget: its file under its layout folder's `widgets/` (`widget_file`), its component, API version, bound
    /// parameters (at most `WIDGET_PARAMS`), data feeds, the page's selection it shares, place and fallback (one control,
    /// label or view, or a list of 1 to `FALLBACKS` of them; required, so a widget never leaves a hole).
    fn widget(&mut self, el: &Value, here: &str, rows: Option<i64>) -> Check {
        let file = self.file;
        let source = string_member(el, "source", file, &format!("{here}/source"))?;
        if !source.ends_with(".slint") || widget_file(std::path::Path::new(""), source).is_none() {
            return Err(problem(file, &format!("{here}/source"), "is not a .slint file under its layout folder's widgets/"));
        }
        let component = string_member(el, "component", file, &format!("{here}/component"))?;
        if component.is_empty() || !component.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(problem(file, &format!("{here}/component"), "is not a component name"));
        }
        let api = whole_member(el, "api", file, here)?;
        if !(1..=i64::from(u32::MAX)).contains(&api) {
            return Err(problem(file, &format!("{here}/api"), "is not a widget API version"));
        }
        if el.member("place").is_none() {
            return Err(missing(file, here, "place"));
        }
        let mut bound = 0usize;
        match el.member("parameters") {
            None => {}
            Some(Value::Array(list)) if list.len() <= WIDGET_PARAMS => {
                bound = list.len();
                for (k, r) in list.iter().enumerate() {
                    let at = format!("{here}/parameters/{k}");
                    resolve(&reference(Some(r), file, &at)?, rows, file, &at, self.ps)?;
                }
            }
            Some(Value::Array(_)) => return Err(problem(file, &format!("{here}/parameters"), &format!("binds more than {WIDGET_PARAMS} parameters"))),
            Some(_) => return Err(problem(file, &format!("{here}/parameters"), "is not an array of parameters")),
        }
        match el.member("data") {
            None => {}
            Some(Value::Array(list)) if list.iter().all(|d| matches!(d, Value::String(_))) => {}
            Some(_) => return Err(problem(file, &format!("{here}/data"), "is not an array of feed names")),
        }
        let mut chosen = None;
        if el.member("selection").is_some() {
            let name = string_member(el, "selection", file, &format!("{here}/selection"))?;
            let Some((_, count)) = self.tables.iter().find(|t| t.0 == name) else {
                return Err(problem(file, &format!("{here}/selection"), &format!("points to no selection or table on the page: \"{name}\"")));
            };
            chosen = Some((name.to_owned(), *count));
        }
        if let Some(knobs) = el.member("knobs") {
            let Some((name, count)) = &chosen else {
                return Err(problem(file, &format!("{here}/knobs"), "needs a \"selection\""));
            };
            let Value::Array(entries) = knobs else { return Err(problem(file, &format!("{here}/knobs"), "is not an array of knob parameters")) };
            if entries.len() > SELECTIONS {
                return Err(problem(file, &format!("{here}/knobs"), &format!("has more than {SELECTIONS} entries")));
            }
            if entries.len() as i64 != *count {
                return Err(problem(file, &format!("{here}/knobs"), &format!("has {} entries; selection \"{name}\" has {count}", entries.len())));
            }
            for (e, entry) in entries.iter().enumerate() {
                let at = format!("{here}/knobs/{e}");
                let Value::Array(list) = entry else { return Err(problem(file, &at, "is not an array of parameter indices")) };
                if list.len() > WIDGET_PARAMS {
                    return Err(problem(file, &at, &format!("names more than {WIDGET_PARAMS} parameters")));
                }
                for (k, v) in list.iter().enumerate() {
                    let ip = format!("{at}/{k}");
                    let Value::Number(text) = v else { return Err(problem(file, &ip, "is not a whole number")) };
                    let d = number(text);
                    let idx = d as i64;
                    if d != idx as f64 {
                        return Err(problem(file, &ip, "is not a whole number"));
                    }
                    if idx < 0 || idx >= bound as i64 {
                        let what = if bound == 0 { "is not a bound parameter index (the widget binds none)".to_owned() } else { format!("is not a bound parameter index (0 to {})", bound - 1) };
                        return Err(problem(file, &ip, &what));
                    }
                }
            }
        }
        let Some(fallback) = el.member("fallback") else { return Err(missing(file, here, "fallback")) };
        let at = format!("{here}/fallback");
        let drawable = |el: &Value| {
            let kind = el.member("element").and_then(as_str).unwrap_or_default();
            CONTROLS.contains(&kind) || ["range", "label", "view"].contains(&kind)
        };
        match fallback {
            Value::Array(list) if list.len() > FALLBACKS => Err(problem(file, &at, &format!("holds more than {FALLBACKS} elements"))),
            Value::Array(list) if !list.is_empty() => match list.iter().position(|el| !drawable(el)) {
                Some(k) => Err(problem(file, &format!("{at}/{k}"), "is not a control, a label or a view")),
                None => self.elements(fallback, &at, rows),
            },
            one if drawable(one) => self.elements(&Value::Array(vec![one.clone()]), &at, rows),
            _ => Err(problem(file, &at, "is not a control, a label or a view")), // an empty list too, in the recorded words
        }
    }

    /// A detail: its table on the page, of at most 64 rows, and its elements for each row.
    fn detail(&mut self, el: &Value, here: &str) -> Check {
        let file = self.file;
        let from = string_member(el, "from", file, &format!("{here}/from"))?;
        let (_, count) =
            *self.tables.iter().find(|t| t.0 == from).ok_or_else(|| problem(file, here, &format!("points to no table on the page: \"{from}\"")))?;
        if count > 64 {
            return Err(problem(file, here, "its table has more than 64 rows"));
        }
        let kids = el.member("elements").filter(|k| matches!(k, Value::Array(_))).ok_or_else(|| missing(file, here, "elements"))?;
        for k in 1..=count {
            self.elements(kids, &format!("{here}/elements"), Some(k))?;
        }
        Ok(())
    }
}

/// Validates one layout file's text against the oscairn.layout schema and a plugin's parameters: the format and
/// version, the screen (a mode the RFC defines, with a minimum size), every element, every rich view name, and every
/// parameter reference (a binding, a table's rows, a detail's bindings and a visibility rule's condition) resolving to
/// one parameter the plugin declares. The first problem, as "<file><path> <problem>", the plugin check's words.
pub fn check(text: &[u8], file: &str, ps: &[Param]) -> Result<(), String> {
    let mut pickers = HashSet::new();
    check_with_pickers(text, file, ps, &mut pickers)
}

/// The same check with picker IDs shared across a plugin's layout files (RFC 0052). The set is
/// updated only when this file is valid, as the C++ `layoutError` overload does.
pub fn check_with_pickers(text: &[u8], file: &str, ps: &[Param], pickers: &mut HashSet<String>) -> Result<(), String> {
    let mut next = pickers.clone();
    let result = checked(text, file, ps, &mut next).map(|_| ());
    if result.is_ok() {
        *pickers = next;
    }
    result
}

/// The first object in `v` (in document order, an object before what it holds) with a key given twice: its path and
/// the key. layout.cpp's `twice` is the same walk.
fn twice(v: &Value, path: String) -> Option<(String, String)> {
    match v {
        Value::Object(members) => {
            let mut seen = HashSet::with_capacity(members.len());
            if let Some((k, _)) = members.iter().find(|(k, _)| !seen.insert(k.as_str())) {
                return Some((path, k.clone()));
            }
            members.iter().find_map(|(k, x)| twice(x, format!("{path}/{k}")))
        }
        Value::Array(items) => items.iter().enumerate().find_map(|(i, x)| twice(x, format!("{path}/{i}"))),
        _ => None,
    }
}

/// Whether a JSON text gives a key twice in any object, and where (`<path> has "<key>" twice`): the widget check reads
/// layouts with another JSON reader, and refuses such a file as the check does.
pub fn key_twice(text: &[u8]) -> Option<String> {
    if json::preflight(text, 40).is_some() {
        return None; // not JSON the check reads: it refuses the file for that
    }
    json::parse(text).and_then(|v| twice(&v, String::new())).map(|(path, key)| format!("{path} has \"{key}\" twice"))
}

/// The document `check` passed, and its grid.
fn checked(text: &[u8], file: &str, ps: &[Param], pickers: &mut HashSet<String>) -> Check<(Value, Grid)> {
    let fail = |path: &str, what: &str| problem(file, path, what);
    if let Some(e) = json::preflight(text, 40) {
        return Err(fail("", &format!("is not valid JSON: {e}")));
    }
    let root = json::parse(text).ok_or_else(|| fail("", "is not valid JSON"))?;
    if !matches!(root, Value::Object(_)) {
        return Err(fail("", "is not a JSON object"));
    }
    // A key given twice is refused: readers that take the first and readers that take the last would see different
    // files (the widget check and the shell, #722).
    if let Some((path, key)) = twice(&root, String::new()) {
        return Err(fail(&path, &format!("has \"{key}\" twice")));
    }
    only_keys(&root, &["format", "version", "screen", "name", "logo", "palette", "tabs", "pages"], file, "")?;
    if let Some(Value::Object(colors)) = root.member("palette") {
        if colors.len() > PALETTE {
            return Err(fail("/palette", &format!("has more than {PALETTE} colors")));
        }
    }
    if string_member(&root, "format", file, "")? != "oscairn.layout" {
        return Err(fail("", "is not an oscairn.layout file (its \"format\" is not \"oscairn.layout\")"));
    }
    // Version 2 (RFC 0051) adds nested pages and the tabs block.
    let two = match root.member("version") {
        Some(Value::Number(n)) if n == "1" => false,
        Some(Value::Number(n)) if n == "2" => true,
        _ => return Err(fail("", "is not oscairn.layout version 1 or 2")),
    };
    // The screen: a mode the RFC defines and a minimum size.
    let Some(screen @ Value::Object(_)) = root.member("screen") else { return Err(fail("/screen", "is missing")) };
    let mut grid = Grid { columns: 12, rows: 8 };
    only_keys(screen, &["mode", "min", "grid"], file, "/screen")?;
    let mode = string_member(screen, "mode", file, "/screen")?;
    if mode != "full" && mode != "compact" {
        return Err(fail("/screen/mode", &format!("is a screen mode the RFC does not define: \"{mode}\"")));
    }
    let Some(min @ Value::Object(_)) = screen.member("min") else { return Err(fail("/screen/min", "is missing")) };
    only_keys(min, &["width", "height"], file, "/screen/min")?;
    if let Some(g) = screen.member("grid") {
        if !matches!(g, Value::Object(_)) {
            return Err(fail("/screen/grid", "is not an object"));
        }
        only_keys(g, &["columns", "rows"], file, "/screen/grid")?;
        grid.columns = whole_member(g, "columns", file, "/screen/grid")?;
        grid.rows = whole_member(g, "rows", file, "/screen/grid")?;
        if !(1..=64).contains(&grid.columns) || !(1..=64).contains(&grid.rows) {
            return Err(fail("/screen/grid", "needs columns and rows from 1 to 64"));
        }
    }
    let w = number_member(min, "width", file, "/screen/min")?;
    let h = number_member(min, "height", file, "/screen/min")?;
    if w < 1. || h < 1. {
        return Err(fail("/screen/min", "needs a width and height of at least one"));
    }
    let mut levels = 0;
    if let Some(tabs) = root.member("tabs") {
        if !two {
            return Err(fail("/tabs", "needs format version 2"));
        }
        levels = tabs_block(tabs, file)?;
    }
    let mut depth = 0;
    pages_of(root.member("pages"), file, "/pages", 1, &mut depth, ps, grid, two, pickers)?;
    if levels > depth {
        return Err(fail("/tabs/levels", &format!("has {levels} levels; the pages have {depth}")));
    }
    Ok((root, grid))
}

/// A list of pages at `level` (1 to 3, docs/layout-file.md "Pages"): one to 16, each a page of elements or, above the
/// third level and in a version 2 file (`nesting`), of pages. `depth` is the deepest level found.
#[allow(clippy::too_many_arguments)]
fn pages_of(pages: Option<&Value>, file: &str, path: &str, level: usize, depth: &mut usize, ps: &[Param], grid: Grid, nesting: bool, pickers: &mut HashSet<String>) -> Check {
    let Some(Value::Array(list)) = pages else { return Err(problem(file, path, "is missing")) };
    if list.is_empty() {
        return Err(problem(file, path, "needs at least one page"));
    }
    if list.len() > MOST_PAGES {
        return Err(problem(file, path, "has more than 16 pages"));
    }
    *depth = (*depth).max(level);
    for (n, page) in list.iter().enumerate() {
        let here = format!("{path}/{n}");
        if !matches!(page, Value::Object(_)) {
            return Err(problem(file, &here, "is not a page object"));
        }
        only_keys(page, &["id", "title", "titleFromModule", "elements", "pages", "knobs"], file, &here)?;
        if !matches!(page.member("titleFromModule"), None | Some(Value::Bool(_))) {
            return Err(problem(file, &format!("{here}/titleFromModule"), "is not true or false"));
        }
        let (kids, elements) = (page.member("pages"), page.member("elements"));
        if kids.is_some() && elements.is_some() {
            return Err(problem(file, &here, "has both \"elements\" and \"pages\""));
        }
        if let Some(knobs) = page.member("knobs") {
            page_knobs(knobs, file, &format!("{here}/knobs"), kids.is_some(), ps, nesting)?;
        }
        if kids.is_some() {
            if !nesting {
                return Err(problem(file, &format!("{here}/pages"), "needs format version 2"));
            }
            if level == LEVELS {
                return Err(problem(file, &format!("{here}/pages"), "is a fourth level of pages (three at most)"));
            }
            pages_of(kids, file, &format!("{here}/pages"), level + 1, depth, ps, grid, nesting, pickers)?;
            continue;
        }
        let Some(elements @ Value::Array(_)) = elements else { return Err(problem(file, &format!("{here}/elements"), "is missing")) };
        let mut walk = Walk { two: nesting, file, ps, tables: vec![], grid, details: HashMap::new(), pickers };
        walk.elements(elements, &format!("{here}/elements"), None)?;
    }
    Ok(())
}

/// A page's `knobs`: what the screen knobs play while it shows, one to 64 (as `controllers.view` takes) parameters.
fn page_knobs(knobs: &Value, file: &str, path: &str, parent: bool, ps: &[Param], two: bool) -> Check {
    if !two {
        return Err(problem(file, path, "needs format version 2"));
    }
    if parent {
        return Err(problem(file, path, "belongs on a page of elements"));
    }
    let Value::Array(list) = knobs else { return Err(problem(file, path, "is not an array")) };
    if list.is_empty() || list.len() > 64 {
        return Err(problem(file, path, "needs 1 to 64 knobs"));
    }
    for (n, knob) in list.iter().enumerate() {
        let here = format!("{path}/{n}");
        if !matches!(knob, Value::Object(_)) {
            return Err(problem(file, &here, "is not an object"));
        }
        only_keys(knob, &["parameter", "label"], file, &here)?;
        let at = format!("{here}/parameter");
        resolve(&reference(knob.member("parameter"), file, &at)?, None, file, &at, ps)?;
        if knob.member("label").is_some() {
            string_member(knob, "label", file, &here)?;
        }
    }
    Ok(())
}

/// The `tabs` block: at most three levels, each with an optional placement of the five; its level count.
fn tabs_block(tabs: &Value, file: &str) -> Check<usize> {
    if !matches!(tabs, Value::Object(_)) {
        return Err(problem(file, "/tabs", "is not an object"));
    }
    only_keys(tabs, &["levels"], file, "/tabs")?;
    let Some(levels) = tabs.member("levels") else { return Ok(0) };
    let Value::Array(levels) = levels else { return Err(problem(file, "/tabs/levels", "is not an array")) };
    for (n, l) in levels.iter().enumerate() {
        let here = format!("/tabs/levels/{n}");
        if !matches!(l, Value::Object(_)) {
            return Err(problem(file, &here, "is not an object"));
        }
        only_keys(l, &["placement"], file, &here)?;
        if l.member("placement").is_none() {
            continue;
        }
        let place = string_member(l, "placement", file, &here)?;
        if !PLACES.iter().any(|p| p.0 == place) {
            return Err(problem(file, &format!("{here}/placement"), &format!("is not top, bottom, left, right or host: \"{place}\"")));
        }
    }
    if levels.len() > LEVELS {
        return Err(problem(file, "/tabs/levels", "has more than three levels"));
    }
    Ok(levels.len())
}

// ---- what the UI draws: ui/src/plugin_layout.rs's parse, over a file the check passed

/// A layout file read against the editor's parameters: what `check` refuses, with its words, else what the screen
/// draws (`file` names it in the words). A page whose controls are all of hidden parameters is not in it, so it may have
/// none.
pub fn read(text: &[u8], file: &str, ps: &[Param]) -> Result<Layout, String> {
    let mut pickers = HashSet::new();
    let (doc, grid) = checked(text, file, ps, &mut pickers)?;
    let mut drawn = Drawn { ps, count: 0, file, selections: vec![], pickers: vec![], keyboards: 0, jacks: vec![] };
    let screen = doc.member("screen");
    let min = screen.and_then(|s| s.member("min"));
    let size = |k: &str| min.and_then(|m| m.member(k)).and_then(as_number).unwrap_or(0.) as f32;
    let mode = screen.and_then(|s| s.member("mode")).and_then(as_str).unwrap_or_default().to_owned();
    let mut pages = Vec::new();
    if let Some(Value::Array(list)) = doc.member("pages") {
        for page in list {
            pages.extend(drawn.page(page, grid)?);
        }
    }
    let mut places = [-1; LEVELS];
    if let Some(Value::Array(levels)) = doc.member("tabs").and_then(|t| t.member("levels")) {
        for (to, l) in places.iter_mut().zip(levels) {
            let name = l.member("placement").and_then(as_str).unwrap_or("host");
            *to = PLACES.iter().find(|p| p.0 == name).map_or(-1, |p| p.1);
        }
    }
    // A picker's item was numbered among the pickers alone: its focus stop goes after every selection.
    let own = ps.len() + drawn.selections.len();
    for item in pages.iter_mut().flat_map(|p| p.items.iter_mut()).filter(|i| i.widget == "picker") {
        item.param += own;
    }
    for item in pages.iter_mut().flat_map(|p| p.items.iter_mut()).filter(|i| i.widget == "keyboard") {
        item.param += own + drawn.pickers.len();
    }
    let cells = |n: i64| u32::try_from(n).unwrap_or(0);
    let palette = match doc.member("palette") {
        Some(Value::Object(colors)) => colors.iter().filter_map(|(name, c)| Some((name.to_string(), as_str(c)?.to_owned()))).collect(),
        _ => vec![],
    };
    Ok(Layout { mode, min: (size("width"), size("height")), grid: (cells(grid.columns), cells(grid.rows)), pages, places, selections: drawn.selections, pickers: drawn.pickers, palette, keyboards: drawn.keyboards, jacks: drawn.jacks })
}

fn as_str(v: &Value) -> Option<&str> {
    match v {
        Value::String(s) => Some(s),
        _ => None,
    }
}
fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => Some(number(n)),
        _ => None,
    }
}
fn text_of<'a>(e: &'a Value, key: &str) -> Option<&'a str> {
    e.member(key).and_then(as_str)
}
/// An element's own `label`, when it is not empty.
fn label_of(e: &Value) -> Option<String> {
    text_of(e, "label").filter(|l| !l.is_empty()).map(String::from)
}

fn widget(kind: &str) -> &'static str {
    match kind {
        "knob" => "knob",
        "slider" => "slider",
        "drawbar" => "drawbar",
        "patch-jack" => "patch-jack",
        "switch" => "switch",
        "stepper" => "stepper",
        "range" => "range",
        "button" => "button",
        _ => "list",
    }
}

type Rules = (Option<(usize, f64)>, Option<(String, Vec<u64>)>);

/// Building the drawn pages; the check has passed, so every reference resolves and every number is whole.
struct Drawn<'a> {
    ps: &'a [Param],
    count: usize,
    file: &'a str,
    selections: Vec<Selection>,
    pickers: Vec<Picker>,
    keyboards: usize,
    jacks: Vec<Jack>,
}

impl Drawn<'_> {
    fn push(&mut self, items: &mut Vec<Item>, item: Item) -> Check {
        self.count += 1;
        if self.count > MAX_ITEMS {
            return Err(problem(self.file, "", &format!("draws more than {MAX_ITEMS} controls")));
        }
        items.push(item);
        Ok(())
    }

    /// The parameter a checked reference names for `row`.
    fn param(&self, r: Option<&Value>, row: Option<i64>) -> Check<usize> {
        resolve(&reference(r, "", "")?, row, "", "", self.ps)
    }

    /// An element's `visible` rule: by a parameter's value, or by the selected row of a table of the page.
    fn rules(&self, e: &Value) -> Check<Rules> {
        let Some(v) = e.member("visible") else { return Ok((None, None)) };
        if let Some(t) = text_of(v, "table") {
            let rows = match v.member("rows") {
                Some(Value::Array(rows)) => rows.iter().filter_map(as_number).map(|r| r as u64).collect(),
                _ => vec![],
            };
            return Ok((None, Some((t.to_owned(), rows))));
        }
        let value = v.member("value").and_then(as_number).unwrap_or(0.);
        Ok((Some((self.param(v.member("parameter"), None)?, value)), None))
    }

    /// A first-level page: its elements, or its nested pages as its tabs (the second level's names its groups where a
    /// third level is under it). None: every control on it is hidden.
    fn page(&mut self, page: &Value, grid: Grid) -> Check<Option<LayoutPage>> {
        let mut out = LayoutPage { title: String::new(), labels: vec![], items: vec![], tabs: vec![], groups: vec![], widgets: vec![], knobs: vec![], leds: vec![] };
        let Some(second) = nested(page) else {
            let shown = self.leaf(page, None, &mut out, grid)?;
            out.title = self.title(page, &out, 0);
            return Ok(shown.then_some(out));
        };
        let mut third = false;
        for entry in second {
            let start = out.tabs.len();
            match nested(entry) {
                None => {
                    if self.leaf(entry, Some(start), &mut out, grid)? {
                        out.tabs.push(self.title(entry, &out, start));
                    }
                }
                Some(list) => {
                    for p in list {
                        let tab = out.tabs.len();
                        if self.leaf(p, Some(tab), &mut out, grid)? {
                            out.tabs.push(self.title(p, &out, tab));
                        }
                    }
                    third |= out.tabs.len() > start;
                }
            }
            if out.tabs.len() > start {
                out.groups.push((self.title(entry, &out, start), start..out.tabs.len()));
            }
        }
        if out.tabs.is_empty() {
            return Ok(None);
        }
        if !third {
            out.groups.clear(); // no third level under this page: the tabs are the second
        }
        out.title = self.title(page, &out, 0);
        Ok(Some(out))
    }

    /// A page's title, its nested pages those of `out` from `tab` on: its `title`, or with `titleFromModule` the last part of
    /// the module path of its first parameter that is not hidden, where that has one.
    fn title(&self, page: &Value, out: &LayoutPage, tab: usize) -> String {
        let given = text_of(page, "title").unwrap_or_default();
        if !matches!(page.member("titleFromModule"), Some(Value::Bool(true))) {
            return given.to_owned();
        }
        let on = |t: Option<usize>| t.is_none_or(|t| t >= tab);
        // The host's own items are numbered apart from the parameters until `read` ends; a widget comes before its fallback.
        let widgets = out.widgets.iter().filter(|w| on(w.tab)).flat_map(|w| w.params.iter().map(|&p| (w.items.start, p)));
        let items = out.items.iter().enumerate().filter(|(_, i)| on(i.tab) && i.widget != "picker" && i.widget != "keyboard").map(|(k, i)| (k, i.param));
        let first = widgets.chain(items).filter_map(|(k, p)| Some((k, self.ps.get(p).filter(|p| !p.hidden)?))).min_by_key(|(k, _)| *k);
        first.and_then(|(_, p)| p.module.rsplit('/').find(|part| !part.is_empty())).unwrap_or(given).to_owned()
    }

    /// Whether these items and widgets of one page are controls of hidden parameters and nothing else. The host's own
    /// selections and keyboards, and a light, only serve the others; an item picker is a control, and so is a widget that
    /// binds nothing.
    fn all_hidden(&self, items: &[Item], widgets: &[Widget]) -> bool {
        let hidden = |i: usize| self.ps.get(i).is_some_and(|p| p.hidden);
        let mut controls = items.iter().filter(|i| i.widget != "keyboard" && (i.widget == "picker" || i.param < self.ps.len())).peekable();
        (controls.peek().is_some() || !widgets.is_empty())
            && controls.all(|i| i.widget != "picker" && hidden(i.param))
            && widgets.iter().all(|w| !w.params.is_empty() && w.params.iter().all(|&i| hidden(i)))
    }

    /// A page of elements drawn into `out`, its items and placed headings on its nested page `tab`; false, and `out` as it
    /// was, when all its controls are hidden.
    fn leaf(&mut self, page: &Value, tab: Option<usize>, out: &mut LayoutPage, grid: Grid) -> Check<bool> {
        let (widgets, leds, page_knobs, selections, keyboards) = (out.widgets.len(), out.leds.len(), out.knobs.len(), self.selections.len(), self.keyboards);
        if let Some(Value::Array(knobs)) = page.member("knobs") {
            for k in knobs {
                out.knobs.push(Knob { param: self.param(k.member("parameter"), None)?, label: label_of(k), tab });
            }
        }
        let (items, labels) = (out.items.len(), out.labels.len());
        let given = match page.member("elements") {
            Some(Value::Array(e)) => e.as_slice(),
            _ => &[],
        };
        // A widget is followed by its fallback's elements, marked as such (`Widget::items`): a single one at the widget's
        // place unless it has its own, a list's each at its own (at one place they would cover each other).
        let mut elements: Vec<(Value, bool)> = Vec::with_capacity(given.len());
        for e in given {
            elements.push((e.clone(), false));
            if text_of(e, "element") != Some("widget") {
                continue;
            }
            if let Some(Value::Array(list)) = e.member("fallback") {
                elements.extend(list.iter().map(|f| (f.clone(), true)));
                continue;
            }
            let mut fallback = e.member("fallback").cloned().unwrap_or(Value::Null);
            if let (Value::Object(members), Some(at)) = (&mut fallback, e.member("place")) {
                if !members.iter().any(|(k, _)| k == "place") {
                    members.push(("place".into(), at.clone()));
                }
            }
            elements.push((fallback, true));
        }
        // The page's tables and selections wherever they are on it, as the check reads them: id, rows, name.
        let tables: Vec<(String, i64, String)> = elements
            .iter()
            .map(|(e, _)| e)
            .filter(|e| matches!(text_of(e, "element"), Some("table" | "selection")))
            .filter_map(|e| {
                Some((
                    text_of(e, "id")?.to_owned(),
                    strtoll(as_number_text(e.member("rows").or(e.member("count"))?)?).0,
                    text_of(e, "label").or(text_of(e, "id")).unwrap_or_default().to_owned(),
                ))
            })
            .collect();
        let mut heading = String::new();
        // The widget whose fallback comes next, and the page's heading there: a heading in the fallback ends with it.
        let mut fallback_of: Option<(usize, String)> = None;
        for (e, in_fallback) in &elements {
            if let Some((w, before)) = fallback_of.take_if(|_| !in_fallback) {
                close(out, w);
                heading = before;
            }
            let (visible, rows) = self.rules(e)?;
            let kind = text_of(e, "element").unwrap_or_default();
            let at = place(e.member("place"), "", "", grid)?;
            match kind {
                _ if CONTROLS.contains(&kind) => {
                    let param = self.param(e.member("parameter"), None)?;
                    if kind == "patch-jack" {
                        self.jacks.push(Jack { param, groups: jack_groups(e, "", "")?, dead: jack_dead(e, "", "")? });
                    }
                    let (text, icon) = if kind == "button" { (text_of(e, "label").map(String::from), icon(e)) } else { (None, 0) };
                    let item = Item {
                        heading: heading.clone(),
                        param,
                        high: None,
                        widget: widget(kind),
                        visible,
                        rows,
                        table: None,
                        detail: None,
                        label: label_of(e),
                        place: at,
                        text,
                        icon,
                        learn: false,
                        style: style_of(kind, e),
                        tab: None,
                    };
                    self.push(&mut out.items, item)?;
                }
                "range" => {
                    let (param, high) = (self.param(e.member("parameter"), None)?, self.param(e.member("high"), None)?);
                    let item = Item {
                        heading: heading.clone(),
                        param,
                        high: Some(high),
                        widget: "range",
                        visible,
                        rows,
                        table: None,
                        detail: None,
                        label: label_of(e),
                        place: at,
                        text: None,
                        icon: 0,
                        learn: matches!(e.member("learn"), Some(Value::Bool(true))),
                        style: None,
                        tab: None,
                    };
                    self.push(&mut out.items, item)?;
                }
                "label" => {
                    let text = text_of(e, "text").or(text_of(e, "label")).unwrap_or_default().to_owned();
                    match at {
                        Some(at) => out.labels.push((text, at, None)),
                        None => heading = text,
                    }
                }
                "led" => {
                    let Some(place) = at else { continue }; // the check requires it
                    out.leds.push(Led { label: label_of(e).unwrap_or_default(), feed: text_of(e, "feed").unwrap_or_default().to_owned(), place, visible, rows, tab });
                }
                "table" => {
                    let id = text_of(e, "id").unwrap_or_default().to_owned();
                    let name = text_of(e, "label").or(text_of(e, "id")).unwrap_or_default();
                    let columns = match e.member("columns") {
                        Some(Value::Array(c)) => c.as_slice(),
                        _ => &[],
                    };
                    // No columns, no controls, however many rows.
                    let count = if columns.is_empty() { 0 } else { e.member("rows").and_then(as_number).unwrap_or(0.) as i64 };
                    for row in 1..=count {
                        for c in columns {
                            let param = self.param(c.member("parameter"), Some(row))?;
                            let item = Item {
                                heading: format!("{name} {row}"),
                                param,
                                high: None,
                                widget: "",
                                visible,
                                rows: rows.clone(),
                                table: Some((id.clone(), row as u64)),
                                detail: None,
                                label: None,
                                place: None,
                                text: None,
                                icon: 0,
                                learn: false,
                                style: None,
                                tab: None,
                            };
                            self.push(&mut out.items, item)?;
                        }
                    }
                }
                "selection" => {
                    let id = text_of(e, "id").unwrap_or_default().to_owned();
                    let count = e.member("count").and_then(as_number).unwrap_or(1.) as u64;
                    let name = label_of(e).unwrap_or_else(|| id.clone());
                    let item = Item {
                        heading: heading.clone(),
                        param: self.ps.len() + self.selections.len(),
                        high: None,
                        widget: "buttons",
                        visible,
                        rows,
                        table: None,
                        detail: None,
                        label: Some(name.clone()),
                        place: at,
                        text: None,
                        icon: 0,
                        learn: false,
                        style: None,
                        tab: None,
                    };
                    self.push(&mut out.items, item)?;
                    self.selections.push(Selection { id, count, name });
                }
                "keyboard" => {
                    let item = Item {
                        heading: heading.clone(),
                        param: self.keyboards, // numbered after the pickers once all are read (`read`)
                        high: None,
                        widget: "keyboard",
                        visible,
                        rows,
                        table: None,
                        detail: None,
                        label: label_of(e),
                        place: at,
                        text: None,
                        icon: 0,
                        learn: false,
                        style: None,
                        tab: None,
                    };
                    self.push(&mut out.items, item)?;
                    self.keyboards += 1;
                }
                "item-picker" => {
                    let id = text_of(e, "id").unwrap_or_default().to_owned();
                    let label = label_of(e).unwrap_or_else(|| id.clone());
                    let filter = e.member("filter").and_then(|f| Some((text_of(f, "field")?.to_owned(), u32::try_from(f.member("param").and_then(as_number)? as i64).ok()?)));
                    let item = Item {
                        heading: heading.clone(),
                        param: self.pickers.len(), // numbered after the selections once all are read (`read`)
                        high: None,
                        widget: "picker",
                        visible,
                        rows,
                        table: None,
                        detail: None,
                        label: Some(label.clone()),
                        place: at,
                        text: None,
                        icon: 0,
                        learn: false,
                        style: None,
                        tab: None,
                    };
                    self.push(&mut out.items, item)?;
                    self.pickers.push(Picker {
                        id,
                        item_type: text_of(e, "type").unwrap_or_default().to_owned(),
                        label,
                        none: text_of(e, "none").unwrap_or("Oscairn").to_owned(),
                        max_version: e.member("maxVersion").and_then(as_number).map_or(0, |n| n as u32),
                        filter,
                    });
                }
                "detail" => {
                    let from = text_of(e, "from").unwrap_or_default();
                    let Some((_, count, name)) = tables.iter().find(|t| t.0 == from) else { continue };
                    let kids = match e.member("elements") {
                        Some(Value::Array(k)) => k.as_slice(),
                        _ => &[],
                    };
                    for row in 1..=*count {
                        let title = text_of(e, "label").map_or_else(|| format!("{name} {row} detail"), String::from);
                        for c in kids {
                            let kind = text_of(c, "element").unwrap_or_default();
                            // The detail's own rules apply to what it holds, unless the control has its own.
                            let (cv, cr) = self.rules(c)?;
                            let (param, high) = match kind {
                                "range" => (self.param(c.member("parameter"), Some(row))?, Some(self.param(c.member("high"), Some(row))?)),
                                "knob" | "slider" | "drawbar" | "switch" | "list" | "patch-jack" | "stepper" => (self.param(c.member("parameter"), Some(row))?, None),
                                _ => continue, // shortcut: a detail's other elements are not drawn yet
                            };
                            if kind == "patch-jack" {
                                self.jacks.push(Jack { param, groups: jack_groups(c, "", "")?, dead: jack_dead(c, "", "")? });
                            }
                            let item = Item {
                                heading: title.clone(),
                                param,
                                high,
                                widget: widget(kind),
                                visible: cv.or(visible),
                                rows: cr.or_else(|| rows.clone()),
                                table: None,
                                detail: Some((from.to_owned(), row as u64)),
                                label: label_of(c),
                                place: None,
                                text: None,
                                icon: 0,
                                learn: false,
                                style: style_of(kind, c),
                                tab: None,
                            };
                            self.push(&mut out.items, item)?;
                        }
                    }
                }
                "view" => {
                    let ps = self.ps;
                    let name = text_of(e, "name").unwrap_or_default();
                    let family: Vec<usize> = match name {
                        "fm" => (0..ps.len()).filter(|&i| ps.get(i).is_some_and(|p| p.view != 0 && !is_map_field(&p.field))).collect(),
                        "envelope" | "adsr" => (0..ps.len()).filter(|&i| ps.get(i).is_some_and(|p| p.view != 0 && is_envelope(&p.field))).collect(),
                        "keymap" => (0..ps.len()).filter(|&i| ps.get(i).is_some_and(|p| p.view != 0 && is_map_field(&p.field))).collect(),
                        _ => continue, // shortcut: `waveform` is not drawn yet
                    };
                    let title = text_of(e, "label").unwrap_or_default();
                    let items_start = out.items.len();
                    let labels_start = out.labels.len();
                    for param in &family {
                        let item = Item {
                            heading: title.to_owned(),
                            param: *param,
                            high: None,
                            widget: "",
                            visible,
                            rows: rows.clone(),
                            table: None,
                            detail: None,
                            label: None,
                            place: None,
                            text: None,
                            icon: 0,
                            learn: false,
                            style: None,
                            tab: None,
                        };
                        self.push(&mut out.items, item)?;
                    }
                    // A vocabulary view with a place: the host's own widget, its parameters as the fallback.
                    // Resolve exactly [attack, decay, sustain, release] by field; if any is missing or ambiguous, plain items only.
                    if name == "adsr" {
                        if let Some(at) = at {
                            let find = |field: &str| family.iter().filter(|&&i| ps.get(i).is_some_and(|p| p.field == field)).copied().collect::<Vec<_>>();
                            let (a, d, s, r) = (find("attack"), find("decay"), find("sustain"), find("release"));
                            if let ([a], [d], [s], [r]) = (a.as_slice(), d.as_slice(), s.as_slice(), r.as_slice()) {
                                out.widgets.push(Widget {
                                    source: format!("{VOCABULARY_PREFIX}adsr"),
                                    component: "Adsr".to_owned(),
                                    api: 1,
                                    params: vec![*a, *d, *s, *r],
                                    knobs: vec![],
                                    selection: None,
                                    data: vec![],
                                    place: at,
                                    items: items_start..out.items.len(),
                                    labels: labels_start..out.labels.len(),
                                    tab: None,
                                });
                            }
                        }
                    }
                }
                "widget" => {
                    let params = match e.member("parameters") {
                        Some(Value::Array(list)) => list.iter().map(|r| self.param(Some(r), None)).collect::<Check<Vec<_>>>()?,
                        _ => vec![],
                    };
                    let knobs = match e.member("knobs") {
                        Some(Value::Array(entries)) => entries
                            .iter()
                            .filter_map(|entry| match entry {
                                Value::Array(list) => Some(list.iter().filter_map(|v| match v {
                                    Value::Number(text) => usize::try_from(number(text) as i64).ok().and_then(|k| params.get(k).copied()),
                                    _ => None,
                                }).collect()),
                                _ => None,
                            })
                            .collect(),
                        _ => vec![],
                    };
                    let data = match e.member("data") {
                        Some(Value::Array(list)) => list.iter().filter_map(as_str).map(String::from).collect(),
                        _ => vec![],
                    };
                    let Some(at) = at else { continue }; // the check requires it
                    out.widgets.push(Widget {
                        source: text_of(e, "source").unwrap_or_default().to_owned(),
                        component: text_of(e, "component").unwrap_or_default().to_owned(),
                        api: e.member("api").and_then(as_number).unwrap_or(0.) as u32,
                        params,
                        knobs,
                        selection: text_of(e, "selection").map(String::from),
                        data,
                        place: at,
                        items: out.items.len()..out.items.len(),
                        labels: out.labels.len()..out.labels.len(),
                        tab,
                    });
                    fallback_of = Some((out.widgets.len() - 1, heading.clone()));
                }
                _ => {} // an image: not drawn yet
            }
        }
        if let Some((w, _)) = fallback_of {
            close(out, w);
        }
        if self.all_hidden(out.items.get(items..).unwrap_or_default(), out.widgets.get(widgets..).unwrap_or_default()) {
            out.items.truncate(items);
            out.labels.truncate(labels);
            out.widgets.truncate(widgets);
            out.leds.truncate(leds);
            out.knobs.truncate(page_knobs);
            self.selections.truncate(selections);
            self.keyboards = keyboards;
            return Ok(false);
        }
        out.items.iter_mut().skip(items).for_each(|i| i.tab = tab);
        out.labels.iter_mut().skip(labels).for_each(|l| l.2 = tab);
        Ok(true)
    }
}

/// Widget `w`'s fallback ends here: its items and headings are those made since the widget.
fn close(out: &mut LayoutPage, w: usize) {
    let (items, labels) = (out.items.len(), out.labels.len());
    if let Some(widget) = out.widgets.get_mut(w) {
        widget.items.end = items;
        widget.labels.end = labels;
    }
}

/// A checked page's nested pages, if it has them.
fn nested(p: &Value) -> Option<&[Value]> {
    match p.member("pages") {
        Some(Value::Array(list)) => Some(list.as_slice()),
        _ => None,
    }
}

fn as_number_text(v: &Value) -> Option<&str> {
    match v {
        Value::Number(n) => Some(n),
        _ => None,
    }
}

/// A `button`'s `icon`: none, or its place in `ICONS` from 1.
fn icon(e: &Value) -> i32 {
    text_of(e, "icon").and_then(|n| ICONS.iter().position(|i| *i == n)).map_or(0, |k| k as i32 + 1)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn strtoll_reads_as_the_c_library_does() {
        assert_eq!(strtoll(""), (0, 0));
        assert_eq!(strtoll(" +7"), (7, 3));
        assert_eq!(strtoll("-0"), (0, 2));
        assert_eq!(strtoll("12x"), (12, 2));
        assert_eq!(strtoll("99999999999999999999"), (i64::MAX, 20));
        assert_eq!(strtoll("-99999999999999999999"), (i64::MIN, 21));
        assert_eq!(strtoll(" -"), (0, 0));
    }

    #[test]
    fn fields_are_control_hs_names() {
        for f in ["level0", "level8", "time1", "time8", "rate1", "rate8", "attack", "fixed", "velocityCurve"] {
            assert!(is_field(f), "{f}");
        }
        for f in ["level9", "time0", "rate9", "level", "level10", "Attack", ""] {
            assert!(!is_field(f), "{f}");
        }
    }

    fn envelope_params() -> Vec<Param> {
        ["attack", "decay", "sustain", "release"]
            .iter()
            .enumerate()
            .map(|(k, &f)| Param { id: 10 + k as u32, name: f.into(), module: "Env".into(), field: f.into(), index: 0, view: 1, ..Param::default() })
            .collect()
    }

    #[test]
    fn adsr_view_accepted_and_creates_a_vocabulary_widget() {
        let ps = envelope_params();
        let layout = r#"{"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":100,"height":50}},
            "pages":[{"id":"e","elements":[{"element":"view","name":"adsr","place":{"x":0,"y":0,"w":4,"h":2}}]}]}"#;
        assert_eq!(check(layout.as_bytes(), "t.json", &ps), Ok(()));
        let l = read(layout.as_bytes(), "t.json", &ps).unwrap();
        assert_eq!(l.pages[0].items.len(), 4, "the four envelope parameters as fallback items");
        assert_eq!(l.pages[0].widgets.len(), 1, "one vocabulary widget");
        let w = &l.pages[0].widgets[0];
        assert_eq!(w.source, format!("{VOCABULARY_PREFIX}adsr"));
        assert_eq!(w.component, "Adsr");
        assert_eq!(w.api, 1);
        assert_eq!(w.params.len(), 4, "the four envelope parameters bound");
    }

    #[test]
    fn adsr_view_without_place_creates_items_only() {
        let ps = envelope_params();
        let layout = r#"{"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":100,"height":50}},
            "pages":[{"id":"e","elements":[{"element":"view","name":"adsr"}]}]}"#;
        assert_eq!(check(layout.as_bytes(), "t.json", &ps), Ok(()));
        let l = read(layout.as_bytes(), "t.json", &ps).unwrap();
        assert_eq!(l.pages[0].items.len(), 4, "the four envelope parameters as items");
        assert_eq!(l.pages[0].widgets.len(), 0, "no widget without a place");
    }

    #[test]
    fn adsr_view_with_no_envelope_params_creates_nothing() {
        let ps = vec![Param { id: 1, name: "Master".into(), module: "Master".into(), ..Param::default() }];
        let layout = r#"{"format":"oscairn.layout","version":1,"screen":{"mode":"full","min":{"width":100,"height":50}},
            "pages":[{"id":"e","elements":[{"element":"view","name":"adsr"},{"element":"knob","parameter":{"id":1}}]}]}"#;
        assert_eq!(check(layout.as_bytes(), "t.json", &ps), Ok(()));
        let l = read(layout.as_bytes(), "t.json", &ps).unwrap();
        assert_eq!(l.pages[0].items.len(), 1, "only the knob");
        assert_eq!(l.pages[0].widgets.len(), 0);
    }

    #[test]
    fn adsr_view_reordered_params_binds_in_adsr_order() {
        let ps: Vec<Param> = ["release", "sustain", "decay", "attack"]
            .iter()
            .enumerate()
            .map(|(k, &f)| Param { id: 10 + k as u32, name: f.into(), module: "Env".into(), field: f.into(), index: 0, view: 1, ..Param::default() })
            .collect();
        let layout = r#"{"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":100,"height":50}},
            "pages":[{"id":"e","elements":[{"element":"view","name":"adsr","place":{"x":0,"y":0,"w":4,"h":2}}]}]}"#;
        let l = read(layout.as_bytes(), "t.json", &ps).unwrap();
        assert_eq!(l.pages[0].widgets.len(), 1, "one widget");
        let w = &l.pages[0].widgets[0];
        assert_eq!(ps[w.params[0]].field, "attack");
        assert_eq!(ps[w.params[1]].field, "decay");
        assert_eq!(ps[w.params[2]].field, "sustain");
        assert_eq!(ps[w.params[3]].field, "release");
    }

    #[test]
    fn adsr_view_with_extra_hold_delay_binds_only_adsr() {
        let mut ps = envelope_params();
        ps.push(Param { id: 20, name: "hold".into(), module: "Env".into(), field: "hold".into(), index: 0, view: 1, ..Param::default() });
        ps.push(Param { id: 21, name: "delay".into(), module: "Env".into(), field: "delay".into(), index: 0, view: 1, ..Param::default() });
        let layout = r#"{"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":100,"height":50}},
            "pages":[{"id":"e","elements":[{"element":"view","name":"adsr","place":{"x":0,"y":0,"w":4,"h":2}}]}]}"#;
        let l = read(layout.as_bytes(), "t.json", &ps).unwrap();
        assert_eq!(l.pages[0].items.len(), 6, "all six envelope params as fallback items");
        assert_eq!(l.pages[0].widgets.len(), 1, "one widget");
        assert_eq!(l.pages[0].widgets[0].params.len(), 4, "only the four ADSR fields bound");
    }

    #[test]
    fn adsr_view_ar_only_creates_items_no_widget() {
        let ps: Vec<Param> = ["attack", "release"]
            .iter()
            .enumerate()
            .map(|(k, &f)| Param { id: 10 + k as u32, name: f.into(), module: "Env".into(), field: f.into(), index: 0, view: 1, ..Param::default() })
            .collect();
        let layout = r#"{"format":"oscairn.layout","version":2,"screen":{"mode":"full","min":{"width":100,"height":50}},
            "pages":[{"id":"e","elements":[{"element":"view","name":"adsr","place":{"x":0,"y":0,"w":4,"h":2}}]}]}"#;
        let l = read(layout.as_bytes(), "t.json", &ps).unwrap();
        assert_eq!(l.pages[0].items.len(), 2, "attack and release as items");
        assert_eq!(l.pages[0].widgets.len(), 0, "no widget without all four ADSR fields");
    }
}

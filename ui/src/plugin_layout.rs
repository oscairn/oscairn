// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin's layout files (RFC 0048 "Layout files: a plugin's screen as data", docs/layout-file.md), read into the
//! pages and tabs model the parameter pages already draw (src/tabs.rs): each layout page a page, its controls tiles of
//! the shared grid, so the tab style, the scroll bar, the cursor, the dial and the screen knobs are the generated
//! editor's own. A file that does not read, or names a parameter the plugin does not have, is left out: the screen
//! mode it was for gets the generated editor.
//!
//! Drawn: pages; `label` (a heading over the controls after it); `knob`, `slider`, `drawbar`, `switch`, `list` (the
//! tile's control); `table` (a heading per row, its columns' parameters under it); a `visible` rule on a parameter's value.
//! `place` puts a control at its cells of the screen grid (a table is flowed: its `place` is not used); an element's
//! own `label` names its tile. A `label` with a `place` is a heading at its cells. `button` (a two-valued parameter as
//! one button: its `label` or its value's text, an `icon`, lit while on).
//! `detail` (a heading of the selected row of its table, its controls bound to that row: the shown row follows the
//! table's selected row, which the cursor sets), a `visible` rule by a table's selected row, and `view` (the
//! parameters of a rich view the generated editor draws: `fm`, `envelope`, `keymap`).
//! shortcut: `waveform`, `image`, `logo` and `palette` are not drawn yet; #430 lists them.

use crate::grid::{self, Param};
use crate::views;
use crate::tabs::{Model, Page, Placed};
use serde_json::Value;

/// One layout file read against a plugin's parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// `full` or `compact`.
    pub mode: String,
    pub min: (f32, f32),
    /// The cells `place` counts in: columns and rows (12 by 8 when the file gives none).
    pub grid: (u32, u32),
    pub pages: Vec<LayoutPage>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutPage {
    pub title: String,
    /// The headings placed at their cells (`label` elements with a `place`).
    pub labels: Vec<(String, Place)>,
    /// In order: the heading it sits under, the parameter (an index into the editor's), the control the element
    /// names ("" for a table's column: the host's choice), and its visibility rule (a parameter and the value it
    /// must have).
    pub items: Vec<Item>,
}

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
}

/// The icons a `button` may name (docs/layout-file.md), in the order the widgets draw them from 1.
pub const ICONS: [&str; 2] = ["power", "edit"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// The layout files beside a plugin's build: `Layouts/*.json` in the build folder, or in the folder holding a build
/// file (docs/layout-file.md "Where the files live"), by name. None readable: none.
pub fn files(build: &str) -> Vec<String> {
    let build = std::path::Path::new(build);
    let folder = if build.is_dir() { build.to_path_buf() } else { build.parent().map(|p| p.to_path_buf()).unwrap_or_default() }.join("Layouts");
    let Ok(read) = std::fs::read_dir(folder) else { return vec![] };
    let mut paths: Vec<_> = read.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    paths.sort();
    // Bounded before reading (#645): regular files of at most 1 MiB, the first 64 by name.
    paths.iter().filter(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() <= 1 << 20)).take(64).filter_map(|p| std::fs::read_to_string(p).ok()).collect()
}

/// The layout a screen of `width` by `height` shows: the first mode whose `min` fits, full before compact (RFC 0048
/// "The pick"); None (the generated editor) when none fits.
pub fn pick(layouts: &[Layout], width: f32, height: f32) -> Option<usize> {
    ["full", "compact"].iter().find_map(|mode| layouts.iter().position(|l| l.mode == *mode && l.min.0 <= width && l.min.1 <= height))
}

/// A layout file read against the editor's parameters, or why it cannot be drawn.
pub fn parse(text: &str, params: &[Param]) -> Result<Layout, String> {
    let doc: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    if doc["format"] != "oscairn.layout" || doc["version"] != 1 {
        return Err("not an oscairn.layout version 1 file".into());
    }
    let mode = doc["screen"]["mode"].as_str().filter(|m| ["full", "compact"].contains(m)).ok_or("screen.mode is not full or compact")?;
    let min = &doc["screen"]["min"];
    let (w, h) = (min["width"].as_f64().unwrap_or(0.), min["height"].as_f64().unwrap_or(0.));
    if w < 1. || h < 1. {
        return Err("screen.min is missing or below one".into());
    }
    let cells = |k: &str, d: u32| match &doc["screen"]["grid"][k] {
        Value::Null => Ok(d),
        v => v.as_u64().filter(|n| (1..=64).contains(n)).map(|n| n as u32).ok_or(format!("screen.grid.{k} is not from 1 to 64")),
    };
    let grid = (cells("columns", 12)?, cells("rows", 8)?);
    let mut pages = Vec::new();
    for page in doc["pages"].as_array().filter(|p| !p.is_empty()).ok_or("no pages")? {
        let mut out = LayoutPage { title: page["title"].as_str().unwrap_or_default().to_string(), labels: vec![], items: vec![] };
        let mut heading = String::new();
        let mut tables: Vec<(String, u64, String)> = vec![]; // the page's tables so far: id, rows, name
        for e in page["elements"].as_array().filter(|e| !e.is_empty()).ok_or("a page has no elements")? {
            let (visible, rows) = rules(e, &tables, params)?;
            match e["element"].as_str().unwrap_or_default() {
                kind @ ("knob" | "slider" | "drawbar" | "switch" | "list" | "stepper" | "button") => {
                    let label = e["label"].as_str().filter(|l| !l.is_empty()).map(String::from);
                    let param = resolve(&e["parameter"], None, params)?;
                    if kind == "stepper" && !params[param].stepped {
                        return Err("a stepper needs a whole-number parameter".into());
                    }
                    if kind == "button" && !params[param].stepped {
                        return Err("a button needs a whole-number parameter".into());
                    }
                    let (text, icon) = if kind == "button" { (e["label"].as_str().map(String::from), icon(&e["icon"])?) } else { (None, 0) };
                    out.items.push(Item { heading: heading.clone(), param, high: None, widget: widget(kind), visible, rows, table: None, detail: None, label, place: place(&e["place"], grid)?, text, icon });
                }
                "range" => {
                    let label = e["label"].as_str().filter(|l| !l.is_empty()).map(String::from);
                    let low = resolve(&e["parameter"], None, params)?;
                    let high = resolve(&e["high"], None, params)?;
                    if low == high {
                        return Err("a range's ends are the same parameter".into());
                    }
                    if kind_of(&params[low]) != kind_of(&params[high]) {
                        return Err("a range's low and high ends are of different kinds".into());
                    }
                    out.items.push(Item { heading: heading.clone(), param: low, high: Some(high), widget: "range", visible, rows, table: None, detail: None, label, place: place(&e["place"], grid)?, text: None, icon: 0 });
                }
                "label" => {
                    let text = e["text"].as_str().or(e["label"].as_str()).unwrap_or_default().to_string();
                    match place(&e["place"], grid)? {
                        Some(at) => out.labels.push((text, at)),
                        None => heading = text,
                    }
                }
                "table" => {
                    let rows_n = e["rows"].as_u64().filter(|&r| r >= 1).ok_or("a table has no rows")?;
                    let id = e["id"].as_str().unwrap_or_default().to_string();
                    let name = e["label"].as_str().or(e["id"].as_str()).unwrap_or_default().to_string();
                    for row in 1..=rows_n {
                        for c in e["columns"].as_array().ok_or("a table has no columns")? {
                            let param = resolve(&c["parameter"], Some(row), params)?;
                            out.items.push(Item { heading: format!("{name} {row}"), param, high: None, widget: "", visible, rows: rows.clone(), table: Some((id.clone(), row)), detail: None, label: None, place: None, text: None, icon: 0 });
                        }
                    }
                    tables.push((id, rows_n, name));
                }
                "detail" => {
                    let from = e["from"].as_str().unwrap_or_default();
                    let (_, rows_n, name) = tables.iter().find(|t| t.0 == from).ok_or_else(|| format!("a detail's table \"{from}\" is not on the page before it"))?;
                    for row in 1..=*rows_n {
                        let title = e["label"].as_str().map_or_else(|| format!("{name} {row} detail"), String::from);
                        for c in e["elements"].as_array().ok_or("a detail has no elements")? {
                            let kind = c["element"].as_str().unwrap_or_default();
                            // The detail's own rules apply to what it holds, unless the control has its own.
                            let (cv, cr) = rules(c, &tables, params)?;
                            let label = c["label"].as_str().filter(|l| !l.is_empty()).map(String::from);
                            if kind == "range" {
                                let low = resolve(&c["parameter"], Some(row), params)?;
                                let high = resolve(&c["high"], Some(row), params)?;
                                if low == high {
                                    return Err("a range's ends are the same parameter".into());
                                }
                                if kind_of(&params[low]) != kind_of(&params[high]) {
                                    return Err("a range's low and high ends are of different kinds".into());
                                }
                                out.items.push(Item { heading: title.clone(), param: low, high: Some(high), widget: "range", visible: cv.or(visible), rows: cr.or_else(|| rows.clone()), table: None, detail: Some((from.to_string(), row)), label, place: None, text: None, icon: 0 });
                                continue;
                            }
                            if !["knob", "slider", "drawbar", "switch", "list", "stepper"].contains(&kind) {
                                continue; // shortcut: a detail's other elements are not drawn yet
                            }
                            let param = resolve(&c["parameter"], Some(row), params)?;
                            if kind == "stepper" && !params[param].stepped {
                                return Err("a stepper needs a whole-number parameter".into());
                            }
                            out.items.push(Item {
                                heading: title.clone(),
                                param,
                                high: None,
                                widget: widget(kind),
                                visible: cv.or(visible),
                                rows: cr.or_else(|| rows.clone()),
                                table: None,
                                detail: Some((from.to_string(), row)),
                                label,
                                place: None,
                                text: None,
                                icon: 0,
                            });
                        }
                    }
                }
                "view" => {
                    let name = e["name"].as_str().unwrap_or_default();
                    let family: Vec<usize> = match name {
                        "fm" => (0..params.len()).filter(|&i| params[i].view != 0 && !views::is_map_field(&params[i].field)).collect(),
                        "envelope" => (0..params.len()).filter(|&i| params[i].view != 0 && grid::is_envelope(&params[i].field)).collect(),
                        "keymap" => (0..params.len()).filter(|&i| params[i].view != 0 && views::is_map_field(&params[i].field)).collect(),
                        "waveform" => continue, // shortcut: not drawn yet
                        other => return Err(format!("unknown view \"{other}\"")),
                    };
                    if family.is_empty() {
                        return Err(format!("the plugin has no parameters for the {name} view"));
                    }
                    let title = e["label"].as_str().unwrap_or_default().to_string();
                    out.items.extend(family.into_iter().map(|param| Item { heading: title.clone(), param, high: None, widget: "", visible, rows: rows.clone(), table: None, detail: None, label: None, place: None, text: None, icon: 0 }));
                }
                "image" => {} // not drawn yet: see the module's shortcut
                other => return Err(format!("unknown element \"{other}\"")),
            }
        }
        pages.push(out);
    }
    Ok(Layout { mode: mode.into(), min: (w as f32, h as f32), grid, pages })
}

/// An element's `place` ({x, y, w, h} whole cells), which must fit the screen's grid.
fn place(v: &Value, grid: (u32, u32)) -> Result<Option<Place>, String> {
    if v.is_null() {
        return Ok(None);
    }
    let n = |k: &str, least: u64| v[k].as_u64().filter(|&n| n >= least && n <= 64).map(|n| n as u32).ok_or(format!("place.{k} is not whole cells"));
    let p = Place { x: n("x", 0)?, y: n("y", 0)?, w: n("w", 1)?, h: n("h", 1)? };
    if p.x + p.w > grid.0 || p.y + p.h > grid.1 {
        return Err("a place does not fit screen.grid".into());
    }
    Ok(Some(p))
}

/// An element's `visible` rule: by a parameter's value, or by the selected row of a table of the page.
#[allow(clippy::type_complexity)]
fn rules(e: &Value, tables: &[(String, u64, String)], params: &[Param]) -> Result<(Option<(usize, f64)>, Option<(String, Vec<u64>)>), String> {
    let visible = match &e["visible"]["parameter"] {
        Value::Null => None,
        r => Some((resolve(r, None, params)?, e["visible"]["value"].as_f64().ok_or("a visible rule has no value")?)),
    };
    let rows = match &e["visible"]["table"] {
        Value::Null => None,
        t => {
            let id = t.as_str().unwrap_or_default();
            if !tables.iter().any(|x| x.0 == id) {
                return Err(format!("a visible rule's table \"{id}\" is not on the page before it"));
            }
            Some((id.to_string(), e["visible"]["rows"].as_array().ok_or("a table rule has no rows")?.iter().filter_map(Value::as_u64).collect()))
        }
    };
    Ok((visible, rows))
}

/// A `button`'s `icon`: none, or one the host draws (`ICONS`).
fn icon(v: &Value) -> Result<i32, String> {
    match v {
        Value::Null => Ok(0),
        v => v.as_str().and_then(|n| ICONS.iter().position(|i| *i == n)).map(|k| k as i32 + 1).ok_or_else(|| format!("unknown icon {v}")),
    }
}

/// A parameter's kind for a range's pair: the keys of a key range and the velocities of a velocity range are not mixed
/// (a key's 0 to 127 and a velocity's 1 to 127 look alike, but name different things).
fn kind_of(p: &Param) -> u8 {
    match p.field.as_str() {
        "keyLow" | "keyHigh" => 1,
        "velocityLow" | "velocityHigh" => 2,
        _ => 0,
    }
}

fn widget(kind: &str) -> &'static str {
    match kind {
        "knob" => "knob",
        "slider" => "slider",
        "drawbar" => "drawbar",
        "switch" => "switch",
        "stepper" => "stepper",
        "range" => "range",
        "button" => "button",
        _ => "list",
    }
}

/// A parameter reference ({module, field, index}, `{i}` the table row) to the one editor parameter it names.
fn resolve(r: &Value, row: Option<u64>, params: &[Param]) -> Result<usize, String> {
    if let Some(id) = r.get("id") {
        let id = id.as_u64().ok_or("a parameter id is not a whole number")?;
        return params.iter().position(|p| u64::from(p.id) == id).ok_or_else(|| format!("no parameter with id {id}"));
    }
    let fill = |s: &str| -> Result<String, String> {
        match row {
            Some(n) => Ok(s.replace("{i}", &n.to_string())),
            None if s.contains("{i}") => Err("{i} outside a table".into()),
            None => Ok(s.into()),
        }
    };
    let module = fill(r["module"].as_str().ok_or("a parameter has no module")?)?;
    let field = fill(r["field"].as_str().unwrap_or_default())?;
    let index = match &r["index"] {
        Value::String(s) => fill(s)?.parse::<u64>().map_err(|_| "index is not a whole number")?,
        v => v.as_u64().ok_or("a parameter has no index")?,
    };
    let key = format!("{module}/{}/{index}", if field.is_empty() { "plain" } else { &field });
    let mut found = params.iter().enumerate().filter(|(_, p)| p.module == module && p.field == field && p.index == index);
    match (found.next(), found.next()) {
        (Some((at, _)), None) => Ok(at),
        (None, _) => Err(format!("no parameter {key}")),
        _ => Err(format!("parameter {key} is ambiguous: refer to it by id")),
    }
}

impl Layout {
    /// The pages model the grid draws: one page per layout page, no tabs (a layout page is a tab of the one row).
    pub fn model(&self) -> Model {
        let pages = self
            .pages
            .iter()
            .map(|p| Page { name: p.title.clone(), tabs: vec![], params: p.items.iter().map(|i| Placed { param: i.param, tab: None, heading: i.heading.clone() }).collect(), indexed: None })
            .collect();
        Model { pages }
    }

    /// Whether a page's parameter under a heading is shown: every element of it there whose rules hold keeps it (`selected` is a
    /// table's selected row by its id).
    pub fn shown(&self, page: usize, heading: &str, param: usize, value: &dyn Fn(usize) -> f64, selected: &dyn Fn(&str) -> u64) -> bool {
        self.pages.get(page).is_none_or(|p| {
            p.items.iter().filter(|i| i.param == param && i.heading == heading).any(|i| {
                i.visible.is_none_or(|(q, v)| value(q) == v)
                    && i.rows.as_ref().is_none_or(|(t, rows)| rows.contains(&selected(t)))
                    && i.detail.as_ref().is_none_or(|(t, row)| selected(t) == *row)
            })
        })
    }

    /// Whether a parameter's value decides what a page shows.
    pub fn watches(&self, param: usize) -> bool {
        self.pages.iter().flat_map(|p| &p.items).any(|i| i.visible.is_some_and(|(q, _)| q == param))
    }
}

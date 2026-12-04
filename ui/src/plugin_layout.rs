// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin's layout files (RFC 0048 "Layout files: a plugin's screen as data", docs/layout-file.md), read into the
//! pages and tabs model the parameter pages already draw (src/tabs.rs): each layout page a page, its controls tiles of
//! the shared grid, so the tab style, the scroll bar, the cursor, the dial and the screen knobs are the generated
//! editor's own. A file that does not read, or names a parameter the plugin does not have, is left out: the screen
//! mode it was for gets the generated editor.
//!
//! Drawn: pages; `label` (a heading over the controls after it); `knob`, `slider`, `switch`, `list` (the tile's
//! control); `table` (a heading per row, its columns' parameters under it); a `visible` rule on a parameter's value.
//! `place` puts a control at its cells of the screen grid (a table is flowed: its `place` is not used); an element's
//! own `label` names its tile.
//! shortcut: `view`, `image`, `detail`, a table-selection rule, `logo` and `palette` are not drawn yet; #430 lists them.

use crate::grid::Param;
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
    /// In order: the heading it sits under, the parameter (an index into the editor's), the control the element
    /// names ("" for a table's column: the host's choice), and its visibility rule (a parameter and the value it
    /// must have).
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub heading: String,
    pub param: usize,
    pub widget: &'static str,
    pub visible: Option<(usize, f64)>,
    /// The element's own `label`: the tile's name in place of the parameter's.
    pub label: Option<String>,
    /// Its `place`, whole cells from the top left.
    pub place: Option<Place>,
}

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
    paths.iter().filter_map(|p| std::fs::read_to_string(p).ok()).collect()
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
        let mut out = LayoutPage { title: page["title"].as_str().unwrap_or_default().to_string(), items: vec![] };
        let mut heading = String::new();
        for e in page["elements"].as_array().filter(|e| !e.is_empty()).ok_or("a page has no elements")? {
            let visible = match &e["visible"]["parameter"] {
                Value::Null => None,
                r => Some((resolve(r, None, params)?, e["visible"]["value"].as_f64().ok_or("a visible rule has no value")?)),
            };
            match e["element"].as_str().unwrap_or_default() {
                kind @ ("knob" | "slider" | "switch" | "list") => {
                    let label = e["label"].as_str().filter(|l| !l.is_empty()).map(String::from);
                    out.items.push(Item { heading: heading.clone(), param: resolve(&e["parameter"], None, params)?, widget: widget(kind), visible, label, place: place(&e["place"], grid)? });
                }
                "label" => heading = e["text"].as_str().or(e["label"].as_str()).unwrap_or_default().to_string(),
                "table" => {
                    let rows = e["rows"].as_u64().filter(|&r| r >= 1).ok_or("a table has no rows")?;
                    let name = e["label"].as_str().or(e["id"].as_str()).unwrap_or_default();
                    for row in 1..=rows {
                        for c in e["columns"].as_array().ok_or("a table has no columns")? {
                            out.items.push(Item { heading: format!("{name} {row}"), param: resolve(&c["parameter"], Some(row), params)?, widget: "", visible, label: None, place: None });
                        }
                    }
                }
                "image" | "view" | "detail" => {} // not drawn yet: see the module's shortcut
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

fn widget(kind: &str) -> &'static str {
    match kind {
        "knob" => "knob",
        "slider" => "slider",
        "switch" => "switch",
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

    /// Whether a page's parameter is shown: every element of it on the page whose rule holds keeps it.
    pub fn shown(&self, page: usize, param: usize, value: &dyn Fn(usize) -> f64) -> bool {
        self.pages.get(page).is_none_or(|p| p.items.iter().filter(|i| i.param == param).any(|i| i.visible.is_none_or(|(q, v)| value(q) == v)))
    }

    /// Whether a parameter's value decides what a page shows.
    pub fn watches(&self, param: usize) -> bool {
        self.pages.iter().flat_map(|p| &p.items).any(|i| i.visible.is_some_and(|(q, _)| q == param))
    }
}

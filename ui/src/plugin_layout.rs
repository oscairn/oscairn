// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin's layout files (RFC 0048 "Layout files: a plugin's screen as data", docs/layout-file.md), read by the
//! reader the plugin check shares (core/layout/rust, oscairn-layout) into the pages and tabs model the parameter pages
//! already draw (src/tabs.rs): each layout page a page, its controls tiles of the shared grid, so the tab style, the
//! scroll bar, the cursor, the dial and the screen knobs are the generated editor's own. A file the check refuses is
//! left out: the screen mode it was for gets the generated editor. What is drawn of each element: oscairn-layout's docs.

use crate::grid::Param;
use crate::tabs::{Model, Page, Placed};
pub use oscairn_layout::{pick, Knob, Layout, Picker, Place, Selection, Widget};

/// A plugin's feed's numbers (`widgets.data`), shared: a page's widgets, their shadows and the page hold the same ones.
pub type Numbers = std::rc::Rc<[f64]>;

/// The most feeds a widget is given, a plugin's own most (widget-data.h's OSCAIRN_WIDGET_DATA_MAX_FEEDS), and the most
/// numbers in one (its OSCAIRN_WIDGET_DATA_MAX_LENGTH).
pub const MOST_FEEDS: usize = 16;
pub const MOST_NUMBERS: usize = 4096;

/// The layout files beside a plugin's build: `*.json` in `Layouts/<id>/` when the bundle has a folder for the plugin's
/// id, else in `Layouts/`, in the build folder or in the folder holding a build file (docs/layout-file.md "Where the
/// files live"; oscairn_layout::files, which follows no link), by name. None readable: none.
/// At most `MOST_LAYOUTS` of them, each at most `MOST_LAYOUT_BYTES`: a hostile bundle cannot fill the memory.
pub fn files(build: &str, id: &str) -> Vec<String> {
    oscairn_layout::files(std::path::Path::new(build), id).iter().take(MOST_LAYOUTS).filter_map(|p| read(p)).filter_map(|b| String::from_utf8(b).ok()).collect()
}

/// The most layout files read for a plugin, and the largest one.
pub const MOST_LAYOUTS: usize = 32;
pub const MOST_LAYOUT_BYTES: u64 = 1024 * 1024;

/// A layout file's bytes, if it is at most `MOST_LAYOUT_BYTES`.
pub fn read(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(MOST_LAYOUT_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MOST_LAYOUT_BYTES).then_some(bytes)
}

/// The folder a plugin's layouts (and their `widgets/`) are read from: `Layouts/<id>/` or `Layouts/`
/// (oscairn_layout::folder).
pub fn folder(build: &str, id: &str) -> std::path::PathBuf {
    oscairn_layout::folder(std::path::Path::new(build), id)
}

/// A focus stop the widget lists (`out property <[Stop]> stops`): its rectangle in fractions of the widget's size, its
/// label, whether a knob on it is the host's step of bound parameter `index` (`value`) or the widget's `adjust`.
#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub label: String,
    pub adjust: bool,
    pub index: usize,
}

/// A layout file read against the editor's parameters, or the check's words for why it cannot be drawn.
pub fn parse(text: &str, params: &[Param]) -> Result<Layout, String> {
    let params: Vec<oscairn_layout::Param> = params
        .iter()
        .map(|p| oscairn_layout::Param { id: p.id, name: p.name.clone(), module: p.module.clone(), field: p.field.clone(), index: p.index, stepped: p.stepped, view: p.view, hidden: p.hidden() })
        .collect();
    oscairn_layout::read(text.as_bytes(), "layout", &params)
}

/// The pages model the grid draws: one page per layout page, its nested pages its tabs (and their groups: a third level).
pub fn model(layout: &Layout) -> Model {
    let pages = layout
        .pages
        .iter()
        .map(|p| Page {
            name: p.title.clone(),
            tabs: p.tabs.clone(),
            params: p.items.iter().map(|i| Placed { param: i.param, tab: i.tab, heading: i.heading.clone() }).collect(),
            groups: p.groups.clone(),
        })
        .collect();
    Model { pages }
}

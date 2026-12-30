// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Library's sidebar (LibraryPane.cpp's left column, ui/LIBRARY-APP.md A5 to A8): Favorites and Recent, then the
//! libraries (All, My own, each one installed, with its count), then the tags with their counts. One line an entry,
//! or, as bubbles, entries that wrap along a line (the JUCE pane's pills); the ones chosen ticked or lit; a choice narrows
//! the list at once (the engine is asked again), and a tag takes the place of the one chosen before. It has its own cursor and
//! view, and its own scroll bar for touch.

use super::filters::is_template;
use super::*;
use crate::nav::Cursor;
use slint::Model;

/// What a line of the sidebar is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Side {
    /// A section's heading (0 the libraries, 1 the tags, 2 the tags of starting points): a press folds the section.
    Heading(usize),
    Favorites,
    Recent,
    /// Library `n` of `Filters::sources`.
    Source(usize),
    /// Tag `n` of `Filters::tag_list`.
    Tag(usize),
    /// Said where there is nothing to choose.
    Empty,
    /// The Package Manager's repository `n` of its sidebar (0 all of them), and its tag `n` (#991).
    Repo(usize),
    PkgTag(usize),
    /// The Settings app's Package repositories page, adding one (true) or as it is.
    Repos(bool),
    /// Universal plugin picker (#1010): category filter (when picking All plugins) and vendor filter.
    PluginCategory(PluginKind),
    PluginVendor(usize),
}

impl Side {
    fn pickable(self) -> bool {
        !matches!(self, Side::Empty)
    }

    /// Alone on its line, however the entries are laid out.
    fn whole_line(self) -> bool {
        matches!(self, Side::Heading(_) | Side::Empty)
    }
}

/// An entry with its place: the line it is on and, along the line, where it starts and how wide it is, the line's top
/// in the list and the line's height (logical pixels; a heading line is compact, a bubble line a touch target).
#[derive(Clone)]
pub(super) struct Cell {
    pub side: Side,
    pub data: SettingData,
    pub line: usize,
    pub x: f32,
    pub w: f32,
    pub top: f32,
    pub h: f32,
}

/// How wide `text` is at `size`, estimated from the typeface's proportions (Inter): a narrow letter, a wide one, a capital, the rest.
/// Bubbles are laid out here, before the window draws them, with a little over what the text needs (a name that still does not
/// fit shrinks to 70% in its bubble, then is cut).
pub(super) fn text_width(text: &str, size: f32) -> f32 {
    let em: f32 = text
        .chars()
        .map(|c| match c {
            ' ' | 'i' | 'j' | 'l' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' => 0.28,
            'f' | 't' | 'r' | 'I' | '1' | '-' | '(' | ')' => 0.38,
            'm' | 'M' | 'W' | 'w' | '@' => 0.86,
            c if c.is_ascii_uppercase() => 0.68,
            c if c.is_ascii_digit() => 0.6,
            _ => 0.57,
        })
        .sum();
    em * size * 1.06
}

impl Screen {
    /// Whether the sidebar is at the left: with the kinds' list.
    pub(super) fn side_visible(&self) -> bool {
        (self.mode == Mode::List && !self.info_on) || matches!(self.mode, Mode::Catalog(_))
    }

    /// The lines of the sidebar, each with what it is.
    pub(super) fn side_entries(&self) -> Vec<(Side, SettingData)> {
        let head = |n: usize, t: &str| (Side::Heading(n), SettingData { label: t.into(), kind: 4, fluid: true, value: if self.folded[n] { "closed" } else { "open" }.into(), ..Default::default() });
        if let Mode::Catalog(c) = &self.mode {
            return self.catalog_side(c, head);
        }
        if let Some(pp) = &self.plugin_pick {
            return self.plugin_pick_side(pp, head);
        }
        // A line: `count` is what the list shows, `bubble` the count shown after a bubble's name. `value` keeps the check
        // the list draws on a chosen line; `bubble` is a library's items (with the check when it is chosen), empty for the
        // Favorites, Recent and the tags, whose bubbles show no count.
        let line = |side: Side, label: &str, count: String, on: bool, tint: Option<slint::Color>, bubble: String| {
            let value = if on { format!("✓ {count}").trim_end().to_string() } else { count };
            (side, SettingData { label: label.into(), value: value.into(), count: bubble.into(), kind: 2, on, fluid: true, tint: tint.unwrap_or_default(), tinted: tint.is_some(), ..Default::default() })
        };
        let picking = self.pick.is_some();
        let mut out = if picking {
            // RFC 0052: a picker offers makers and tags, not the Library's Favorites and Recent filters.
            vec![head(0, "Libraries")]
        } else {
            vec![line(Side::Favorites, "Favorites", String::new(), self.filters.favorites, None, String::new()), line(Side::Recent, "Recent", String::new(), self.filters.recent, None, String::new()), head(0, "Libraries")]
        };
        for (i, (id, name, items)) in self.filters.sources(&self.libraries, &self.offered).into_iter().enumerate().filter(|_| !self.folded[0]) {
            let name = if id.is_empty() { "All".to_string() } else if picking && id == "mine" { "Mine".to_string() } else { name };
            let n = items.map(|n| n.to_string()).unwrap_or_default();
            let bubble = if id == self.filters.source { format!("✓ {n}").trim_end().to_string() } else { n.clone() };
            out.push(line(Side::Source(i), &name, n, id == self.filters.source, None, bubble));
        }
        out.push(head(1, "Tags"));
        let tags = Filters::tag_list(&self.tags);
        let (templates, musical): (Vec<_>, Vec<_>) = tags.iter().enumerate().partition(|(_, (tag, _))| is_template(tag));
        let tag_line = |(i, (tag, count)): (usize, &(String, u64))| line(Side::Tag(i), tag, count.to_string(), self.filters.chosen.contains(tag), self.tag_color(tag), String::new());
        if !self.folded[1] {
            // Said once the engine has answered: until then the tab's tags are not known.
            if musical.is_empty() && self.answered == self.generation {
                out.push((Side::Empty, SettingData { label: "No tags".into(), kind: 4, ..Default::default() }));
            }
            out.extend(musical.into_iter().map(tag_line));
        }
        if !templates.is_empty() {
            out.push(head(2, "Templates"));
            if !self.folded[2] {
                out.extend(templates.into_iter().map(tag_line));
            }
        }
        out
    }

    /// The universal plugin picker's sidebar (#1010): Category (All / Instruments / Effects / MIDI Effects when picking All)
    /// and Vendor filter, each with its count.
    fn plugin_pick_side(&self, pp: &PluginPick, head: impl Fn(usize, &str) -> (Side, SettingData)) -> Vec<(Side, SettingData)> {
        let line = |side: Side, label: String, count: String, on: bool| {
            let value = if on { format!("✓ {count}").trim_end().to_string() } else { count.clone() };
            let bubble = if on { format!("✓ {count}").trim_end().to_string() } else { count };
            (side, SettingData { label: label.into(), value: value.into(), count: bubble.into(), kind: 2, on, fluid: true, ..Default::default() })
        };
        let mut out = Vec::new();
        if pp.kind == PluginKind::All {
            out.push(head(0, "Category"));
            if !self.folded[0] {
                for (cat, n) in pp.category_counts() {
                    out.push(line(Side::PluginCategory(cat), cat.side_label().into(), n.to_string(), pp.category == cat));
                }
            }
        }
        out.push(head(1, "Vendor"));
        if !self.folded[1] {
            let vendors = pp.vendors();
            let active = pp.active_kind();
            let total = pp.plugins.iter().filter(|p| active.matches(p)).count();
            out.push(line(Side::PluginVendor(0), "All".into(), total.to_string(), pp.vendor.is_empty()));
            for (i, (vendor, n)) in vendors.into_iter().enumerate() {
                let on = pp.vendor == vendor;
                out.push(line(Side::PluginVendor(i + 1), vendor, n.to_string(), on));
            }
        }
        out
    }

    /// The Package Manager's sidebar (#991): the repositories (all of them, each on, then adding and managing them in the
    /// Settings app), then the tags of what the view lists. Each with how many packages of the view it has.
    fn catalog_side(&self, c: &catalog_flow::Catalog, head: impl Fn(usize, &str) -> (Side, SettingData)) -> Vec<(Side, SettingData)> {
        let line = |side: Side, label: String, count: String, on: bool| {
            let value = if on { format!("✓ {count}").trim_end().to_string() } else { count.clone() };
            (side, SettingData { label: label.into(), value: value.into(), count: count.into(), kind: 2, on, fluid: true, ..Default::default() })
        };
        let mut out = vec![head(0, "Repositories")];
        if !self.folded[0] {
            for (i, (name, n)) in c.repo_counts().into_iter().enumerate() {
                let label = if name.is_empty() { "All repositories".to_string() } else { crate::apps::prompt::clean(&name) };
                out.push(line(Side::Repo(i), label, n.to_string(), name == c.repo));
            }
            out.push(line(Side::Repos(true), "+ Add repository...".into(), String::new(), false));
            out.push(line(Side::Repos(false), "Manage repositories...".into(), String::new(), false));
        }
        out.push(head(1, "Tags"));
        if !self.folded[1] {
            let tags = c.tags();
            if tags.is_empty() && !c.reading {
                out.push((Side::Empty, SettingData { label: "No tags".into(), kind: 4, ..Default::default() }));
            }
            out.extend(tags.into_iter().enumerate().map(|(i, (t, n))| line(Side::PkgTag(i), crate::apps::prompt::clean(&t), n.to_string(), t == c.tag)));
        }
        out
    }

    /// What the layout needs of the window: the width the entries share, the padding, the gap between bubbles, the type and a
    /// touch target (the window's own numbers; the usual ones where there is no window).
    fn side_metrics(&self) -> (f32, f32, f32, f32, f32, f32, f32) {
        let Some(ui) = self.ui.upgrade() else { return (280., 10., 4., 16., 13., 4., 44.) };
        let t = ui.global::<crate::Theme>();
        (ui.global::<LibraryState>().get_side_room(), t.get_pad(), t.get_gap(), t.get_body(), t.get_small(), t.get_pad_tight(), t.get_touch())
    }

    /// The entries with their places: a line each, or as bubbles that wrap (a heading, and the line of "No tags", alone on theirs).
    /// A heading's line is a compact label high, a bubble's line a touch target; both are placed top to bottom here, in the same
    /// order as the window draws them.
    pub(super) fn side_cells(&self) -> Vec<Cell> {
        let entries = self.side_entries();
        let (room, pad, gap, body, small, pad_tight, touch) = self.side_metrics();
        let step = self.ui.upgrade().map_or(gap, |ui| ui.global::<crate::Theme>().invoke_dense(gap, self.compact));
        if !self.bubbles {
            // A line to an entry, a touch target each and the list's gap between (the one the rows of the other lists have).
            let step = self.ui.upgrade().map_or(gap, |ui| {
                let t = ui.global::<crate::Theme>();
                t.invoke_dense(t.invoke_gap_between(t.get_gap()), self.compact)
            });
            return entries.into_iter().enumerate().map(|(i, (side, data))| Cell { side, data, line: i, x: 0., w: room, top: i as f32 * (touch + step), h: touch }).collect();
        }
        let head_h = small + 2. * pad_tight;
        let (mut line, mut x, mut top, mut line_h, mut open) = (0, 0f32, 0f32, 0f32, false);
        let mut out = Vec::with_capacity(entries.len());
        for (side, data) in entries {
            let h = if side.whole_line() { head_h } else { touch };
            if side.whole_line() {
                if open {
                    top += line_h + step;
                    line += 1;
                    open = false;
                }
                out.push(Cell { side, data, line, x: 0., w: room, top, h });
                top += h + step;
                line += 1;
                x = 0.;
                continue;
            }
            let dot = if data.tinted { small * 0.7 + gap } else { 0. };
            // A library's bubble also holds its count (the caption size), a gap after the name; the count is the part that
            // yields when the whole bubble does not fit, so it is hidden before a name is ever shortened.
            let count = if data.count.is_empty() { 0. } else { gap + text_width(&data.count, small) };
            let w = (text_width(&data.label, body) + 2. * pad + dot + count).clamp(touch, room.max(touch));
            if open && x + w > room + 0.01 {
                top += line_h + step;
                line += 1;
                x = 0.;
            }
            if !open {
                line_h = h;
            }
            out.push(Cell { side, data, line, x, w, top, h });
            x += w + gap;
            open = true;
        }
        out
    }

    /// The sidebar's view written to the window, each line only when it changed.
    pub(super) fn show_side(&mut self) {
        let Some(ui) = self.ui.upgrade().filter(|_| self.active) else { return };
        let lib = ui.global::<LibraryState>();
        lib.set_bubbles(self.bubbles);
        lib.set_compact(self.compact);
        ui.global::<crate::PartState>().set_compact(self.compact);
        lib.set_side_rows(ModelRc::from(self.side_rows.clone()));
        lib.set_side_geo(ModelRc::from(self.side_geo.clone()));
        let cells = if self.side_visible() { self.side_cells() } else { vec![] };
        let n = cells.len();
        let at = self.side_cursor.at.map(|a| a.min(n.saturating_sub(1))).filter(|_| n > 0);
        // The view: all the room the sidebar has, scrolled continuously through its content (a cell may show in part at an
        // edge). The cursor's cell is kept whole in it by the least scroll; a touch scrolls it by the pixel.
        let view = lib.get_side_height();
        let content = cells.iter().map(|c| c.top + c.h).fold(0f32, f32::max);
        let mut off = self.side_off;
        if let Some(a) = at.filter(|_| self.side_focus) {
            let c = &cells[a];
            if c.top < off {
                off = c.top;
            } else if c.top + c.h > off + view {
                off = c.top + c.h - view;
            }
        }
        off = off.clamp(0., (content - view).max(0.));
        self.side_off = off;
        // The cells at least partly in view are the ones made.
        let page: Vec<(usize, &Cell)> = cells.iter().enumerate().filter(|(_, c)| c.top + c.h > off && c.top < off + view).collect();
        let per = page.iter().map(|(_, c)| c.line).collect::<std::collections::BTreeSet<_>>().len().max(1);
        self.side_cursor = Cursor { at, count: n, per_page: per, ..self.side_cursor };
        let (focus, at) = (self.side_focus, at);
        let shown: Vec<SettingData> = page.iter().map(|(i, c)| SettingData { cursor: focus && at == Some(*i), ..c.data.clone() }).collect();
        let geo: Vec<SideGeo> = page.iter().map(|(_, c)| SideGeo { line: c.line as i32, x: c.x, w: c.w, y: c.top - off, h: c.h }).collect();
        crate::setlist::update(&self.side_rows, shown);
        if self.side_geo.iter().ne(geo.iter().cloned()) {
            self.side_geo.set_vec(geo);
        }
        lib.set_side_total(content.ceil() as i32);
        lib.set_side_offset((off * 1000.) as i32);
    }

    /// The cursor to the sidebar (the one cursor leaves the list or the row of tabs), on the line it was on, else the first.
    pub(super) fn enter_side(&mut self) {
        let cells = self.side_cells();
        self.tab_at = None;
        self.b.cursor = self.b.cursor.clear();
        self.side_focus = true;
        let on = self.side_cursor.at.filter(|a| cells.get(*a).is_some_and(|e| e.side.pickable()));
        self.side_cursor.at = on.or_else(|| cells.iter().position(|e| e.side.pickable()));
    }

    /// The cursor back to the list, on the first line of its view.
    pub(super) fn leave_side(&mut self) {
        self.side_focus = false;
        self.b.cursor = self.b.cursor.moved(0);
    }

    /// The cursor to the row of tabs, from the first entry.
    fn side_to_tabs(&mut self) {
        self.side_focus = false;
        self.tab_at = Some(self.tab_current());
    }

    /// The cursor `by` entries on (headings are passed over); up from the first reaches the row of tabs.
    fn side_move(&mut self, by: i64) {
        let cells = self.side_cells();
        let pick: Vec<usize> = cells.iter().enumerate().filter(|(_, e)| e.side.pickable()).map(|(i, _)| i).collect();
        if pick.is_empty() {
            return;
        }
        let now = self.side_cursor.at.and_then(|a| pick.iter().position(|&p| p == a));
        let to = match now {
            None => 0,
            Some(0) if by < 0 => {
                self.side_to_tabs();
                return;
            }
            Some(k) => (k as i64 + by).clamp(0, pick.len() as i64 - 1) as usize,
        };
        self.side_cursor.at = Some(pick[to]);
    }

    /// An arrow among bubbles, to the neighbor where it points: along the line for left and right (right past the last of the
    /// line leaves for the list), to the bubble nearest across on the next line up or down (up from the first line reaches the tabs).
    fn side_arrow(&mut self, dx: i32, dy: i32) {
        let cells = self.side_cells();
        let Some(cur) = self.side_cursor.at.filter(|a| cells.get(*a).is_some_and(|c| c.side.pickable())) else {
            return self.side_move(1);
        };
        let c = &cells[cur];
        if dx != 0 {
            let next = if dx > 0 {
                (cur + 1..cells.len()).find(|&i| cells[i].line == c.line && cells[i].side.pickable())
            } else {
                (0..cur).rev().find(|&i| cells[i].line == c.line && cells[i].side.pickable())
            };
            match next {
                Some(i) => self.side_cursor.at = Some(i),
                None if dx > 0 => self.leave_side(),
                None => {}
            }
            return;
        }
        let line = if dy > 0 {
            (cur + 1..cells.len()).find(|&i| cells[i].line > c.line && cells[i].side.pickable()).map(|i| cells[i].line)
        } else {
            (0..cur).rev().find(|&i| cells[i].line < c.line && cells[i].side.pickable()).map(|i| cells[i].line)
        };
        let Some(line) = line else {
            if dy < 0 {
                self.side_to_tabs();
            }
            return;
        };
        // A heading is the whole line: from it the way down or up is to the nearest the line's start (the first bubble).
        let across = if c.side.whole_line() { c.x } else { c.x + c.w / 2. };
        let near = |i: &usize| ((cells[*i].x + cells[*i].w / 2. - across).abs() * 100.) as i64;
        self.side_cursor.at = (0..cells.len()).filter(|&i| cells[i].line == line && cells[i].side.pickable()).min_by_key(near);
    }

    /// A navigation action while the cursor is on the sidebar: the dial and the arrows walk it, right goes to the list.
    pub(super) fn act_side(&mut self, action: Action) -> Outcome {
        let per = self.side_cursor.per_page as i64;
        match action {
            Action::Move { pane: Some(1), by } => {
                self.leave_side();
                // The right knob is the list's: it leaves the sidebar and moves the list (pane 1 folded into the list's pane).
                let nav = self.b.nav(Action::Move { pane: None, by });
                return self.handle(nav);
            }
            Action::Move { by, .. } => self.side_move(i64::from(by)),
            Action::Arrow { dx, dy } if self.bubbles && (dx != 0 || dy != 0) => self.side_arrow(dx.signum(), dy.signum()),
            Action::Arrow { dx, dy } if dx > 0 && dy == 0 => self.leave_side(),
            Action::Arrow { dx: 0, dy } => self.side_move(i64::from(dy)),
            Action::Page(by) => self.side_move(i64::from(by) * per),
            Action::End(by) => self.side_move(i64::from(by) * 10_000),
            Action::Confirm(_) => {
                if let Some(at) = self.side_cursor.at {
                    self.side_press(at);
                }
            }
            _ => {}
        }
        self.show();
        Outcome::Stay
    }

    /// A line chosen: what it narrows to is asked of the engine at once (choosing applies; opening a Performance still waits for a press).
    pub(super) fn side_press(&mut self, at: usize) {
        let Some(cell) = self.side_cells().into_iter().nth(at) else { return };
        match cell.side {
            Side::Favorites => self.filters.favorites = !self.filters.favorites,
            Side::Recent => self.filters.recent = !self.filters.recent,
            Side::Source(i) => {
                let Some((id, _, _)) = self.filters.sources(&self.libraries, &self.offered).get(i).cloned() else { return };
                self.filters.source = id;
                // Which libraries are installed, asked again: one gone while chosen is let go (LibraryPane.cpp `timerCallback`).
                self.push(Request::Libraries, "library.libraries", json!({}));
            }
            Side::Tag(i) => {
                let Some((tag, _)) = Filters::tag_list(&self.tags).get(i).cloned() else { return };
                self.filters.toggle_tag(&tag);
            }
            Side::Heading(n) => {
                // A section folds or opens: nothing to ask of the engine.
                self.folded[n] = !self.folded[n];
                return;
            }
            Side::Empty => return,
            Side::Repo(i) => {
                if let Mode::Catalog(c) = &mut self.mode {
                    let Some((name, _)) = c.repo_counts().get(i).cloned() else { return };
                    c.repo = name;
                }
                self.b.reset_cursor();
                return;
            }
            Side::PkgTag(i) => {
                if let Mode::Catalog(c) = &mut self.mode {
                    let Some((tag, _)) = c.tags().get(i).cloned() else { return };
                    // Choosing the tag chosen lets it go.
                    c.tag = if c.tag == tag { String::new() } else { tag };
                }
                self.b.reset_cursor();
                return;
            }
            Side::Repos(add) => {
                self.repositories = Some(add);
                return;
            }
            Side::PluginCategory(cat) => {
                if let Some(pp) = self.plugin_pick.as_mut() {
                    pp.category = cat;
                    if !pp.vendor.is_empty() && !pp.vendors().iter().any(|(v, _)| *v == pp.vendor) {
                        pp.vendor.clear();
                    }
                }
                self.b.reset_cursor();
                return;
            }
            Side::PluginVendor(i) => {
                if let Some(pp) = self.plugin_pick.as_mut() {
                    if i == 0 {
                        pp.vendor.clear();
                    } else if let Some((vendor, _)) = pp.vendors().get(i - 1).cloned() {
                        pp.vendor = if pp.vendor == vendor { String::new() } else { vendor };
                    }
                }
                self.b.reset_cursor();
                return;
            }
        }
        self.b.reset_cursor();
        self.query();
    }

    /// A touch on the view at (`x`, `y`): the cursor drops, the entry there is chosen; a gap between two is none.
    pub fn side_tap(&mut self, x: f32, y: f32) {
        let y = y + self.side_off;
        let Some(at) = self.side_cells().iter().position(|c| (c.x..c.x + c.w).contains(&x) && (c.top..c.top + c.h).contains(&y)) else { return };
        self.tab_at = None;
        self.side_focus = false;
        self.b.cursor = self.b.cursor.clear();
        self.side_press(at);
        self.show();
    }

    /// The scroll bar's or a finger drag's request: the view is `offset` thousandths of a pixel from the top (a touch only: the
    /// cursor drops); `show_side` holds it inside the content.
    pub fn side_scroll_to(&mut self, offset: i32) {
        self.side_focus = false;
        self.side_off = offset.max(0) as f32 / 1000.;
        self.show();
    }

    /// The tag under the sidebar's cursor: what Options is about there.
    pub(super) fn tag_under_cursor(&self) -> Option<String> {
        if !self.side_focus {
            return None;
        }
        match self.side_cells().get(self.side_cursor.at?)?.side {
            Side::Tag(i) => Filters::tag_list(&self.tags).get(i).map(|t| t.0.clone()),
            _ => None,
        }
    }
}

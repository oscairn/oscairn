// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Setlist's two lists with something to do beside them (issue #353). The banks screen (the setlist bar's Edit in editor
//! mode): the banks, the buttons under them (add, delete, move up, move down), and the selected bank's name and the display
//! settings (one setting for the whole setlist, as the format stores them). The setlist chooser (the setlist bar's first stop):
//! every setlist over the slots, a slot of the open one to go to by its number, and what is done with one: new, rename, description, tags, color, duplicate, export, import,
//! delete. One cursor over the list, the buttons and the rest, kept as the line it is on, so a change of the list leaves it
//! there; ENTER and a tap press a line, EXIT closes. Every change of a setlist saves the whole document.

use super::*;
use crate::{PanelButton, SettingData, SetlistPanelState};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Panel {
    Banks,
    Setlists,
}

/// A line of a panel: a bank or a setlist, a button under the banks, or what stands at the right.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Line {
    Item(usize),
    Add,
    DeleteBank,
    Up,
    Down,
    BankName,
    Display,
    Columns,
    Rows,
    GoTo,
    New,
    Rename,
    Description,
    Tags,
    Color,
    Duplicate,
    Export,
    Import,
    Delete,
    Close,
}

/// The display modes, as the format stores them (docs/setlist-format.md).
const MODES: [&str; 3] = ["list", "scroll", "grid"];

/// The most columns or rows a grid has (docs/setlist-format.md).
const MAX_SIDE: i64 = 8;

/// The window's rows of a panel: the list's near its view, the buttons under it, and the rest.
pub(super) struct Models {
    items: Rc<VecModel<SettingData>>,
    buttons: Rc<VecModel<PanelButton>>,
    side: Rc<VecModel<SettingData>>,
}

impl Models {
    pub(super) fn new(window: &Shell) -> Models {
        let models = Models { items: Default::default(), buttons: Default::default(), side: Default::default() };
        let state = window.global::<SetlistPanelState>();
        state.set_items(ModelRc::from(models.items.clone()));
        state.set_buttons(ModelRc::from(models.buttons.clone()));
        state.set_side(ModelRc::from(models.side.clone()));
        models
    }
}

impl Screen {
    pub fn panel_open(&self) -> bool {
        self.panel.is_some()
    }

    /// Opens `panel` with the cursor on the bank or the setlist shown.
    pub(super) fn open_panel(&mut self, panel: Panel) {
        self.read_import(); // with the Library in a window of its own, nothing else says it is back
        self.panel = Some(panel);
        self.panel_scroll = Cursor::default();
        self.panel_on = Line::New;
        if let Some(at) = self.panel_shown() {
            self.panel_on = Line::Item(at);
        }
        self.ed = self.ed.clear();
        self.slots = self.slots.clear();
        self.bar = self.bar.clear();
        self.show();
    }

    pub fn close_panel(&mut self) {
        if let Some(panel) = self.panel.take() {
            // The cursor back on the stop it was opened from.
            self.touched = 0;
            self.bar = Cursor { count: self.stops(), ..self.bar }.to(if panel == Panel::Banks { 2 } else { 0 });
        }
        self.show();
    }

    /// The bank shown, or the setlist open, by its place in the panel's list.
    pub(super) fn panel_shown(&self) -> Option<usize> {
        match self.panel? {
            Panel::Banks => Some(self.page),
            Panel::Setlists => self.setlists.iter().position(|s| self.setlist.as_ref().is_some_and(|o| o.id == s.0)),
        }
    }

    /// The panel's lines in the cursor's order, with what each says, its value and whether it can be pressed.
    fn lines(&self) -> Vec<(Line, String, String, bool)> {
        let open = self.setlist.as_ref();
        let line = |line: Line, says: &str, value: &str, on: bool| (line, says.to_string(), value.to_string(), on);
        match (self.panel, open) {
            (Some(Panel::Banks), Some(s)) => {
                let (n, page) = (s.pages.len(), self.page);
                let mut lines: Vec<_> = (0..n).map(|i| line(Line::Item(i), &bank_name(s, i), if i == page { "✓" } else { "" }, true)).collect();
                lines.extend([
                    line(Line::Add, "Add bank", "+", n < manage::MAX_BANKS),
                    line(Line::DeleteBank, "Delete bank", "−", n > 1),
                    line(Line::Up, "Move up", "▲", page > 0),
                    line(Line::Down, "Move down", "▼", page + 1 < n),
                    line(Line::BankName, "Name", &bank_name(s, page), true),
                    line(Line::Display, "Display", s.doc["display"]["mode"].as_str().unwrap_or("grid"), true),
                    line(Line::Columns, "Columns", &s.columns.to_string(), true),
                    line(Line::Rows, "Rows", &s.rows.to_string(), true),
                    line(Line::Close, "Done", "", true),
                ]);
                lines
            }
            (Some(Panel::Setlists), _) => {
                let shown = self.panel_shown();
                let mut lines: Vec<_> = self.setlists.iter().enumerate().map(|(i, s)| line(Line::Item(i), titled(&s.1), if Some(i) == shown { "✓" } else { "" }, true)).collect();
                let on = open.is_some();
                lines.extend([
                    line(Line::GoTo, "Go to...", "", !self.editing && open.is_some_and(|s| s.count() > 0)),
                    line(Line::New, "New setlist...", "", true),
                    line(Line::Rename, "Rename...", "", on),
                    line(Line::Description, "Description...", "", on),
                    line(Line::Tags, "Tags...", "", on),
                    line(Line::Color, "Color...", "", on),
                    line(Line::Duplicate, "Duplicate", "", on),
                    line(Line::Export, "Export...", "", on),
                    line(Line::Import, "Import...", "", true),
                    line(Line::Delete, "Delete...", "", on),
                    line(Line::Close, "Close", "", true),
                ]);
                lines
            }
            _ => vec![],
        }
    }

    /// The panel as the window shows it. The list scrolls continuously, the least that shows the cursor's row whole.
    pub(super) fn show_panel(&mut self, ui: &Shell) {
        let state = ui.global::<SetlistPanelState>();
        state.set_open(self.panel.is_some());
        let lines = self.lines();
        if lines.is_empty() {
            return state.set_open(false); // the last setlist deleted, with its banks shown
        }
        state.set_modal(self.panel == Some(Panel::Setlists));
        let items = lines.iter().take_while(|l| matches!(l.0, Line::Item(_))).count();
        let at = lines.iter().position(|l| l.0 == self.panel_on).unwrap_or(0); // one of the list gone: the first line
        self.panel_on = lines[at].0;
        let view = state.get_view().max(1) as usize;
        self.panel_scroll = Cursor { at: Some(at).filter(|a| *a < items), ..self.panel_scroll }.fitted(items, view / crate::nav::UNIT, view);
        state.set_total(items as i32);
        state.set_offset(self.panel_scroll.offset() as i32);
        let row = |i: usize| {
            let (_, says, value, on) = &lines[i];
            SettingData { label: says.into(), value: value.into(), kind: 2, on: value == "✓", off: !on, cursor: i == at, fluid: true, ..Default::default() }
        };
        let buttons = lines.iter().filter(|l| matches!(l.0, Line::Add | Line::DeleteBank | Line::Up | Line::Down)).count();
        update_held(&self.panels.items, self.panel_scroll.range().map(row).collect(), state.get_held());
        update(&self.panels.buttons, (items..items + buttons).map(|i| PanelButton { label: lines[i].1.as_str().into(), text: lines[i].2.as_str().into(), enabled: lines[i].3, cursor: i == at }).collect());
        update(&self.panels.side, (items + buttons..lines.len()).map(row).collect());
    }

    /// The cursor by `by` over the panel's lines, no wrap.
    fn move_panel(&mut self, by: i64) {
        let lines = self.lines();
        let at = lines.iter().position(|l| l.0 == self.panel_on).unwrap_or(0) as i64;
        if let Some(line) = lines.get(at.saturating_add(by).clamp(0, lines.len() as i64 - 1) as usize) {
            self.panel_on = line.0;
        }
    }

    /// The panel takes the dial and the arrows over its lines (left and right change a setting), ENTER presses, EXIT closes.
    pub(super) fn panel_act(&mut self, action: Action) -> bool {
        if self.panel.is_none() {
            return false;
        }
        match action {
            Action::Move { by, .. } => self.move_panel(by.into()),
            Action::Arrow { dx, dy: 0 } => match self.panel_on {
                Line::Display => self.cycle_display(dx.into()),
                Line::Columns | Line::Rows => self.change_side(dx.into(), false),
                _ => self.move_panel(dx.into()),
            },
            Action::Arrow { dy, .. } => self.move_panel(dy.into()),
            Action::Page(by) => self.move_panel(i64::from(by) * self.panel_scroll.per_page as i64),
            Action::End(by) => self.move_panel(i64::from(by) * 10_000),
            Action::Confirm(_) => self.press_panel(),
            Action::Cancel(_) => self.close_panel(),
            Action::Reset => {}
        }
        self.show();
        true
    }

    /// A tap on the panel's line `at`, counted over all of them.
    pub fn tap_panel(&mut self, at: usize) {
        if let Some(line) = self.lines().get(at) {
            self.panel_on = line.0;
            self.press_panel();
        }
        self.show();
    }

    /// A finger drag or the scroll bar puts the list `offset` thousandths of a row from its top; the cursor, if its row is
    /// left behind, waits off the list, on the first line after it.
    pub fn scroll_panel(&mut self, offset: usize) {
        self.panel_scroll = self.panel_scroll.scrolled(offset);
        if matches!(self.panel_on, Line::Item(i) if !self.panel_scroll.whole().contains(&i)) {
            self.panel_on = if self.panel == Some(Panel::Banks) { Line::Add } else { Line::New };
        }
        self.show();
    }

    /// ENTER or a tap on the line under the cursor; one that is off does nothing.
    fn press_panel(&mut self) {
        if !self.lines().iter().any(|l| l.0 == self.panel_on && l.3) {
            return;
        }
        let info = |key: &str| self.setlist.as_ref().map_or(Value::Null, |s| s.doc["info"][key].clone());
        match self.panel_on {
            Line::Item(i) if self.panel == Some(Panel::Banks) => self.show_bank(i),
            Line::Item(i) => {
                self.open_setlist(i);
                self.close_panel();
            }
            Line::Add => {
                let at = self.page + 1;
                self.save("Bank added.", |d| {
                    manage::pages(d).insert(at, json!({"name": "", "slots": []}));
                    Some((at, 0))
                });
            }
            Line::DeleteBank => self.delete_bank_asked(),
            Line::Up => self.move_bank(self.page - 1),
            Line::Down => self.move_bank(self.page + 1),
            Line::BankName => {
                let name = self.setlist.as_ref().map_or(String::new(), |s| s.pages[self.page].name.clone());
                self.ask(manage::Ask::RenameBank, "Bank name", &name);
            }
            Line::Display => self.cycle_display(1),
            Line::Columns | Line::Rows => self.change_side(1, true),
            Line::GoTo => {
                self.close_panel();
                self.ask_number("");
            }
            Line::New => self.ask(manage::Ask::NewSetlist, "New setlist", ""),
            Line::Rename => {
                let name = info("name");
                self.ask(manage::Ask::RenameSetlist, "Setlist name", name.as_str().unwrap_or_default());
            }
            Line::Description => {
                let description = info("description");
                self.ask(manage::Ask::Description, "Setlist description", description.as_str().unwrap_or_default());
            }
            Line::Tags => {
                let tags = info("tags").as_array().map(|t| t.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                self.ask(manage::Ask::Tags, "Tags, separated by commas", &tags);
            }
            Line::Color => {
                let color = info("color");
                self.menu_for = manage::MenuFor::SetlistColor;
                self.menu = Some(("Color".into(), colors(color.as_str().unwrap_or_default()), 0));
            }
            Line::Duplicate => {
                let id = info("id");
                self.out.push((Request::Copy, "library.copy", json!({"id": id})));
            }
            Line::Export => self.open_export(),
            Line::Import => {
                self.close_panel();
                self.import = true; // the Library's own flow, which the shell opens
            }
            Line::Delete => {
                let name = info("name");
                self.notice = Some((format!("Delete {}?", titled(name.as_str().unwrap_or_default())), "The setlist is removed. Its Performances stay in the library.".into(), vec!["Delete".into(), "Cancel".into()]));
                self.notice_for = Some(manage::Sure::DeleteSetlist);
            }
            Line::Close => self.close_panel(),
        }
    }

    /// The selected bank deleted; one holding slots is asked about first.
    fn delete_bank_asked(&mut self) {
        let Some(s) = self.setlist.as_ref() else { return };
        let n = s.pages[self.page].slots.len();
        if n == 0 {
            return self.delete_bank();
        }
        self.notice = Some((format!("Delete {}?", bank_name(s, self.page)), format!("Its {n} slot{} leave the setlist. The Performances stay in the library.", if n == 1 { "" } else { "s" }), vec!["Delete".into(), "Cancel".into()]));
        self.notice_for = Some(manage::Sure::DeleteBank);
    }

    /// The selected bank changes places with the bank `to`, beside it.
    fn move_bank(&mut self, to: usize) {
        let from = self.page;
        self.save("Bank moved.", |d| {
            manage::pages(d).swap(from, to);
            Some((to, 0))
        });
    }

    /// The display mode `by` places on (the three modes in order, wrapping).
    fn cycle_display(&mut self, by: i64) {
        let Some(s) = self.setlist.as_ref() else { return };
        let now = MODES.iter().position(|m| *m == s.doc["display"]["mode"].as_str().unwrap_or("grid")).unwrap_or(2) as i64;
        let mode = MODES[(now + by).rem_euclid(MODES.len() as i64) as usize];
        self.save("Display saved.", |d| {
            d["display"]["mode"] = json!(mode);
            None
        });
    }

    /// The grid's columns or rows, whichever the cursor is on, `by` steps, held between 1 and 8; `wrap` (ENTER or a tap, which
    /// only step up) goes from 8 back to 1.
    fn change_side(&mut self, by: i64, wrap: bool) {
        let Some(s) = self.setlist.as_ref() else { return };
        let (key, now) = if self.panel_on == Line::Columns { ("columns", i64::from(s.columns)) } else { ("rows", i64::from(s.rows)) };
        let to = if wrap { (now - 1 + by).rem_euclid(MAX_SIDE) + 1 } else { (now + by).clamp(1, MAX_SIDE) };
        if to != now {
            self.save("Display saved.", |d| {
                d["display"][key] = json!(to);
                None
            });
        }
    }
}

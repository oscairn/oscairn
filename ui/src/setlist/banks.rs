// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Setlist's banks screen (issue #353): the setlist bar's Edit in editor mode opens it. The banks are listed on the
//! left with the buttons under them (Add, Delete, Move up, Move down), and the selected bank's name and the display
//! settings (the mode, the columns and the rows, one setting for the whole setlist, as the format stores them) on the
//! right. One cursor over the rows: the dial and the arrows move it, ENTER and a tap press the row under it, and EXIT
//! leaves the screen. Every change saves the whole document as the editor bar's edits do.

use super::*;

/// The banks screen's rows: the banks (kind 0), the buttons under them (kind 1), the settings (kind 2).
const BANK: i32 = 0;
const BUTTON: i32 = 1;
const SETTING: i32 = 2;

/// The buttons under the banks, in order.
const ADD: &str = "Add bank";
const DELETE: &str = "Delete bank";
const UP: &str = "Move up";
const DOWN: &str = "Move down";
const DONE: &str = "Done";

/// The settings, in order: the bank's name, the display mode, the columns and the rows.
const NAME: &str = "Name";
const DISPLAY: &str = "Display";
const COLUMNS: &str = "Columns";
const ROWS: &str = "Rows";

/// The display modes, as the format stores them (docs/setlist-format.md).
const MODES: [&str; 3] = ["list", "scroll", "grid"];

/// The most columns or rows a grid has (docs/setlist-format.md).
const MAX_SIDE: i32 = 8;

impl Screen {
    pub fn banks_open(&self) -> bool {
        self.banks
    }

    /// The banks screen: the cursor on the bank shown.
    pub(super) fn open_banks(&mut self) {
        if self.setlist.is_none() {
            return;
        }
        self.banks = true;
        self.bank_at = self.page;
        self.ed = self.ed.clear();
        self.slots = self.slots.clear();
        self.bar = self.bar.clear();
        self.touched = 0;
        self.bank_row = Cursor::new(self.bank_rows().len(), self.bank_rows().len()).to(self.bank_at);
        self.show();
    }

    pub fn leave_banks(&mut self) {
        self.banks = false;
        self.bank_row = self.bank_row.clear();
        self.show();
    }

    /// The banks screen's rows: the banks by name, the buttons, the settings with their values.
    pub(super) fn bank_rows(&self) -> Vec<BankRow> {
        let Some(s) = self.setlist.as_ref() else { return vec![] };
        let at = self.bank_row.at;
        let mut rows: Vec<BankRow> = (0..s.pages.len())
            .map(|i| BankRow { text: bank_name(s, i).into(), cursor: at == Some(i), kind: BANK, index: i as i32 })
            .collect();
        let first = rows.len();
        let buttons = [ADD, DELETE, UP, DOWN, DONE];
        rows.extend(buttons.iter().enumerate().map(|(i, text)| BankRow { text: (*text).into(), cursor: at == Some(s.pages.len() + i), kind: BUTTON, index: i as i32 }));
        let name = bank_name(s, self.bank_at.min(s.pages.len() - 1));
        let display = &s.doc["display"];
        let mode = display["mode"].as_str().unwrap_or("grid");
        let settings = [
            (NAME, name),
            (DISPLAY, mode.to_string()),
            (COLUMNS, s.columns.to_string()),
            (ROWS, s.rows.to_string()),
        ];
        rows.extend(settings.iter().enumerate().map(|(i, (text, value))| BankRow {
            text: format!("{}: {}", text, value).into(),
            cursor: at == Some(first + buttons.len() + i),
            kind: SETTING,
            index: i as i32,
        }));
        rows
    }

    pub(super) fn show_banks(&self, state: &SetlistState) {
        state.set_banks(self.banks);
        state.set_bank_count(self.setlist.as_ref().map_or(0, |s| s.pages.len()) as i32);
        update(&self.bank_rows, self.bank_rows());
    }

    /// The cursor by `by`, over the rows, no wrap.
    pub(super) fn move_banks(&mut self, by: i64) {
        self.touched = 0;
        let count = self.bank_rows().len();
        self.bank_row = Cursor { count, ..self.bank_row }.moved(by);
    }

    /// ENTER or a tap on the row under the cursor.
    pub(super) fn press_banks(&mut self) {
        let Some(at) = self.bank_row.at else { return };
        let count = self.setlist.as_ref().map_or(0, |s| s.pages.len());
        match at {
            i if i < count => {
                self.bank_at = i;
                self.page = i;
                self.slots = Cursor::new(0, 1);
                self.scroll = Cursor::default();
            }
            i if i == count => self.add_bank(),
            i if i == count + 1 => self.delete_selected_bank(),
            i if i == count + 2 => self.move_bank(-1),
            i if i == count + 3 => self.move_bank(1),
            i if i == count + 4 => self.leave_banks(),
            i if i == count + 5 => {
                let name = self.setlist.as_ref().map_or(String::new(), |s| s.pages[self.bank_at.min(s.pages.len() - 1)].name.clone());
                self.ask(manage::Ask::RenameBank, "Bank name", &name);
            }
            i if i == count + 6 => self.cycle_display(1),
            i if i == count + 7 => self.change_side(true, 1, true),
            i if i == count + 8 => self.change_side(false, 1, true),
            _ => self.leave_banks(),
        }
    }

    /// A tap on the banks screen's row `row`.
    pub fn tap_bank(&mut self, row: usize) {
        self.bank_row = Cursor { count: self.bank_rows().len(), ..self.bank_row }.to(row);
        self.press_banks();
        self.show();
    }

    /// Left and right change the setting under the cursor.
    pub(super) fn adjust_banks(&mut self, by: i64) {
        let count = self.setlist.as_ref().map_or(0, |s| s.pages.len());
        match self.bank_row.at {
            Some(i) if i == count + 6 => self.cycle_display(by),
            Some(i) if i == count + 7 => self.change_side(true, by, false),
            Some(i) if i == count + 8 => self.change_side(false, by, false),
            _ => {}
        }
    }

    /// A bank added after the selected one.
    fn add_bank(&mut self) {
        let Some(s) = self.setlist.as_ref() else { return };
        if s.pages.len() >= manage::MAX_BANKS {
            return self.say("A setlist has at most 100 banks.");
        }
        let at = self.bank_at + 1;
        self.save("Bank added.", |d| {
            manage::pages(d).insert(at, json!({"name": "", "slots": []}));
            Some((at, 0))
        });
    }

    /// The selected bank deleted; one holding slots is asked about first.
    pub(super) fn delete_selected_bank(&mut self) {
        let Some(s) = self.setlist.as_ref() else { return };
        if s.pages.len() <= 1 {
            return self.say("A setlist keeps at least one bank.");
        }
        let page = self.bank_at;
        if s.pages[page].slots.is_empty() {
            return self.remove_bank(page);
        }
        let name = bank_name(s, page);
        let n = s.pages[page].slots.len();
        self.notice = Some((format!("Delete {name}?"), format!("Its {n} slot{} leave the setlist. The Performances stay in the library.", if n == 1 { "" } else { "s" }), vec!["Delete".into(), "Cancel".into()]));
        self.notice_for = Some(manage::Sure::DeleteBank);
    }

    pub(super) fn remove_bank(&mut self, page: usize) {
        self.save("Bank deleted.", |d| {
            manage::pages(d).remove(page);
            Some((page, 0)) // shown clamped to the last bank
        });
    }

    /// The selected bank `by` places earlier (-1) or later (1).
    fn move_bank(&mut self, by: i64) {
        let Some(s) = self.setlist.as_ref() else { return };
        let from = self.bank_at;
        let to = if by < 0 { from.checked_sub(1) } else { Some(from + 1).filter(|n| *n < s.pages.len()) };
        let Some(to) = to else { return };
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

    /// The grid's columns (`columns` true) or rows, `by` steps, held between 1 and 8; `wrap` (ENTER or a tap, which only
    /// step up) goes from 8 back to 1.
    fn change_side(&mut self, columns: bool, by: i64, wrap: bool) {
        let Some(s) = self.setlist.as_ref() else { return };
        let key = if columns { "columns" } else { "rows" };
        let now = i64::from(if columns { s.columns } else { s.rows });
        let to = if wrap { (now - 1 + by).rem_euclid(MAX_SIDE as i64) + 1 } else { (now + by).clamp(1, MAX_SIDE as i64) };
        if to == now {
            return;
        }
        self.save("Display saved.", |d| {
            d["display"][key] = json!(to);
            None
        });
    }
}
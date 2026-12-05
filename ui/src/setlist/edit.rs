// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Setlist's editor mode (issue #353): the top bar's Edit turns it on, the editor bar shows along the bottom, and a tap or
//! ENTER on a slot selects it instead of opening its Performance. An empty slot opens the Performance picker (the list the
//! Manage menu's "Add a Performance" offers) and takes the one chosen; a filled one is deleted (made empty), moved or copied:
//! Move and Copy armed, the next slot chosen (also on another bank) takes it, a taken slot swaps for Move and is replaced for
//! Copy only after a question. Color and Title change the slot itself. Edits save the whole document as Manage's do.
//! Not built yet: the Library-like picker (#353).

use super::*;
use crate::library::setlist::MAX_SLOTS;

/// The editor bar's stops: Add slot, Delete, Move, Copy, Color, Title, Done.
pub const STOPS: usize = 7;

impl Screen {
    /// The slot an edit acts on, as its index in the setlist: the one under the cursor, else the last one selected, in the
    /// bank shown (a bank turn leaves the last one behind).
    pub(super) fn target_index(&self) -> Option<usize> {
        let s = self.setlist.as_ref()?;
        self.slots.at.map(|a| s.first(self.page) + a).or_else(|| self.picked()).filter(|i| *i < s.count())
    }

    pub fn toggle_editor(&mut self) {
        if self.editing {
            self.leave_editor();
        } else if self.setlist.is_some() {
            self.editing = true;
            self.touched = 1;
        }
        self.show();
    }

    pub fn editing(&self) -> bool {
        self.editing
    }

    /// EXIT in editor mode leaves an armed Move or Copy, then editor mode.
    pub fn back_editor(&mut self) {
        if self.moving.take().is_none() && self.copying.take().is_none() {
            self.leave_editor();
        }
        self.show();
    }

    pub(super) fn leave_editor(&mut self) {
        self.editing = false;
        self.moving = None;
        self.copying = None;
        self.add_at = None;
        self.ed = self.ed.clear();
        if self.touched == 2 {
            self.touched = 1;
        }
    }

    pub(super) fn show_editor(&self, state: &SetlistState) {
        state.set_editing(self.editing);
        let target = self.target_index().and_then(|i| self.setlist.as_ref()?.slot(i));
        let filled = target.is_some_and(|t| !t.empty);
        let count = self.setlist.as_ref().map_or(0, |s| s.count());
        let stop = |i: usize, text: &str, enabled: bool| BarStop { text: text.into(), drop: false, enabled, cursor: self.ed.at == Some(i) };
        let stops = if self.editing {
            vec![
                stop(0, "Add slot", count < MAX_SLOTS),
                stop(1, "Delete", target.is_some()),
                stop(2, if self.moving.is_some() { "Moving..." } else { "Move" }, filled || self.moving.is_some()),
                stop(3, if self.copying.is_some() { "Copying..." } else { "Copy" }, filled || self.copying.is_some()),
                stop(4, "Color", filled),
                stop(5, "Title", filled),
                stop(6, "Done", true),
            ]
        } else {
            vec![]
        };
        update(&self.editor, stops);
    }

    pub(super) fn move_editor(&mut self, by: i64) {
        self.touched = 2;
        if by < 0 && self.ed.at == Some(0) {
            // Up out of the bar: back to the selected slot.
            self.ed = self.ed.clear();
            self.touched = 1;
            let first = self.setlist.as_ref().map_or(0, |s| s.first(self.page));
            let count = self.setlist.as_ref().map_or(0, |s| s.pages[self.page].slots.len());
            let at = self.target_index().and_then(|i| i.checked_sub(first)).unwrap_or(0);
            self.slots = Cursor { count, ..self.slots }.to(at);
            return;
        }
        self.ed = if self.ed.at.is_none() { self.ed.to(0) } else { self.ed.moved(by) };
    }

    /// A slot chosen in editor mode (a tap, or ENTER with `enter`): it takes an armed Move or Copy, an empty one opens the
    /// picker, a filled one is only selected (ENTER then goes on to the editor bar).
    pub(super) fn edit_slot(&mut self, index: usize, enter: bool) {
        let Some(s) = self.setlist.as_ref() else { return };
        let Some((page, slot)) = s.find(index) else { return };
        let (at, empty) = (index - s.first(page), slot.empty);
        if let Some(from) = self.moving.take() {
            return self.move_slot(from, index);
        }
        if let Some(from) = self.copying.take() {
            return self.copy_slot(from, index);
        }
        if empty {
            return self.picker(page, at);
        }
        if enter {
            self.touched = 2;
            self.slots = self.slots.clear();
            self.ed = self.ed.to(1);
        }
    }

    /// The Performances offered for the empty slot `at` of `page`.
    fn picker(&mut self, page: usize, at: usize) {
        if self.performances.is_empty() {
            return self.say("There are no Performances in the library to add.");
        }
        self.add_at = Some((page, at));
        let mut all: Vec<(&String, &Performance)> = self.performances.iter().collect();
        all.sort_by(|a, b| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()).then(a.0.cmp(b.0)));
        self.offered = all.iter().map(|p| p.0.clone()).collect();
        let items = all.iter().enumerate().map(|(i, p)| Item::choice(if p.1.name.is_empty() { "Untitled" } else { p.1.name.as_str() }, i)).collect();
        self.menu_for = manage::MenuFor::Offered;
        self.menu = Some(("Add a Performance".into(), items, 0));
    }

    /// The slot `from` to `to`; a taken target swaps with it, an empty one takes it and leaves its own empty.
    fn move_slot(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        let Some(s) = self.setlist.as_ref() else { return };
        let (Some((p1, _)), Some((p2, _))) = (s.find(from), s.find(to)) else { return };
        let (i1, i2) = (from - s.first(p1), to - s.first(p2));
        self.save("Slot moved.", |d| {
            let (a, b) = (manage::slots(d, p1)[i1].clone(), manage::slots(d, p2)[i2].clone());
            manage::slots(d, p1)[i1] = b;
            manage::slots(d, p2)[i2] = a;
            Some((p2, i2))
        });
    }

    /// The slot `from` copied to `to`: the original stays as it is, an empty target takes the copy, a taken one is replaced
    /// only after a question (nothing is swapped back).
    fn copy_slot(&mut self, from: usize, to: usize) {
        if from == to {
            return;
        }
        let Some(s) = self.setlist.as_ref() else { return };
        let (Some((p1, _)), Some((p2, _))) = (s.find(from), s.find(to)) else { return };
        let (i1, i2) = (from - s.first(p1), to - s.first(p2));
        if s.slot(to).is_some_and(|t| t.empty) {
            return self.copy_into(p1, i1, p2, i2);
        }
        let name = self.title(to);
        self.notice = Some((format!("Replace {name}?"), "The slot there is replaced by the copy. The original stays.".into(), vec!["Copy".into(), "Cancel".into()]));
        self.notice_for = Some(manage::Sure::ReplaceSlot(from, to));
    }

    /// The copy itself, once a taken target has been agreed to.
    pub(super) fn copy_into(&mut self, p1: usize, i1: usize, p2: usize, i2: usize) {
        self.save("Slot copied.", |d| {
            let slot = manage::slots(d, p1)[i1].clone();
            manage::slots(d, p2)[i2] = slot;
            Some((p2, i2))
        });
    }

    /// A press on the editor bar's stop `stop`.
    pub(super) fn press_editor(&mut self, stop: usize) {
        let Some(s) = self.setlist.as_ref() else { return };
        let target = self.target_index().and_then(|i| s.find(i).map(|(p, x)| (i, p, i - s.first(p), x.empty)));
        let (page, count) = (self.page, s.count());
        let at = s.pages[page].slots.len();
        match (stop, target) {
            (0, _) if count < MAX_SLOTS => {
                self.save("Empty slot added.", |d| {
                    manage::slots(d, page).push(Value::Null);
                    Some((page, at))
                });
            }
            // A filled slot is emptied (the others keep their numbers); an empty one, such as one just added, is removed.
            (1, Some((_, p, i, empty))) => {
                self.moving = None;
                self.copying = None;
                self.save(if empty { "Slot deleted." } else { "Slot emptied." }, |d| {
                    let list = manage::slots(d, p);
                    if !empty {
                        list[i] = Value::Null;
                        return Some((p, i));
                    }
                    list.remove(i);
                    (!list.is_empty()).then(|| (p, i.min(list.len() - 1)))
                });
            }
            (2, _) if self.moving.is_some() => self.moving = None,
            (2, Some((index, _, _, false))) => {
                self.copying = None;
                self.moving = Some(index);
                self.say("Choose the slot to move it to.");
            }
            (3, _) if self.copying.is_some() => self.copying = None,
            (3, Some((index, _, _, false))) => {
                self.moving = None;
                self.copying = Some(index);
                self.say("Choose the slot to copy it to.");
            }
            (4, Some((index, _, _, false))) => {
                self.moving = None;
                self.copying = None;
                self.color_at = Some(index);
                self.menu_for = manage::MenuFor::SlotColor;
                self.menu = Some(("Color".into(), self.slot_colors(index), 0));
            }
            (5, Some((index, _, _, false))) => {
                self.moving = None;
                self.copying = None;
                self.color_at = Some(index);
                self.ask(manage::Ask::SlotTitle, "Slot title", &self.title(index));
            }
            (6, _) => self.leave_editor(),
            _ => {}
        }
        self.show();
    }

    /// The colors a slot can be given: None, then the nine (as the Manage menu's Color).
    fn slot_colors(&self, index: usize) -> Vec<Item> {
        let current = self.setlist.as_ref().and_then(|s| s.slot(index)).map_or("", |t| t.color.as_str());
        let mut colors = vec![Item::ticked("None", 0, current.is_empty())];
        colors.extend(crate::library::actions::COLORS.iter().enumerate().map(|(i, (name, hex))| Item::ticked(*name, i + 1, current == *hex)));
        colors
    }

    /// A color chosen for the slot the menu was opened for: the one named, or None for no color of its own.
    pub(super) fn slot_color(&mut self, row: usize) {
        let Some(index) = self.color_at.take() else { return };
        let Some(color) = (row == 0).then_some("").or_else(|| crate::library::actions::COLORS.get(row - 1).map(|c| c.1)) else { return };
        let Some(s) = self.setlist.as_ref() else { return };
        let Some((page, _)) = s.find(index) else { return };
        let at = index - s.first(page);
        self.save("Color saved.", |d| {
            manage::slots(d, page)[at]["color"] = json!(color);
            Some((page, at))
        });
    }

    /// A tap on the editor bar's stop.
    pub fn tap_editor(&mut self, stop: usize) {
        self.press_editor(stop);
    }
}

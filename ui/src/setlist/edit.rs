// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Setlist's editor mode (issue #353): the top bar's Edit turns it on, the editor bar shows along the bottom, and a tap or
//! ENTER on a slot selects it instead of opening its Performance. An empty slot opens the Performance picker (the Library over
//! the Setlist, library/pick.rs) and takes the one chosen; a filled one is deleted (made empty), moved or copied:
//! Move and Copy armed, the next slot chosen (also on another bank) takes it, a taken slot swaps for Move and is replaced for
//! Copy only after a question. Color and Title change the slot itself. An edit saves the whole document.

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
        if self.panel == Some(panel::Panel::Banks) {
            self.panel = None;
        }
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
        let stop = |i: usize, text: &str, enabled: bool| BarStop { text: text.into(), drop: false, enabled, cursor: self.ed.at == Some(i), icon: 0 };
        // Add, Delete and Copy are icons (#962); a Copy under way says so in words.
        let icon = |icon: i32, s: BarStop| BarStop { icon, ..s };
        let stops = if self.editing {
            vec![
                icon(1, stop(0, "Add slot", count < MAX_SLOTS)),
                icon(2, stop(1, "Delete", target.is_some())),
                stop(2, if self.moving.is_some() { "Moving..." } else { "Move" }, filled || self.moving.is_some()),
                icon(if self.copying.is_some() { 0 } else { 3 }, stop(3, if self.copying.is_some() { "Copying..." } else { "Copy" }, filled || self.copying.is_some())),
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
            self.add_at = Some((page, at));
            self.choose = true;
            return;
        }
        if enter {
            self.touched = 2;
            self.slots = self.slots.clear();
            self.ed = self.ed.to(1);
        }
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
                self.menu = Some(("Color".into(), colors(s.slot(index).map_or("", |t| t.color.as_str())), 0));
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

    /// A color chosen for the slot the menu was opened for: the one named, or None for no color of its own.
    pub(super) fn slot_color(&mut self, row: usize) {
        let Some(index) = self.color_at.take() else { return };
        let Some(color) = color_of(row) else { return };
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

    /// A slot of the view dragged by its grip onto the slot `to` of the view, or moved one place by its Up (`to` the row before)
    /// or Down (after) in editor mode (#962): Move's swap, the bank's slots only. An empty slot, or a place outside the bank,
    /// moves nothing.
    pub fn reorder_slot(&mut self, row: usize, to: i64) {
        let Some(s) = self.setlist.as_ref().filter(|_| self.editing) else { return };
        let (first, count) = (s.first(self.page), s.pages[self.page].slots.len() as i64);
        let (from, to) = (self.slots.first as i64 + row as i64, self.slots.first as i64 + to);
        if from >= count || to < 0 || to >= count || s.find(first + from as usize).is_none_or(|(_, slot)| slot.empty) {
            return;
        }
        (self.moving, self.copying) = (None, None);
        self.touched = 1;
        self.move_slot(first + from as usize, first + to as usize);
        self.show();
    }
}

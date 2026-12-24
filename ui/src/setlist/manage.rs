// SPDX-License-Identifier: AGPL-3.0-or-later
//! How the Setlist app changes a setlist (issue #41): an edit changes the document the engine gave (`Setlist::doc`) and
//! saves it whole with `setlists.save`, then the setlists are read again and the one saved shown, the cursor where the edit
//! left it. Names and tags are asked on the keyboard, a delete is confirmed. What asks for them: the chooser and the banks
//! screen (panel.rs) and the editor bar (edit.rs).

use super::*;
use crate::library::actions::tags_from;
use crate::library::setlist::new_document;

/// What the menu on screen is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MenuFor {
    Banks,
    /// The colors offered for the setlist (the chooser's Color).
    SetlistColor,
    /// The colors offered for a slot (the editor bar's Color).
    SlotColor,
    /// The file chooser, open to export the setlist (the Library's, setlist.rs `choose_files`).
    Files,
}

/// What the keyboard is asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    NewSetlist,
    RenameSetlist,
    Tags,
    Description,
    RenameBank,
    /// A slot's title (the editor bar's Title).
    SlotTitle,
    /// A file's name, in the file chooser.
    FileName,
    /// The number of the slot to open (recall.rs).
    Number,
}

/// What a question is about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sure {
    DeleteSetlist,
    DeleteBank,
    /// A copy onto a taken slot (the editor bar's Copy).
    ReplaceSlot(usize, usize),
}

/// The most banks a setlist holds (docs/setlist-format.md).
pub(super) const MAX_BANKS: usize = 100;

pub(super) fn pages(doc: &mut Value) -> &mut Vec<Value> {
    doc["pages"].as_array_mut().expect("a setlist the screen shows has pages")
}

pub(super) fn slots(doc: &mut Value, page: usize) -> &mut Vec<Value> {
    pages(doc)[page]["slots"].as_array_mut().expect("a bank has slots")
}

impl Screen {
    /// The edit made to a copy of the document and saved; `place` is where the cursor goes when it is shown again.
    pub(super) fn save(&mut self, said: impl Into<String>, edit: impl FnOnce(&mut Value) -> Option<(usize, usize)>) {
        let Some(s) = self.setlist.as_ref() else { return };
        // Remember the slot `current` steps from, and what the slot opening and the one waiting pointed at, to follow them
        // (their Performances) once the edit is read again.
        self.slot_was = self.current.and_then(|i| s.slot(i)).map(|x| x.id.clone());
        self.opening_was = self.opening_at().and_then(|i| s.slot(i)).map(|x| x.id.clone());
        self.queued_was = self.queued.and_then(|i| s.slot(i)).map(|x| x.id.clone());
        let mut doc = s.doc.clone();
        let place = edit(&mut doc);
        self.out.push((Request::Save(said.into(), place), "setlists.save", json!({"setlist": doc})));
    }

    /// The cursor where the edit saved left it, once the setlist is read again.
    pub(super) fn place(&mut self) {
        let Some((page, at)) = self.pending.take() else { return };
        let Some(s) = self.setlist.as_ref() else { return };
        self.page = page.min(s.pages.len() - 1);
        let count = s.pages[self.page].slots.len();
        self.slots = Cursor::new(count, self.slots.per_page);
        self.scroll = Cursor::default();
        if count > 0 {
            self.slots = self.slots.to(at.min(count - 1));
        }
        self.touched = 1;
        self.bar = self.bar.clear();
    }

    /// A color chosen for the setlist.
    pub(super) fn setlist_color(&mut self, row: usize) {
        let Some(color) = color_of(row) else { return };
        self.save("Color saved.", |d| {
            d["info"]["color"] = json!(color);
            None
        });
    }

    /// The Performance chosen in the Library for the empty slot that asked for one; none: the slot stays empty.
    pub fn performance_chosen(&mut self, chosen: Option<(String, String)>) {
        let (Some((p, i)), Some((id, name))) = (self.add_at.take(), chosen) else { return };
        // Another client may have changed the setlist meanwhile.
        if !self.setlist.as_ref().and_then(|s| s.pages.get(p)?.slots.get(i)).is_some_and(|s| s.empty) {
            return self.say("That slot was changed meanwhile.");
        }
        if !self.performances.contains_key(&id) {
            self.ask_performances(); // it came to the library since the list was read
        }
        self.save(format!("{} added.", titled(&name)), |d| {
            slots(d, p)[i] = json!({"id": id, "name": name, "color": "", "label": ""});
            Some((p, i))
        });
    }

    pub(super) fn delete_bank(&mut self) {
        let page = self.page;
        self.save("Bank deleted.", |d| {
            pages(d).remove(page);
            Some((page, 0)) // shown clamped to the last bank
        });
    }

    pub(super) fn ask(&mut self, what: Ask, title: &str, text: &str) {
        self.asked = Some(what);
        self.prompt = Some((title.into(), text.into()));
    }

    /// The text typed for what was asked.
    pub fn entered(&mut self, text: &str) {
        let text = text.trim();
        match self.asked.take() {
            Some(Ask::Number) => self.number_entered(text),
            Some(Ask::NewSetlist) if text.is_empty() => self.say("A setlist needs a name."),
            Some(Ask::NewSetlist) => {
                let doc = new_document(text);
                self.out.push((Request::Save(format!("{text} made."), None), "setlists.save", json!({"setlist": doc})));
            }
            Some(Ask::RenameSetlist) => self.save("Name saved.", |d| {
                d["info"]["name"] = json!(text);
                None
            }),
            Some(Ask::Tags) => {
                let tags = tags_from(text);
                self.save("Tags saved.", |d| {
                    d["info"]["tags"] = json!(tags);
                    None
                });
            }
            Some(Ask::Description) => self.save("Description saved.", |d| {
                d["info"]["description"] = json!(text);
                None
            }),
            Some(Ask::RenameBank) => {
                let page = self.page;
                self.save("Bank renamed.", |d| {
                    pages(d)[page]["name"] = json!(text);
                    Some((page, 0))
                });
            }
            Some(Ask::SlotTitle) => {
                let Some(index) = self.color_at.take().filter(|i| self.setlist.as_ref().is_some_and(|s| s.slot(*i).is_some_and(|t| !t.empty))) else { return };
                let Some(s) = self.setlist.as_ref() else { return };
                let Some((page, _)) = s.find(index) else { return };
                let at = index - s.first(page);
                self.save("Title saved.", |d| {
                    manage::slots(d, page)[at]["label"] = json!(text);
                    Some((page, at))
                });
            }
            Some(Ask::FileName) => {
                // The file's name to save as: the chooser shows it so "Save here" writes it.
                if let Some(name) = (!text.is_empty()).then(|| text.to_string()) {
                    if let Some(f) = self.files.as_mut() {
                        f.name = name;
                    }
                }
                self.choose_files();
            }
            None => {}
        }
    }

    /// The keyboard closed with nothing typed.
    pub fn not_entered(&mut self) {
        self.asked = None;
        self.choose_files(); // the file chooser shows as it was
    }

    /// A question for the shell to open (taken).
    pub fn take_notice(&mut self) -> Option<(String, String, Vec<String>)> {
        self.notice.take()
    }

    /// The answer to a question: the first choice is the one asked about.
    pub fn noticed(&mut self, choice: Option<usize>) {
        let what = self.notice_for.take();
        if choice != Some(0) {
            return;
        }
        match (what, self.setlist.as_ref()) {
            (Some(Sure::DeleteSetlist), Some(s)) => {
                let (id, name) = (s.id.clone(), titled(&s.name).to_string());
                self.out.push((Request::Delete(name), "library.delete", json!({"id": id})));
            }
            (Some(Sure::DeleteBank), Some(_)) => self.delete_bank(),
            (Some(Sure::ReplaceSlot(from, to)), Some(s)) => {
                let (Some((p1, _)), Some((p2, _))) = (s.find(from), s.find(to)) else { return };
                let (i1, i2) = (from - s.first(p1), to - s.first(p2));
                self.copy_into(p1, i1, p2, i2);
            }
            _ => {}
        }
    }
}

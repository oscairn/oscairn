// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Setlist screen, from the prototype (branch experiment/rust-setlist) onto the shell: under
//! the top bar one row, the setlist bar (the setlist chooser's stop, a dropdown of the open
//! setlist's banks, its `pages`, then Previous and Next, which show the bank before or after and
//! open nothing), and under it the shown bank's slots over the whole width. One cursor: on the
//! bar's stops (the panel's pane 0) or on the slots (pane 1); the VALUE dial and the arrows walk
//! from one into the other. A setlist as docs/setlist-format.md has it (version 2); stepping to
//! the previous or next song (`step_by`: Play's buttons, the page keys) as
//! hosts/standalone/Setlist.cpp does it: slots numbered across pages, empty slots passed over,
//! a placeholder or a Performance not in the library stopped at. A slot asked for while another
//! opens opens next, the last one chosen winning (as the JUCE Engine queues library loads).
//! Slots scroll by the row, continuously: the cursor leaving the view scrolls it the least that shows its row whole.

mod ahead;
mod edit;
mod manage;
mod panel;
mod recall;

use crate::library::files;
use crate::menu::Item;
use crate::nav::{Action, Cursor};
use crate::{BarStop, SetlistState, Shell, SlotData};
use serde_json::{json, Value};
use slint::{Color, ComponentHandle, Model, ModelRc, VecModel};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Slot {
    pub empty: bool,
    pub id: String, // empty: a placeholder
    pub name: String,
    pub color: String,
    pub label: String,
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    pub name: String,
    pub slots: Vec<Slot>,
}

#[derive(Clone, Debug)]
pub struct Setlist {
    pub id: String,
    pub name: String,
    pub grid: bool, // display.mode grid; list and scroll show one column
    pub columns: u32,
    pub rows: u32,
    pub pages: Vec<Page>,
    /// The document as the engine gave it: an edit changes this and saves it whole, so what the screen does not show is kept.
    doc: Value,
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

impl Setlist {
    /// The document `setlists.get` returns. The engine has validated it; this only refuses
    /// what the screen cannot show.
    pub fn parse(doc: &Value) -> Result<Setlist, String> {
        if doc["format"] != "oscairn.setlist" || doc["version"] != 2 {
            return Err("not a version 2 setlist".into());
        }
        let display = &doc["display"];
        let side = |k: &str| display[k].as_u64().unwrap_or(1).clamp(1, 8) as u32;
        let slot = |x: &Value| match x {
            Value::Null => Slot { empty: true, ..Default::default() },
            x => Slot { empty: false, id: text(x, "id"), name: text(x, "name"), color: text(x, "color"), label: text(x, "label") },
        };
        let pages: Vec<Page> = doc["pages"]
            .as_array()
            .ok_or("no pages")?
            .iter()
            .map(|p| Page { name: text(p, "name"), slots: p["slots"].as_array().map(|s| s.iter().map(slot).collect()).unwrap_or_default() })
            .collect();
        if pages.is_empty() {
            return Err("no pages".into());
        }
        Ok(Setlist { id: text(&doc["info"], "id"), name: text(&doc["info"], "name"), grid: display["mode"] == "grid", columns: side("columns"), rows: side("rows"), pages, doc: doc.clone() })
    }

    pub fn count(&self) -> usize {
        self.pages.iter().map(|p| p.slots.len()).sum()
    }
    /// The slot index of a page's first slot.
    pub fn first(&self, page: usize) -> usize {
        self.pages.iter().take(page).map(|p| p.slots.len()).sum()
    }
    /// The page a slot is on, and the slot.
    pub fn find(&self, mut index: usize) -> Option<(usize, &Slot)> {
        for (n, p) in self.pages.iter().enumerate() {
            if index < p.slots.len() {
                return Some((n, &p.slots[index]));
            }
            index -= p.slots.len();
        }
        None
    }
    pub fn slot(&self, index: usize) -> Option<&Slot> {
        self.find(index).map(|f| f.1)
    }
    /// Where Previous (-1) or Next (+1) goes from `current`: the next slot that is not empty.
    pub fn step(&self, current: Option<usize>, by: i64) -> Option<usize> {
        let n = self.count() as i64;
        let mut i = match current {
            Some(c) => c as i64 + by,
            None if by > 0 => 0,
            None => n - 1,
        };
        while i >= 0 && i < n {
            if !self.slot(i as usize)?.empty {
                return Some(i as usize);
            }
            i += by;
        }
        None
    }
}

/// The setlist bar's stops, from the left: the setlist chooser, the banks' dropdown, Previous, Next.
const STOPS: usize = 4;

/// A setlist's or a Performance's name, or what stands for none.
fn titled(name: &str) -> &str {
    if name.is_empty() { "Untitled" } else { name }
}

/// The colors a setlist or a slot can be given: None, then the nine; the one it has ticked.
fn colors(now: &str) -> Vec<Item> {
    let mut items = vec![Item::ticked("None", 0, now.is_empty())];
    items.extend(crate::library::actions::COLORS.iter().enumerate().map(|(i, (name, hex))| Item::ticked(*name, i + 1, now == *hex)));
    items
}

/// The color of `colors`' row: none, or its hex.
fn color_of(row: usize) -> Option<&'static str> {
    row.checked_sub(1).map_or(Some(""), |i| crate::library::actions::COLORS.get(i).map(|c| c.1))
}

/// A bank's name as its dropdown says it: the page's own, or its number.
fn bank_name(s: &Setlist, page: usize) -> String {
    let name = &s.pages[page].name;
    if name.is_empty() { format!("Bank {}", page + 1) } else { name.clone() }
}

/// What the screen asks the engine, so its answer comes back to it.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Setlists,
    Get(String),
    Performances,
    /// setlists.save of an edit: what to say when it is saved, and the bank and slot the cursor goes to once it is read again.
    Save(String, Option<(usize, usize)>),
    /// library.copy of the setlist open.
    Copy,
    /// library.delete of the setlist open, with its name.
    Delete(String),
    /// library.export of the setlist open, to a file the file chooser chose.
    Export,
    /// A slot opened, by its index in the setlist.
    Load(usize),
    /// The neighbors loaded ahead, by their folders (ahead.rs).
    Prepare(Vec<String>),
    /// Which of these folders the engine holds ready.
    Warmth(Vec<String>),
    /// plugins.compatibilityReport: which library items can move to a newer version (RFC 0043 step 7).
    Compat,
    /// versions.plan or versions.move started: returns {job}.
    VersionStart,
    /// versions.job: polling a plan or move in progress.
    VersionPoll(u64),
}

/// A request to send: what it is for, its method and parameters.
pub type Out = (Request, &'static str, Value);

/// What the screen asks of the shell after an action.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    /// Cancel with no cursor: back Home.
    Back,
}

struct Performance {
    name: String,
    color: String,
    path: String,
}

pub struct Screen {
    ui: slint::Weak<Shell>,
    setlists: Vec<(String, String)>, // id, name
    bar: Cursor,                      // pane 0: the setlist bar's stops (`STOPS`)
    setlist: Option<Setlist>,
    performances: HashMap<String, Performance>,
    whole: bool, // every Performance listed: one not among them is missing
    page: usize,
    slots: Cursor, // pane 1, over the page's slots
    /// The view over the page's rows of slots, continuous (see `Cursor`); `slots.first` is its first row's first slot.
    scroll: Cursor,
    /// The pane the dial moves: the one the cursor is in (0 the setlist bar, 1 the slots, 2 the editor bar).
    touched: u8,
    /// Editor mode (issue #353): a slot is selected, not opened; the editor bar shows. `moving` and `copying` are the slot a
    /// Move or a Copy is armed on, `add_at` the empty slot the Performance picker is open for, `color_at` the slot the color
    /// menu or the title is open for, `ed` the editor bar's cursor.
    editing: bool,
    moving: Option<usize>,
    copying: Option<usize>,
    add_at: Option<(usize, usize)>,
    color_at: Option<usize>,
    ed: Cursor,
    editor: Rc<VecModel<BarStop>>,
    /// The banks screen or the setlist chooser, when open (panel.rs), the line its cursor is on, and its list's view.
    panel: Option<panel::Panel>,
    panel_on: panel::Line,
    panel_scroll: Cursor,
    panels: panel::Models,
    /// Import was pressed: the shell opens the Library's own flow. `stale`: what it brought is not read yet.
    import: bool,
    stale: bool,
    /// An empty slot waits for a Performance (`add_at`): the shell opens the Library to choose it.
    choose: bool,
    /// A list for the shell to open as the menu, and what it is for.
    menu: Option<(String, Vec<Item>, usize)>, // its title, its rows, the row the cursor starts on (the one chosen now)
    menu_for: manage::MenuFor,
    /// Text asked for on the keyboard (title, what it starts with), and what it is for.
    pub prompt: Option<(String, String)>,
    asked: Option<manage::Ask>,
    /// A question for the shell to open (title, message, choices), and what it is about.
    notice: Option<(String, String, Vec<String>)>,
    notice_for: Option<manage::Sure>,
    /// The slot an edit acts on when the cursor is not on one: the last the cursor or a tap was on.
    picked: Option<usize>,
    /// The setlist to open once the list of setlists is read again (one just made or copied), and the bank and slot to show.
    focus: Option<String>,
    pending: Option<(usize, usize)>,
    /// The slot stepped from (Play's Previous and Next): the one chosen here, or the first holding the engine's open
    /// Performance. Every slot holding the same Performance is marked as playing.
    current: Option<usize>,
    /// The slot `current` pointed at when the document was last saved (an edit), to follow it through the change.
    slot_was: Option<String>,
    /// What the slot opening (`opening_index`) and the one waiting (`queued`) pointed at when the document was last saved.
    opening_was: Option<String>,
    queued_was: Option<String>,
    /// The file chooser, open over the screen (a setlist being exported as a library item).
    files: Option<files::Files>,
    /// The folder the file chooser starts in (the user's Documents; tests set a folder).
    files_dir: Option<PathBuf>,
    /// The engine's open Performance (`performance.info`'s library `id`; empty: none from the library), once reported.
    open: Option<String>,
    opening: bool,
    /// The slot the engine is opening (`current` may already be a later one waiting).
    opening_index: Option<usize>,
    queued: Option<usize>,
    /// The device's BANK button was pressed: the next number is a bank's (recall.rs).
    bank_next: bool,
    ahead: ahead::Ahead,
    /// A load the engine refused as busy is to be asked again after `BUSY_RETRY` (the shell sets the timer).
    retry_wanted: bool,
    /// The lists were refused as busy: read again once the engine says it is over.
    reread_wanted: bool,
    stops: Rc<VecModel<BarStop>>,
    rows: Rc<VecModel<SlotData>>,
    state_file: Option<PathBuf>,
    restore: Option<(String, Option<usize>)>,
    /// Which library items can move to a newer plugin version (RFC 0043 step 7).
    upgrades: Vec<crate::library::version_plan::UpgradeInfo>,
    /// A version plan or move in progress.
    plan: Option<crate::library::version_plan::PlanCtx>,
    /// Requests for the shell to send.
    pub out: Vec<Out>,
    /// What it has to say (why a slot did not open, a refusal), for the shell to show.
    pub said: Option<String>,
}

/// The state the Setlist app keeps (AppData/oscairn.setlist/state.json):
/// the setlist open and the slot playing.
fn read_state(file: &std::path::Path) -> Option<(String, Option<usize>)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    Some((v["setlist"].as_str()?.to_string(), v["current"].as_u64().map(|c| c as usize)))
}

pub(crate) fn color(hex: &str) -> Option<Color> {
    let v = u32::from_str_radix(hex.strip_prefix('#').filter(|h| h.len() == 6)?, 16).ok()?;
    Some(Color::from_rgb_u8((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// `a` and `b` mixed `f` toward `b` (as Slint's `Color.mix`): `(1-f)*a + f*b`.
fn mix(a: Color, b: Color, f: f32) -> Color {
    let l = |c: u8| f32::from(c);
    Color::from_rgb_u8(
        (l(a.red()) * (1. - f) + l(b.red()) * f).round() as u8,
        (l(a.green()) * (1. - f) + l(b.green()) * f).round() as u8,
        (l(a.blue()) * (1. - f) + l(b.blue()) * f).round() as u8,
    )
}

/// A placeholder name's ink: the theme's secondary (muted) wherever it reads on the box (3 to 1, large text), else the
/// ink that does (white or black on the box), so a placeholder never relies on its color to be read.
pub(crate) fn placeholder_ink(fill: Color, muted: Color) -> Color {
    if crate::palette::contrast(muted, fill) >= 3. {
        muted
    } else {
        crate::theme::white_first(fill)
    }
}

/// Sets a model's rows to `want`, each row only if it changed (a cursor move sets two), rows added or dropped at the end:
/// a row's element lives on while the list scrolls, so a finger holding one keeps its grab as the view moves.
pub fn update<T: Clone + PartialEq + 'static>(model: &VecModel<T>, want: Vec<T>) {
    update_held(model, want, false);
}

/// `update` for a list that a finger may be `held` on while it scrolls: no row is dropped until it lets go, because the
/// row dropped may be the one it holds, and the drag would end there. The rows kept lie past the view's foot, so only a
/// list longer than its view may ask for it.
pub fn update_held<T: Clone + PartialEq + 'static>(model: &VecModel<T>, want: Vec<T>, held: bool) {
    let keep = if held { usize::MAX } else { want.len() };
    for (i, row) in want.into_iter().enumerate() {
        if i >= model.row_count() {
            model.push(row);
        } else if model.row_data(i).as_ref() != Some(&row) {
            model.set_row_data(i, row);
        }
    }
    while model.row_count() > keep {
        model.remove(model.row_count() - 1);
    }
}

impl Screen {
    pub fn new(window: &Shell, state_file: Option<PathBuf>) -> Screen {
        let stops = Rc::new(VecModel::default());
        let rows = Rc::new(VecModel::default());
        let state = window.global::<SetlistState>();
        state.set_bar(ModelRc::from(stops.clone()));
        state.set_slots(ModelRc::from(rows.clone()));
        let editor = Rc::new(VecModel::default());
        state.set_editor(ModelRc::from(editor.clone()));
        let restore = state_file.as_deref().and_then(read_state);
        Screen {
            ui: window.as_weak(),
            setlists: vec![],
            bar: Cursor::new(STOPS, STOPS),
            setlist: None,
            performances: HashMap::new(),
            whole: false,
            page: 0,
            slots: Cursor::new(0, 1),
            scroll: Cursor::default(),
            touched: 1,
            editing: false,
            moving: None,
            copying: None,
            add_at: None,
            color_at: None,
            ed: Cursor::new(edit::STOPS, edit::STOPS),
            editor,
            panel: None,
            panel_on: panel::Line::Close,
            panel_scroll: Cursor::default(),
            panels: panel::Models::new(window),
            stale: false,
            choose: false,
            menu: None,
            menu_for: manage::MenuFor::Banks,
            prompt: None,
            asked: None,
            notice: None,
            notice_for: None,
            picked: None,
            focus: None,
            pending: None,
            current: None,
            slot_was: None,
            opening_was: None,
            queued_was: None,
            files: None,
            files_dir: None,
            open: None,
            opening: false,
            opening_index: None,
            queued: None,
            bank_next: false,
            ahead: ahead::Ahead::default(),
            retry_wanted: false,
            reread_wanted: false,
            stops,
            rows,
            state_file,
            restore,
            upgrades: vec![],
            plan: None,
            out: vec![],
            said: None,
            import: false,
        }
    }

    /// Something to tell the musician: the shell says it where it says such things (the top bar, for a while).
    fn say(&mut self, text: impl Into<String>) {
        self.said = Some(text.into());
    }

    /// Connected: the setlists and the Performances read again.
    pub fn connected(&mut self) {
        self.opening = false;
        self.queued = None;
        self.retry_wanted = false;
        self.reread_wanted = false;
        self.ahead_connected();
        self.reread();
        self.out.push((Request::Compat, "plugins.compatibilityReport", json!({"open": false})));
    }

    fn ask_performances(&mut self) {
        self.out.push((Request::Performances, "library.query", json!({"kind": "performance", "limit": 1000})));
    }

    fn ask_setlists(&mut self) {
        self.out.push((Request::Setlists, "library.query", json!({"type": "oscairn.setlist", "limit": 1000})));
    }

    /// Shown: on the bank of the slot playing, if one is (an edit stays on its own); the views' sizes may have changed while it was not.
    pub fn shown(&mut self) {
        if let Some(page) = self.current_page().filter(|_| !self.editing) {
            self.show_bank(page);
        }
        self.read_import();
        self.show();
    }

    /// The window's view of it again (the panel's size changed).
    pub fn repaint(&mut self) {
        self.show();
    }

    /// After an import the lists may hold more: read again, once.
    fn read_import(&mut self) {
        if std::mem::take(&mut self.stale) {
            self.reread();
        }
    }

    fn current_page(&self) -> Option<usize> {
        self.setlist.as_ref()?.find(self.current?).map(|f| f.0)
    }

    /// The engine's open Performance (`performance.info`'s `id`), reported whenever it may have changed: the marks follow it.
    pub fn open_performance(&mut self, id: &str) {
        // Opened elsewhere (the Library, another client), not here, whose own load says so.
        let elsewhere = self.open.as_deref().is_some_and(|o| o != id) && !self.opening && self.queued.is_none();
        self.open = Some(id.to_string());
        self.follow();
        if elsewhere {
            self.switched();
        }
        self.show();
    }

    /// `current` onto the engine's open Performance: kept while its slot holds it, else the first slot that does, else
    /// none. Not while a slot opens here (the engine still has the one before).
    fn follow(&mut self) {
        let (Some(open), Some(s)) = (self.open.as_deref(), self.setlist.as_ref()) else { return };
        if self.opening || self.queued.is_some() {
            return;
        }
        let holds = |i: usize| s.slot(i).is_some_and(|x| !x.id.is_empty() && x.id == open);
        if self.current.is_some_and(holds) {
            return;
        }
        let now = (0..s.count()).find(|i| holds(*i));
        if now != self.current {
            self.current = now;
            self.keep();
        }
    }

    /// After an edit changed the document, `current` (the slot stepped from) follows the slot it pointed at when the
    /// edit began: if that slot is still in the setlist (its Performance), it moves to its new place; if the slot was
    /// removed, it goes to where the engine's open Performance is, else none. Without this, Previous/Next would step from a
    /// stale position until the engine happened to reassert the open Performance. The slot opening and the one waiting are
    /// indices too: they follow the slot they pointed at in the same way, or nothing opens or waits.
    fn remap(&mut self) {
        let (was, opening_was, queued_was) = (self.slot_was.take(), self.opening_was.take(), self.queued_was.take());
        let Some(s) = self.setlist.as_ref() else { return };
        let holds = |i: usize, id: &str| s.slot(i).is_some_and(|x| x.id == id);
        let at = |id: Option<String>| id.filter(|id| !id.is_empty()).and_then(|id| (0..s.count()).find(|i| holds(*i, &id)));
        if let Some(was) = was.filter(|was| !was.is_empty()) {
            if !self.current.is_some_and(|i| holds(i, &was)) {
                let mut now = at(Some(was));
                if now.is_none() {
                    now = self.open.as_deref().filter(|id| !id.is_empty()).and_then(|id| (0..s.count()).find(|i| holds(*i, id)));
                }
                if now != self.current {
                    self.current = now;
                    self.keep();
                }
            }
        }
        if opening_was.is_some() {
            self.opening_index = at(opening_was);
        }
        if queued_was.is_some() {
            self.queued = at(queued_was); // only after a save: a read with no edit leaves the slot waiting
        }
    }

    pub fn reply(&mut self, request: Request, result: Result<Value, crate::client::Error>) {
        if let Request::Prepare(folders) = &request {
            return self.prepared(folders, result);
        }
        let r = match result {
            Ok(r) => r,
            Err(e) => {
                match request {
                    Request::Load(i) if e.code == crate::client::BUSY => {
                        // Another client's long request: this one waits its turn, asked again in a moment, as a newer
                        // press would (the last chosen wins). It stays opening: the chip and the slot's bar stay.
                        self.queued = self.queued.or(Some(i));
                        self.retry_wanted = true;
                    }
                    Request::Load(_) => {
                        self.opening = false;
                        self.follow(); // the engine's Performance is still the one before
                        self.show();
                        self.say(format!("Did not open: {}", e.message));
                        if !self.next_queued() {
                            self.switched(); // the engine may have let the neighbors go before it failed
                        }
                    }
                    Request::Warmth(_) => {} // the marks stay as they were
                    Request::Setlists | Request::Performances if e.code == crate::client::BUSY => self.reread_wanted = true,
                    Request::VersionStart | Request::VersionPoll(_) => {
                        self.plan = None;
                        self.say(crate::client::refusal(&e));
                    }
                    Request::Compat => {} // the upgrades stay as they were
                    _ => {
                        self.pending = None;
                        self.focus = None;
                        if matches!(request, Request::Save(..)) {
                            // refused: the document is unchanged, so `current` and the slots opening and waiting stay where they are
                            (self.slot_was, self.opening_was, self.queued_was) = (None, None, None);
                        }
                        self.say(crate::client::refusal(&e));
                    }
                }
                return;
            }
        };
        match request {
            Request::Setlists => {
                self.setlists = r["items"].as_array().map(|items| items.iter().map(|i| (text(i, "id"), text(i, "name"))).collect()).unwrap_or_default();
                let open = self.focus.take().or_else(|| self.setlist.as_ref().map(|s| s.id.clone())).or(self.restore.as_ref().map(|r| r.0.clone()));
                let at = self.setlists.iter().position(|s| Some(&s.0) == open.as_ref()).unwrap_or(0);
                if self.setlists.is_empty() {
                    self.setlist = None; // the last one deleted
                    self.current = None;
                }
                self.open_setlist(at); // with none, the first stop says "No setlist"
                self.show();
            }
            Request::Performances => {
                let items = r["items"].as_array().cloned().unwrap_or_default();
                self.whole = r["total"].as_u64().unwrap_or(u64::MAX) <= items.len() as u64;
                self.performances = items.iter().map(|i| (text(i, "id"), Performance { name: text(i, "name"), color: text(i, "color"), path: text(i, "path") })).collect();
                self.ask_warmth_once();
                self.show();
            }
            Request::Get(id) => match Setlist::parse(&r["setlist"]) {
                Ok(s) => {
                    let other = self.setlist.as_ref().is_none_or(|o| o.id != s.id);
                    // Started again (a crash, the display handed back): the slot playing, marked, not opened.
                    let restored = self.restore.take().filter(|r| r.0 == s.id).and_then(|r| r.1).filter(|c| *c < s.count());
                    if other {
                        self.current = restored;
                        self.slots = Cursor::new(0, 1);
                        self.scroll = Cursor::default();
                    }
                    self.page = self.page.min(s.pages.len() - 1);
                    self.setlist = Some(s);
                    self.follow();
                    if !other {
                        self.remap(); // an edit: `current` follows the slot it pointed at through the change
                    }
                    if other {
                        self.page = self.current_page().unwrap_or(0);
                    }
                    self.place();
                    self.neighbors_read();
                    self.show();
                    self.keep();
                }
                Err(e) => self.say(format!("Cannot show setlist {id}: {e}")),
            },
            Request::Save(said, place) => {
                self.focus = r["id"].as_str().map(str::to_string);
                self.pending = place;
                self.say(said);
                self.ask_setlists();
            }
            Request::Copy => {
                self.focus = r["id"].as_str().map(str::to_string);
                self.say("Duplicated.");
                self.ask_setlists();
            }
            Request::Delete(name) => {
                self.say(format!("{name} deleted."));
                self.ask_setlists();
            }
            Request::Export => self.say("Exported."),
            Request::Load(_) => {
                if let Some(id) = self.opening_at().and_then(|i| self.setlist.as_ref()?.slot(i)).map(|s| s.id.clone()) {
                    self.open = Some(id); // before the engine's own report, which then is no switch made elsewhere
                }
                self.opening = false;
                if !self.next_queued() {
                    self.switched();
                }
                self.show();
            }
            Request::Warmth(folders) => self.warmth(&folders, &r),
            Request::Prepare(_) => {} // taken above
            Request::Compat => {
                self.upgrades = crate::library::version_plan::parse_compat(&r);
            }
            Request::VersionStart => {
                if let Some(job) = r["job"].as_u64() {
                    if let Some(plan) = self.plan.as_mut() {
                        plan.job = job;
                    }
                    self.out.push((Request::VersionPoll(job), "versions.job", json!({"job": job})));
                }
            }
            Request::VersionPoll(_) => self.version_polled(&r),
        }
    }

    /// Whether a busy load is to be asked again in `BUSY_RETRY` (taken: the shell sets the timer).
    pub fn take_retry(&mut self) -> bool {
        std::mem::take(&mut self.retry_wanted)
    }

    /// The engine's long request is over: the lists it refused meanwhile are read.
    pub fn busy_over(&mut self) {
        if std::mem::take(&mut self.reread_wanted) {
            self.reread();
        }
    }

    /// The timer: the load the engine refused is asked again, or the slot chosen since.
    pub fn retry(&mut self) {
        self.opening = false;
        if !self.next_queued() {
            self.show();
        }
    }

    /// The slot waiting while another opened, now.
    fn next_queued(&mut self) -> bool {
        match self.queued.take() {
            Some(next) => {
                self.go(next);
                true
            }
            None => false,
        }
    }

    /// The slot the engine is opening now (asked for, not answered).
    fn opening_at(&self) -> Option<usize> {
        self.opening_index.filter(|_| self.opening)
    }

    /// What is opening, for the top bar's loading chip: the slot's title.
    pub fn opening_name(&self) -> Option<String> {
        self.opening_at().map(|i| self.title(i))
    }

    fn opens(&self, index: usize) -> bool {
        let Some(slot) = self.setlist.as_ref().and_then(|s| s.slot(index)) else { return false };
        !slot.empty && !slot.id.is_empty() && (!self.whole || self.performances.contains_key(&slot.id))
    }

    fn title(&self, index: usize) -> String {
        let Some(slot) = self.setlist.as_ref().and_then(|s| s.slot(index)) else { return String::new() };
        if !slot.label.is_empty() {
            return slot.label.clone();
        }
        let name = self.performances.get(&slot.id).map(|p| p.name.as_str()).filter(|n| !n.is_empty()).unwrap_or(&slot.name);
        if name.is_empty() { "Untitled".into() } else { name.into() }
    }

    fn row(&self, index: usize, cursor: bool) -> SlotData {
        let Some(slot) = self.setlist.as_ref().and_then(|s| s.slot(index)) else { return SlotData::default() };
        let own = if slot.color.is_empty() { self.performances.get(&slot.id).map_or("", |p| p.color.as_str()) } else { &slot.color };
        let tint = color(own);
        let note = if slot.empty || self.opens(index) { "" } else if slot.id.is_empty() { "(placeholder)" } else { "(not in the library)" };
        let placeholder = !slot.empty && slot.id.is_empty();
        // A placeholder's name: the theme's secondary ink where that reads on its box, else the ink that does. The box and
        // the ink drawn are derived in setlist.slint so they follow a theme switch; this is the same reckoning.
        let ink = if placeholder {
            let (surface, muted, disabled) = self.ui.upgrade().map_or(
                (Color::default(), Color::default(), 1.),
                |u| {
                    let t = u.global::<crate::Theme>();
                    (t.get_surface(), t.get_muted(), t.get_disabled())
                }
            );
            let fill = mix(tint.unwrap_or(surface), surface, 1. - disabled);
            placeholder_ink(fill, muted)
        } else {
            tint.map(crate::theme::white_first).unwrap_or_default()
        };
        SlotData {
            number: self.number(index) as i32,
            title: self.title(index).into(),
            note: note.into(),
            tint: tint.unwrap_or_default(),
            tinted: tint.is_some(),
            ink,
            placeholder,
            empty: slot.empty,
            opens: self.opens(index),
            // Every slot holding the Performance playing (a song twice in the setlist is marked twice).
            playing: self.current == Some(index) || (!slot.id.is_empty() && self.playing() == Some(slot.id.as_str())),
            opening: self.opening_at() == Some(index),
            warm: self.is_warm(index),
            cursor,
            armed: self.moving == Some(index) || self.copying == Some(index),
        }
    }

    /// The slot `picked` points at, when it is in the bank shown: the last the cursor or a tap was on. A bank turn drops
    /// the cursor and leaves it behind, and nothing the screen does not show is acted on (issue #490).
    fn picked(&self) -> Option<usize> {
        let s = self.setlist.as_ref()?;
        let index = self.picked.filter(|i| *i < s.count())?;
        (s.find(index).map(|(p, _)| p) == Some(self.page)).then_some(index)
    }

    /// The window's view of it, each row set only when it changed.
    fn show(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let state = ui.global::<SetlistState>();
        // The setlist bar: the first two say what is open, then Edit (editor mode only), Previous and Next, which are off
        // at the first and last bank.
        let pages = self.setlist.as_ref().map_or(0, |s| s.pages.len());
        let open = self.setlist.as_ref().map(|s| titled(&s.name));
        let bank = self.setlist.as_ref().map_or(String::new(), |s| format!("{}  {}/{pages}", bank_name(s, self.page), self.page + 1));
        let stop = |i: usize, text: &str, drop: bool, enabled: bool| BarStop { text: text.into(), drop, enabled, cursor: self.bar.at == Some(i), icon: 0 };
        let mut stops = vec![
            stop(0, open.unwrap_or("No setlist"), true, true),
            stop(1, &bank, true, pages > 1),
        ];
        if self.editing {
            stops.push(stop(2, "Edit", false, self.setlist.is_some()));
        }
        stops.push(stop(self.stops() - 2, "Previous", false, self.page > 0));
        stops.push(stop(self.stops() - 1, "Next", false, self.page + 1 < pages));
        update(&self.stops, stops);
        state.set_bar_steps(if self.editing { 3 } else { 2 });
        self.show_editor(&state);
        self.show_panel(&ui);
        let Some(s) = self.setlist.as_ref() else {
            update(&self.rows, vec![]);
            state.set_count(0);
            state.set_view("".into());
            return;
        };
        state.set_name(if s.name.is_empty() { "Untitled".into() } else { s.name.as_str().into() });
        let page = &s.pages[self.page];
        state.set_grid(s.grid);
        state.set_columns(s.columns as i32);
        state.set_rows(s.rows as i32);
        let per_view = state.get_slots_per_view().max(1) as usize;
        // The view scrolls by the row (a grid's row is `columns` slots): continuously, the least that shows the cursor's row.
        let across = if s.grid { s.columns.max(1) as usize } else { 1 };
        let rows = page.slots.len().div_ceil(across);
        let down = (per_view / across).max(1);
        self.scroll = Cursor { at: self.slots.at.map(|a| a / across), ..self.scroll }.fitted(rows, down, state.get_rows_view().max(1) as usize);
        self.slots = Cursor { count: page.slots.len(), per_page: per_view, first: self.scroll.first * across, ..self.slots };
        if let Some(at) = self.slots.at {
            self.picked = Some(s.first(self.page) + at);
        }
        let shown_rows = self.scroll.range();
        let start = s.first(self.page) + shown_rows.start * across;
        let end = s.first(self.page) + page.slots.len().min(shown_rows.end * across);
        let rows: Vec<SlotData> = (start..end).map(|i| self.row(i, self.slots.at.map(|a| s.first(self.page) + a) == Some(i) || (self.editing && self.touched == 2 && self.target_index() == Some(i)))).collect();
        update_held(&self.rows, rows, state.get_held() && self.scroll.limit() > 0);
        state.set_count(page.slots.len() as i32);
        state.set_offset(self.scroll.offset() as i32);
        state.set_view(format!("{}–{} of {}", self.scroll.whole().start * across + 1, page.slots.len().min(self.scroll.whole().end * across), page.slots.len()).into());
    }

    fn keep(&self) {
        let (Some(file), Some(s)) = (self.state_file.as_ref(), self.setlist.as_ref()) else { return };
        let temporary = file.with_extension("json.new");
        let doc = json!({"setlist": s.id, "current": self.current.map_or(-1, |c| c as i64)}).to_string();
        let written = file.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(&temporary, doc).and_then(|_| std::fs::rename(&temporary, file)).is_ok();
        if !written {
            eprintln!("oscairn-ui: cannot keep the Setlist's state in {}", file.display());
        }
    }

    /// Opens the slot `index`: now, or once the one opening has (the last chosen wins).
    fn go(&mut self, index: usize) {
        let Some((page, slot)) = self.setlist.as_ref().and_then(|s| s.find(index)).map(|(p, s)| (p, s.clone())) else { return };
        if slot.empty {
            return;
        }
        if page != self.page {
            self.page = page;
            self.slots = Cursor::new(0, 1);
            self.scroll = Cursor::default();
        }
        if !self.opens(index) {
            let why = if slot.id.is_empty() { "is a placeholder: it has no Performance" } else { "is not in the library" };
            self.say(format!("{} {why}.", self.title(index)));
            self.show();
            return;
        }
        self.current = Some(index);
        self.keep();
        if self.opening {
            self.queued = Some(index);
            self.say(format!("{}. {} opens once the last one has.", self.number(index), self.title(index)));
        } else {
            self.queued = None;
            self.opening = true;
            self.opening_index = Some(index);
            self.out.push((Request::Load(index), "library.load", json!({"id": slot.id})));
        }
        self.show();
    }

    fn step(&mut self, by: i64) {
        if self.editing {
            return; // no sound changes while editing
        }
        if let Some(i) = self.setlist.as_ref().and_then(|s| s.step(self.current, by)) {
            self.go(i);
        }
    }

    fn open_setlist(&mut self, at: usize) {
        if let Some((id, _)) = self.setlists.get(at) {
            let id = id.clone();
            self.out.push((Request::Get(id.clone()), "setlists.get", json!({"id": id})));
        }
    }

    /// The slots' cursor by `by`, onto the setlist's next or last page past either end of this one; `joined` (the
    /// dial, the arrows): up out of the first bank's first slot onto the setlist bar's last stop. The bar's drops: one cursor.
    fn move_slots(&mut self, by: i64, joined: bool) {
        let Some(s) = self.setlist.as_ref() else { return };
        self.touched = 1;
        self.bar = self.bar.clear();
        let count = s.pages[self.page].slots.len() as i64;
        let at = self.slots.at.map(|a| a as i64);
        match at {
            Some(a) if a + by >= count && self.page + 1 < s.pages.len() => {
                self.page += 1;
                self.slots = Cursor { count: s.pages[self.page].slots.len(), ..self.slots }.to(0);
            }
            Some(a) if a + by < 0 && self.page > 0 => {
                self.page -= 1;
                let count = s.pages[self.page].slots.len();
                self.slots = Cursor { count, ..self.slots }.to(count.saturating_sub(1));
            }
            Some(a) if a + by >= count && joined && self.editing => {
                self.slots = self.slots.clear();
                self.touched = 2;
                self.ed = self.ed.to(0);
            }
            Some(a) if a + by < 0 && joined => {
                self.slots = self.slots.clear();
                self.touched = 0;
                self.bar = Cursor { count: self.stops(), ..self.bar }.to(self.stops() - 1);
            }
            _ => self.slots = Cursor { count: count as usize, ..self.slots }.moved(by),
        }
    }

    /// The setlist bar's cursor by `by` (the slots' drops: one cursor); `joined`: down past its last stop into the slots.
    fn move_bar(&mut self, by: i64, joined: bool) {
        if joined && by > 0 && self.bar.at == Some(self.stops() - 1) && self.setlist.is_some() {
            return self.move_slots(by, false);
        }
        self.touched = 0;
        self.slots = self.slots.clear();
        self.bar = Cursor { count: self.stops(), ..self.bar }.moved(by);
    }

    /// The bank shown: nothing opens and the slot playing stays (a slot opens when it is chosen).
    fn show_bank(&mut self, page: usize) {
        if page != self.page && self.setlist.as_ref().is_some_and(|s| page < s.pages.len()) {
            self.page = page;
            self.slots = Cursor::new(0, 1);
            self.scroll = Cursor::default();
        }
    }

    /// A finger drag or the scroll bar puts the view `offset` thousandths of a row from the top (issue #269); the cursor drops,
    /// as a finger scroll does.
    pub fn scroll_slots(&mut self, offset: usize) {
        self.scroll = self.scroll.scrolled(offset);
        self.slots = Cursor { at: None, ..self.slots };
        self.show();
    }

    /// DEC (-) and INC (+): the bank `by` before or after, as the bar's Previous and Next; stops at the ends, no wrap.
    pub fn turn_bank(&mut self, by: i32) {
        let last = self.setlist.as_ref().map_or(0, |s| s.pages.len() - 1) as i64;
        self.show_bank((self.page as i64 + i64::from(by)).clamp(0, last) as usize);
        self.show();
    }

    /// How many stops the setlist bar has: Edit, which opens the banks screen, is one more in editor mode.
    fn stops(&self) -> usize {
        if self.editing { STOPS + 1 } else { STOPS }
    }

    /// A press on a stop of the setlist bar: the setlist chooser, the banks' list for the shell to open, Edit's banks screen;
    /// Previous and Next show the bank before or after. A stop that is off does nothing.
    fn press(&mut self, stop: usize) {
        let pages = self.setlist.as_ref().map_or(0, |s| s.pages.len());
        match (stop, self.setlist.as_ref()) {
            (0, _) => self.open_panel(panel::Panel::Setlists),
            (1, Some(s)) if pages > 1 => {
                self.menu_for = manage::MenuFor::Banks;
                self.menu = Some(("Bank".into(), (0..pages).map(|i| Item::ticked(bank_name(s, i), i, i == self.page)).collect(), self.page));
            }
            (2, _) if self.editing => self.open_panel(panel::Panel::Banks),
            (2, _) if self.page > 0 => self.show_bank(self.page - 1),
            (3, _) if self.editing => self.show_bank(self.page.saturating_sub(1)),
            (3, _) => self.show_bank(self.page + 1),
            (4, _) => self.show_bank(self.page + 1),
            _ => {}
        }
    }

    /// A dropdown's list to open over the screen (taken: the shell opens it as the menu).
    pub fn take_menu(&mut self) -> Option<(String, Vec<Item>, usize)> {
        self.menu.take()
    }

    /// What was pressed in the menu: that bank is shown, that color given, that row of the file chooser.
    pub fn chosen(&mut self, id: usize) {
        match self.menu_for {
            manage::MenuFor::Banks => self.show_bank(id),
            manage::MenuFor::SetlistColor => self.setlist_color(id),
            manage::MenuFor::SlotColor => self.slot_color(id),
            manage::MenuFor::Files => self.files_press(id),
        }
        self.show();
    }

    /// Tests: the folder the file chooser starts in.
    #[cfg(test)]
    pub fn set_files_dir(&mut self, dir: PathBuf) {
        self.files_dir = Some(dir);
    }

    /// Export the setlist open: the file chooser (library/files.rs, as the Library's) asks where, then `library.export`
    /// writes it with every Performance its slots name.
    fn open_export(&mut self) {
        let Some(s) = self.setlist.as_ref() else { return };
        let (id, name) = (s.id.clone(), if s.name.is_empty() { "Untitled".to_string() } else { s.name.clone() });
        let dir = self.files_dir.clone().unwrap_or_else(|| files::start_dir(false));
        let after = files::After::ExportItem(id);
        let title = if name == "Untitled" { "Export setlist".to_string() } else { format!("Export {name}") };
        self.files = Some(files::Files::new(dir, files::Want::Save, "olib", &name, after, &title));
        self.choose_files();
    }

    /// The file chooser over the screen as a menu (its "Up", "Name" and "Save here" rows, then the folder's folders and files).
    fn choose_files(&mut self) {
        let Some(f) = self.files.as_ref() else { return };
        let items: Vec<Item> = f.rows().into_iter().enumerate().map(|(i, r)| Item::choice(r.label, i)).collect();
        self.menu_for = manage::MenuFor::Files;
        self.menu = Some((f.title.clone(), items, 0));
    }

    /// A row of the file chooser: a folder enters it, "Name" asks for it on the keyboard, "Save here" or a file chose the
    /// path and the setlist is exported to it.
    fn files_press(&mut self, row: usize) {
        let Some(mut f) = self.files.take() else { return };
        match f.press(row) {
            // A folder entered or a file's name taken: the chooser shows the folder's rows again.
            files::Pressed::Moved | files::Pressed::Named => {
                self.files = Some(f);
                self.choose_files();
            }
            files::Pressed::AskName => {
                let name = f.name.clone();
                self.files = Some(f);
                self.ask(manage::Ask::FileName, "The file's name", &name);
            }
            files::Pressed::Chosen(path) => {
                let files::After::ExportItem(id) = &f.after else { return };
                let id = id.clone();
                self.out.push((Request::Export, "library.export", json!({"id": id, "file": path.display().to_string()})));
            }
            files::Pressed::Nothing => {}
        }
    }

    /// Whether a bank lies before the one shown, and one after: the DEC and INC lamps.
    pub fn banks_around(&self) -> (bool, bool) {
        let pages = self.setlist.as_ref().map_or(0, |s| s.pages.len());
        (self.page > 0, self.page + 1 < pages)
    }

    /// The cursor is on the setlist bar's first stop: the dial moving up leaves for the top bar.
    pub fn at_top(&self) -> bool {
        self.bar.at == Some(0)
    }

    /// What the screen's first and last knobs do here (issue #473).
    pub fn knobs(&self) -> [&'static str; 2] {
        if self.panel_open() { ["↕"; 2] } else { ["↔", if self.setlist.is_some() { "↕" } else { "" }] }
    }

    /// A navigation action; Back for Cancel with no cursor.
    pub fn act(&mut self, action: Action) -> Outcome {
        if self.panel_act(action) {
            return Outcome::Stay;
        }
        let pane = |p: Option<u8>, touched: u8| p.map_or(touched, |p| p.min(1));
        match action {
            Action::Move { pane: p, by } => match pane(p, self.touched) {
                0 => self.move_bar(by as i64, p.is_none()),
                2 => self.move_editor(by as i64),
                _ => self.move_slots(by as i64, p.is_none()),
            },
            Action::Arrow { dy, dx: 0 } if self.ed.at.is_some() => self.move_editor(dy as i64),
            // As the JUCE Setlist: up and down move the cursor (along the setlist bar's stops, then the slots); left,
            // right and the page keys are the previous and next song (page turners and foot switches send them).
            Action::Arrow { dy, dx: 0 } if self.bar.at.is_some() => self.move_bar(dy as i64, true),
            Action::Arrow { dy, dx: 0 } => {
                let across = if self.setlist.as_ref().is_some_and(|s| s.grid) { self.setlist.as_ref().map_or(1, |s| s.columns as i64) } else { 1 };
                self.move_slots(dy as i64 * across, true);
            }
            Action::Arrow { dx, .. } | Action::Page(dx) => self.step(dx as i64),
            Action::End(by) => self.move_slots(by as i64 * 10_000, false),
            Action::Confirm(p) => match pane(p, self.touched) {
                0 => {
                    if let Some(at) = self.bar.at {
                        self.press(at);
                    }
                }
                2 => {
                    if let Some(at) = self.ed.at {
                        self.press_editor(at);
                    }
                }
                _ => {
                    if let (Some(at), Some(s)) = (self.slots.at, self.setlist.as_ref()) {
                        let index = s.first(self.page) + at;
                        if self.editing {
                            self.edit_slot(index, true);
                        } else {
                            self.go(index);
                        }
                    }
                }
            },
            Action::Reset => {}
            Action::Cancel(_) if self.editing => {
                self.back_editor();
            }
            Action::Cancel(_) => {
                if self.bar.at.is_none() && self.slots.at.is_none() {
                    return Outcome::Back;
                }
                self.bar = self.bar.clear();
                self.slots = self.slots.clear();
            }
        }
        self.show();
        Outcome::Stay
    }

    /// A tap on a slot of the view, or on a stop of the setlist bar: what Confirm does, the cursor gone.
    pub fn tap_slot(&mut self, row: usize) {
        self.bar = self.bar.clear();
        let Some(s) = self.setlist.as_ref() else { return };
        let index = s.first(self.page) + self.slots.first + row;
        self.picked = Some(index);
        if self.editing {
            self.touched = 1;
            self.ed = self.ed.clear();
            self.slots = self.slots.to(self.slots.first + row);
            self.edit_slot(index, false);
            self.show();
            return;
        }
        self.slots = self.slots.clear();
        self.go(index);
    }

    pub fn tap_stop(&mut self, stop: usize) {
        self.bar = self.bar.clear();
        self.slots = self.slots.clear();
        self.press(stop);
        self.show();
    }

    /// The previous (-1) or next (1) song of the setlist: Play's Previous and Next and its page keys.
    pub fn step_by(&mut self, by: i64) {
        self.step(by);
    }

    /// The screen's own actions the top bar carries: Play, which opens Play, Edit, and Update (when upgrades are available).
    pub fn bar_tools(&self) -> Vec<crate::topbar::Tool> {
        let mut edit = crate::topbar::Tool::new("Edit");
        edit.on = self.editing;
        let mut tools = vec![crate::topbar::Tool::new("Play"), edit];
        if !self.upgrades.is_empty() && self.setlist.is_some() {
            tools.push(crate::topbar::Tool::new("Update"));
        }
        tools
    }

    /// The Performance's library ID in the slot playing, as the JUCE Setlist sends it to Play.
    pub fn playing(&self) -> Option<&str> {
        self.setlist.as_ref()?.slot(self.current?).map(|s| s.id.as_str()).filter(|id| !id.is_empty())
    }

    /// The cursors drop when the screen goes, as on focus loss in the JUCE lists.
    pub fn hidden(&mut self) {
        self.leave_editor();
        self.panel = None;
        self.bar = self.bar.clear();
        self.slots = self.slots.clear();
        self.show();
    }

    /// Import was pressed (taken).
    pub fn take_import(&mut self) -> bool {
        self.stale |= self.import;
        std::mem::take(&mut self.import)
    }

    /// An empty slot waits for a Performance to be chosen (taken).
    pub fn take_choose(&mut self) -> bool {
        std::mem::take(&mut self.choose)
    }

    /// The setlists and the Performances read again.
    fn reread(&mut self) {
        self.ask_setlists();
        self.ask_performances();
    }

    /// Requests for the engine still to answer that the musician waits on: a slot opening.
    pub fn waits(request: &Request) -> bool {
        matches!(request, Request::Load(_) | Request::Get(_))
    }

    // ---- version plan (RFC 0043 step 7) ----

    /// The Update tool pressed: start a plan for the first upgradeable plugin, scoped to this setlist.
    pub fn update_tool(&mut self) {
        let Some(setlist) = self.setlist.as_ref() else { return };
        let Some(upgrade) = self.upgrades.first() else { return };
        let id = setlist.id.clone();
        use crate::library::version_plan;
        let params = version_plan::plan_params(upgrade, serde_json::json!({"setlist": id}));
        self.plan = Some(version_plan::PlanCtx {
            plugin: serde_json::json!({"format": &upgrade.format, "id": &upgrade.id, "version": &upgrade.version}),
            to: upgrade.to.clone(),
            name: upgrade.name.clone(),
            job: 0,
            phase: version_plan::Phase::Planning,
            movable: vec![],
            summary: version_plan::PlanSummary { sound_changes: upgrade.sound_changes.clone(), ..Default::default() },
        });
        self.out.push((Request::VersionStart, "versions.plan", params));
        self.say(format!("Checking {}...", upgrade.name));
        self.show();
    }

    fn version_polled(&mut self, result: &serde_json::Value) {
        use crate::library::version_plan;
        let Some(plan) = self.plan.as_mut() else { return };
        let action = match plan.phase {
            version_plan::Phase::Planning => version_plan::plan_reply(plan, result),
            version_plan::Phase::Moving => version_plan::move_reply(plan, result),
            _ => return,
        };
        match action {
            version_plan::PlanAction::Poll(job) => {
                self.out.push((Request::VersionPoll(job), "versions.job", serde_json::json!({"job": job})));
            }
            version_plan::PlanAction::ShowPlan(title, message, choices) => {
                self.notice = Some((title, message, choices));
                self.notice_for = Some(manage::Sure::VersionPlan);
            }
            version_plan::PlanAction::Done(msg) => {
                self.say(msg);
                self.plan = None;
            }
            version_plan::PlanAction::Failed(msg) => {
                self.say(msg);
                self.plan = None;
            }
        }
        self.show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Setlist {
        let doc: Value = serde_json::from_str(r##"{"format":"oscairn.setlist","version":2,"info":{"id":"s1","name":"Friday"},
            "display":{"mode":"grid","columns":4,"rows":3},
            "pages":[{"name":"Set 1","slots":[{"id":"a","name":"A","color":"#e5484d","label":""},null,{"id":"b","name":"B","color":"","label":"Opener"}]},
                     {"name":"Encore","slots":[null,{"id":"","name":"Piano","color":"","label":""}]}]}"##).unwrap();
        Setlist::parse(&doc).unwrap()
    }

    #[test]
    fn parses_pages_slots_empty_and_placeholders() {
        let s = sample();
        assert_eq!((s.name.as_str(), s.grid, s.columns, s.rows, s.pages.len(), s.count()), ("Friday", true, 4, 3, 2, 5));
        assert!(s.slot(1).unwrap().empty);
        assert_eq!(s.slot(2).unwrap().label, "Opener");
        assert!(s.slot(4).unwrap().id.is_empty() && !s.slot(4).unwrap().empty);
        assert_eq!((s.first(1), s.find(3).map(|f| f.0), s.find(5).map(|f| f.0)), (3, Some(1), None));
    }

    #[test]
    fn steps_skip_empty_slots_across_pages() {
        let s = sample();
        assert_eq!(s.step(None, 1), Some(0));
        assert_eq!(s.step(Some(0), 1), Some(2)); // over the empty slot
        assert_eq!(s.step(Some(2), 1), Some(4)); // across the page, over its empty first slot
        assert_eq!(s.step(Some(4), 1), None);
        assert_eq!(s.step(None, -1), Some(4));
        assert_eq!(s.step(Some(2), -1), Some(0));
        assert_eq!(s.step(Some(0), -1), None);
    }

    // What the engine should never send is shown as best it can be, never a panic.
    #[test]
    fn odd_documents_do_not_panic() {
        let odd: Value = serde_json::from_str(r#"{"format":"oscairn.setlist","version":2,"info":{},"display":{"columns":99},
            "pages":[{"slots":7},{"name":3,"slots":[null,null]},{"slots":[42,{"id":5}]}]}"#).unwrap();
        let s = Setlist::parse(&odd).unwrap();
        assert_eq!((s.columns, s.rows, s.count()), (8, 1, 4));
        assert_eq!(s.step(None, 1), Some(2)); // 42: a slot without an ID, a placeholder
        let empty: Value = serde_json::from_str(r#"{"format":"oscairn.setlist","version":2,"info":{},"display":{},"pages":[{"slots":[null]}]}"#).unwrap();
        let s = Setlist::parse(&empty).unwrap();
        assert_eq!((s.step(None, 1), s.step(None, -1), s.step(Some(0), 1)), (None, None, None));
        for bad in [r#"{"format":"oscairn.setlist","version":2,"info":{},"display":{},"pages":[]}"#, r#"null"#, r#"{"format":"oscairn.setlist","version":1}"#] {
            assert!(Setlist::parse(&serde_json::from_str(bad).unwrap()).is_err());
        }
    }

    /// A slot's or a Performance's color: #RRGGBB exactly, anything else not a color (drawn without one).
    #[test]
    fn color_is_exactly_six_hex_digits_after_the_hash() {
        for (hex, (r, g, b)) in [
            ("#3366cc", (51, 102, 204)),
            ("#000000", (0, 0, 0)),
            ("#ffffff", (255, 255, 255)),
            ("#FF00FF", (255, 0, 255)), // the hex digits are not case sensitive
        ] {
            let c = color(hex).unwrap();
            assert_eq!((c.red(), c.green(), c.blue()), (r, g, b), "{hex}");
        }
        for hex in ["", "3366cc", "#3366c", "#3366cc11", "#3366cG", "#gggggg"] {
            assert_eq!(color(hex), None, "{hex:?}");
        }
    }

    /// `a` and `b` mixed `f` toward `b`, as Slint's `Color.mix`: at 0 the first color, at 1 the second, halfway the middle.
    #[test]
    fn mix_moves_the_channels_halfway_between() {
        let (black, white, red, blue) = (Color::from_rgb_u8(0, 0, 0), Color::from_rgb_u8(255, 255, 255), Color::from_rgb_u8(255, 0, 0), Color::from_rgb_u8(0, 0, 255));
        assert_eq!(mix(red, blue, 0.), red);
        assert_eq!(mix(red, blue, 1.), blue);
        assert_eq!(mix(black, white, 0.5), Color::from_rgb_u8(128, 128, 128), "halfway is the middle of each channel");
        assert_eq!(mix(black, red, 0.5), Color::from_rgb_u8(128, 0, 0), "a channel the colors share stays put");
    }

    /// A placeholder name's ink: the theme's muted color wherever it reads on the box (3 to 1, large text), else the
    /// ink that does (white or black on the box), so a placeholder never relies on its color to be read.
    #[test]
    fn placeholder_ink_reads_on_the_box() {
        let (white, black) = (Color::from_rgb_u8(255, 255, 255), Color::from_rgb_u8(0, 0, 0));
        // Muted reads on a box of the other extreme (21 to 1): the muted ink is used, whichever way round.
        assert_eq!(placeholder_ink(white, black), black);
        assert_eq!(placeholder_ink(black, white), white);
        // Muted and the box are the same (1 to 1): the ink that reads on the box is used instead.
        assert_eq!(placeholder_ink(black, black), white);
        assert_eq!(placeholder_ink(white, white), black);
        // Whatever the box, the name reads on it (3 to 1, WCAG's threshold for large text).
        for fill in [black, white, Color::from_rgb_u8(229, 72, 77), Color::from_rgb_u8(255, 224, 130), Color::from_rgb_u8(51, 51, 51)] {
            let ink = placeholder_ink(fill, white);
            assert!(crate::palette::contrast(ink, fill) >= 3., "{fill:?}: {ink:?}");
        }
    }

    /// A bank without a name is offered as its number, so the dropdown always has something to say.
    #[test]
    fn a_bank_without_a_name_is_its_number() {
        let doc: Value = serde_json::from_str(r##"{"format":"oscairn.setlist","version":2,"info":{},"display":{},
            "pages":[{"name":"","slots":[]},{"name":"Encore","slots":[]},{"name":"","slots":[]}]}"##).unwrap();
        let s = Setlist::parse(&doc).unwrap();
        assert_eq!(bank_name(&s, 0), "Bank 1");
        assert_eq!(bank_name(&s, 1), "Encore");
        assert_eq!(bank_name(&s, 2), "Bank 3");
        assert_eq!(bank_name(&sample(), 0), "Set 1", "a named bank keeps its name");
    }

    /// The JUCE Setlist's state file: the setlist open and the slot playing, when it says them; anything else, none.
    #[test]
    fn read_state_takes_the_setlist_and_the_slot_playing() {
        let dir = std::env::temp_dir().join(format!("oscairn-ui-setlist-state-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("state.json");
        std::fs::remove_file(&file).ok();
        std::fs::write(&file, r#"{"setlist":"s1","current":12}"#).unwrap();
        assert_eq!(read_state(&file), Some(("s1".into(), Some(12))));
        std::fs::write(&file, r#"{"setlist":"s1"}"#).unwrap();
        assert_eq!(read_state(&file), Some(("s1".into(), None)), "no slot playing: no current");
        std::fs::write(&file, r#"{"current":3}"#).unwrap();
        assert_eq!(read_state(&file), None, "no setlist: no state");
        std::fs::write(&file, r#"{"setlist":4}"#).unwrap();
        assert_eq!(read_state(&file), None, "a setlist that is not a name: no state");
        std::fs::write(&file, r#"not json{"#).unwrap();
        assert_eq!(read_state(&file), None, "a broken file: no state");
        std::fs::remove_file(&file).ok();
        assert_eq!(read_state(&file), None, "no file: no state");
        std::fs::remove_dir(&dir).ok();
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Home (RFC 0030, issue #359): a tile for each app, the shell's own that the profile offers and those installed from
//! packages, one list in the order the person put them in (new ones at the end); tiles under a border cursor that the
//! navigation actions move, nothing opened until it is confirmed (or tapped). The tiles are large, small, or rows of a
//! list. While arranging, Confirm picks the tile under the cursor up, the same moves carry it, and Confirm puts it down.

use crate::cards::{Act, Card};
use crate::nav::{Action, Cursor};
use serde_json::{json, Value};

/// An app of the shell's own: its id (the profile's `apps`), its name, its icon (an index into
/// home.slint's icons) and its line when nothing better is known. As Main.cpp's launcherApps.
pub struct BuiltIn {
    pub id: &'static str,
    pub name: &'static str,
    pub icon: i32,
    pub line: &'static str,
}

pub const APPS: [BuiltIn; 5] = [
    BuiltIn { id: "oscairn.performance", name: "Performance", icon: 0, line: "Play or edit it" },
    BuiltIn { id: "oscairn.library", name: "Library", icon: 1, line: "Performances and Sounds" },
    BuiltIn { id: "oscairn.setlist", name: "Setlist", icon: 2, line: "Songs in order, for the stage" },
    BuiltIn { id: "oscairn.recordings", name: "Recordings", icon: 3, line: "Takes and captures" },
    BuiltIn { id: "oscairn.settings", name: "Settings", icon: 4, line: "Audio, controllers, keys" },
];

/// home.slint's icon for an app that has none of its own, and for one open on the device's compositor.
pub const NO_ICON: i32 = 5;

/// An app Home shows.
#[derive(Clone, Debug, Default)]
pub struct App {
    pub id: String,
    pub name: String,
    /// An index into home.slint's icons, unless it has an `image`.
    pub icon: i32,
    pub image: Option<slint::Image>,
    pub line: String,
    /// Why it cannot be opened (its package is damaged); empty: nothing is known to be wrong.
    pub fault: String,
}

/// How Home shows the apps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Large,
    Small,
    List,
}

impl Mode {
    pub const ALL: [(Mode, &'static str, &'static str); 3] = [(Mode::Large, "large", "Large tiles"), (Mode::Small, "small", "Small tiles"), (Mode::List, "list", "List")];
}

/// The most apps the order remembers: past it, those not installed now are forgotten.
const MAX_ORDER: usize = 1024;

pub struct Home {
    /// The apps shown, in the person's order.
    pub tiles: Vec<App>,
    /// The programs of their own that have a surface open on the device's compositor, each a tile after them, which is not
    /// moved: its number and title.
    open: Vec<(u32, String)>,
    pub cursor: Cursor,
    /// The launcher's cards, over the tiles, how many of them the window has room for, and the card action the cursor is
    /// on, counted over all of them; it is on a tile when None.
    pub cards: Vec<Card>,
    pub card_room: usize,
    pub card_at: Option<usize>,
    /// The launcher should answer and does not: the apps show as a plain list until it does, whatever the person's view.
    pub plain: bool,
    pub columns: usize,
    /// The tiles a view holds (how many rows fit the window, times the columns): the shared scroll bar's
    /// `per-view`. Unset (fits them all): nothing scrolls and no bar shows.
    pub per_view: usize,
    /// The view over the rows of tiles, continuous (see `Cursor`): the shared scroll bar's offset. A touch scrolls
    /// it; the dial and cursor keep the cursor's row in view.
    scroll: Cursor,
    /// The view's height in thousandths of a row, as the screen measures it (0: all of it).
    pub view: usize,
    pub mode: Mode,
    /// The shell's own apps the profile offers.
    built_in: Vec<App>,
    /// Every app's place, by ID: also those hidden or not installed now, which come back where they were.
    order: Vec<String>,
    /// Tiles are being moved, and the place the one held was picked up from.
    pub arranging: bool,
    held: Option<usize>,
    /// The order or the mode changed by hand since `take_unsaved`.
    unsaved: bool,
}

impl Home {
    /// The apps `offered` names (the profile's; none: a computer's, every one), `columns` across.
    pub fn new(offered: &[String], columns: usize) -> Home {
        let built_in: Vec<App> = APPS
            .iter()
            .filter(|a| offered.is_empty() || offered.iter().any(|o| o == a.id))
            .map(|a| App { id: a.id.into(), name: a.name.into(), icon: a.icon, line: a.line.into(), ..App::default() })
            .collect();
        let mut home = Home {
            tiles: vec![],
            open: vec![],
            cursor: Cursor::default(),
            cards: vec![],
            card_room: usize::MAX,
            card_at: None,
            plain: false,
            columns: columns.max(1),
            per_view: usize::MAX,
            scroll: Cursor::default(),
            view: 0,
            mode: Mode::default(),
            built_in,
            order: vec![],
            arranging: false,
            held: None,
            unsaved: false,
        };
        home.set_apps(vec![]);
        home
    }

    /// The installed apps, beside the shell's own (whose IDs none of them takes); the cursor stays on its app. True when
    /// one was not in the order before, which now has it at the end.
    pub fn set_apps(&mut self, installed: Vec<App>) -> bool {
        let on = self.cursor.at.and_then(|at| self.tiles.get(at)).map(|t| t.id.clone());
        let on_open = self.cursor.at.and_then(|at| at.checked_sub(self.tiles.len()));
        let mut tiles = self.built_in.clone();
        tiles.extend(installed.into_iter().filter(|a| !APPS.iter().any(|b| b.id.eq_ignore_ascii_case(&a.id))));
        let known = self.order.len();
        for t in &tiles {
            if !self.order.contains(&t.id) {
                self.order.push(t.id.clone());
            }
        }
        let new = self.order.len() > known;
        if self.order.len() > MAX_ORDER {
            self.order.retain(|o| tiles.iter().any(|t| t.id == *o));
        }
        tiles.sort_by_key(|t| self.order.iter().position(|o| *o == t.id));
        // Its app gone: the cursor is on the one that took its place, or the last.
        let count = tiles.len() + self.open.len();
        let place = on_open.map(|n| tiles.len() + n).or_else(|| tiles.iter().position(|t| Some(&t.id) == on.as_ref()));
        let at = self.cursor.at.map(|was| place.unwrap_or(was).min(count.saturating_sub(1)));
        self.cursor = Cursor { at: at.filter(|_| count > 0), ..Cursor::new(count, count.max(1)) };
        self.tiles = tiles;
        self.keep_in_view();
        new
    }

    /// The apps open now. The cursor stays on its tile, or on the last when that one went.
    pub fn set_open(&mut self, open: Vec<(u32, String)>) {
        self.open = open;
        self.cursor = self.cursor.fitted(self.count(), self.count(), 0);
        self.clamp_view();
    }

    pub fn open(&self) -> &[(u32, String)] {
        &self.open
    }

    /// How many tiles there are.
    pub fn count(&self) -> usize {
        self.tiles.len() + self.open.len()
    }

    /// The open app whose tile this is, by its surface's number.
    pub fn surface(&self, tile: usize) -> Option<u32> {
        self.open.get(tile.checked_sub(self.tiles.len())?).map(|(id, _)| *id)
    }

    /// The cursor is on the first app and carries none: moving up leaves for the top bar.
    pub fn at_top(&self) -> bool {
        match self.card_stops() {
            0 => self.cursor.at == Some(0) && self.held.is_none(),
            _ => self.card_at == Some(0),
        }
    }

    /// How the apps show now.
    pub fn shown_mode(&self) -> Mode {
        if self.plain { Mode::List } else { self.mode }
    }

    /// The cards the window has room for.
    pub fn shown_cards(&self) -> &[Card] {
        &self.cards[..self.cards.len().min(self.card_room)]
    }

    /// How many card actions the cursor can reach: none while the tiles are arranged.
    fn card_stops(&self) -> usize {
        if self.arranging { 0 } else { self.shown_cards().iter().map(|c| c.actions.len()).sum() }
    }

    /// The card action `n`, counted over the shown cards, and its card.
    pub fn card_action(&self, n: usize) -> Option<(&Card, &Act)> {
        self.shown_cards().iter().flat_map(|c| c.actions.iter().map(move |a| (c, a))).nth(n)
    }

    /// New cards, or a window with room for others: the cursor stays on them while it can.
    pub fn set_cards(&mut self, cards: Vec<Card>, room: usize) {
        self.cards = cards;
        self.card_room = room;
        if let Some(at) = self.card_at {
            self.card_at = self.card_stops().checked_sub(1).map(|last| at.min(last));
            if self.card_at.is_none() && self.count() > 0 {
                self.cursor = self.cursor.to(0);
            }
        }
    }

    /// No cursor, on the cards or the tiles.
    pub fn clear_cursor(&mut self) {
        self.card_at = None;
        self.cursor = self.cursor.clear();
    }

    /// A move that begins or ends on the cards: their actions are one row of stops before the first tile. False when it
    /// is the tiles' alone.
    fn act_on_cards(&mut self, action: Action) -> bool {
        let (stops, tiles) = (self.card_stops() as i64, self.count() as i64);
        if stops == 0 {
            return false;
        }
        // Every stop in one line: the card actions, then the tiles.
        let at = match (self.card_at, self.cursor.at) {
            (Some(at), _) => at as i64,
            (None, Some(at)) => stops + at as i64,
            (None, None) => {
                let shows = !matches!(action, Action::Confirm(_) | Action::Cancel(_) | Action::Reset);
                if shows {
                    self.card_at = Some(0); // the first move shows the cursor
                }
                return shows;
            }
        };
        let to = match action {
            Action::Move { by, .. } => at + i64::from(by),
            Action::Arrow { dy, .. } if at < stops && dy > 0 && tiles > 0 => stops,
            Action::Arrow { dx, .. } if at < stops => (at + i64::from(dx)).min(stops - 1),
            Action::Arrow { dy, .. } if dy < 0 && at - stops < self.columns as i64 => 0,
            Action::Page(by) | Action::End(by) => if by < 0 { 0 } else { stops + tiles - 1 },
            Action::Cancel(_) if at < stops => {
                self.clear_cursor();
                return true;
            }
            _ => return at < stops,
        };
        if at >= stops && to >= stops {
            return false; // from tile to tile
        }
        let to = to.clamp(0, stops + tiles - 1);
        if to < stops {
            self.clear_cursor();
            self.card_at = Some(to as usize);
        } else {
            self.card_at = None;
            self.cursor = self.cursor.to((to - stops) as usize);
        }
        self.keep_in_view();
        true
    }

    /// What home.json keeps.
    pub fn kept(&self) -> Value {
        json!({"view": Mode::ALL.iter().find(|m| m.0 == self.mode).map(|m| m.1), "order": self.order})
    }

    /// The order and mode of a home.json, whatever of it can be read (none of it is trusted).
    pub fn restore(&mut self, text: &str) {
        let doc: Value = serde_json::from_str(text).unwrap_or_default();
        self.mode = Mode::ALL.iter().find(|m| doc["view"] == m.1).map_or(Mode::default(), |m| m.0);
        let mut order: Vec<String> = Vec::new();
        for id in doc["order"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|i| crate::apps::app_id(i)).take(MAX_ORDER) {
            if !order.iter().any(|o| o == id) {
                order.push(id.into());
            }
        }
        self.order = order;
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.unsaved |= self.mode != mode;
        self.mode = mode;
    }

    /// Whether the person changed the order or the mode since the last time this was asked.
    pub fn take_unsaved(&mut self) -> bool {
        std::mem::take(&mut self.unsaved)
    }

    /// The place of the tile picked up, which moves with the cursor.
    pub fn held(&self) -> Option<usize> {
        self.held.and(self.cursor.at)
    }

    /// Arranging begins, on the tile under the cursor or the first; or ends, a tile still held put back.
    pub fn arrange(&mut self, on: bool) {
        if on {
            self.card_at = None; // the tiles alone are moved
        }
        if on && self.cursor.at.is_none() {
            self.cursor = self.cursor.to(0);
        }
        if !on {
            self.put_back();
        }
        self.arranging = on;
        self.keep_in_view();
    }

    fn put_back(&mut self) {
        if let (Some(from), Some(at)) = (self.held.take(), self.cursor.at) {
            self.carry(at, from);
        }
    }

    /// The tile at `from` moved to `to`, the cursor with it.
    fn carry(&mut self, from: usize, to: usize) {
        let tile = self.tiles.remove(from);
        self.tiles.insert(to, tile);
        self.cursor = self.cursor.to(to);
        // The places the shown apps have in the order, filled in their new sequence: a hidden one keeps its own.
        let mut ids = self.tiles.iter().map(|t| t.id.clone());
        for place in self.order.iter_mut().filter(|o| self.tiles.iter().any(|t| t.id == **o)) {
            *place = ids.next().unwrap_or_default();
        }
    }

    /// Moves or drops the cursor; the app to open on a confirm. While arranging, moves carry the tile held, Confirm picks
    /// one up or puts it down, and Cancel puts it back where it was, then ends arranging.
    pub fn act(&mut self, action: Action) -> Option<App> {
        if self.act_on_cards(action) {
            return None;
        }
        let c = self.cursor;
        match action {
            Action::Confirm(_) if self.arranging => match self.held.take() {
                Some(from) => self.unsaved |= c.at != Some(from),
                None => self.held = c.at.filter(|at| *at < self.tiles.len()),
            },
            Action::Cancel(_) if self.arranging => {
                let stay = self.held.is_some();
                self.put_back();
                self.arranging = stay;
            }
            Action::Confirm(_) => return c.at.and_then(|at| self.tiles.get(at)).cloned(),
            _ => {
                let to = match action {
                    Action::Move { by, .. } => c.moved(by as i64),
                    Action::Arrow { dx, dy } => c.moved(dx as i64 + dy as i64 * self.columns as i64),
                    Action::Page(by) | Action::End(by) => c.moved(by as i64 * c.count as i64),
                    Action::Cancel(_) => c.clear(),
                    _ => c,
                };
                match (self.held, c.at, to.at) {
                    (Some(_), Some(from), Some(to)) => {
                        let to = to.min(self.tiles.len().saturating_sub(1)); // not among the open apps
                        if from != to {
                            self.carry(from, to);
                        }
                    }
                    _ => self.cursor = to,
                }
            }
        }
        self.keep_in_view();
        None
    }

    /// Whether the grid is taller than the view: the shared scroll bar shows. (A test: the slint derives it as
    /// `HomeState.total > HomeState.per-view`.)
    #[cfg(test)]
    pub fn long(&self) -> bool {
        self.count() > self.per_view.max(self.columns.max(1))
    }

    /// The view's offset from the top, in thousandths of a row of tiles, for the shared scroll bar: 0 when nothing scrolls.
    pub fn offset(&self) -> i32 {
        self.scroll.offset() as i32
    }

    /// The view moved the least that keeps the cursor's row wholly in it, and kept inside the grid. It all fits, or the
    /// cursor is on a shown row: the view does not move.
    pub(crate) fn keep_in_view(&mut self) {
        self.fit(true);
    }

    /// The view held inside the grid (the window changed size), wherever the cursor is.
    pub(crate) fn clamp_view(&mut self) {
        self.fit(false);
    }

    fn fit(&mut self, follow: bool) {
        let cols = self.columns.max(1);
        let rows = self.count().div_ceil(cols);
        let per = (self.per_view.max(cols) / cols).max(1);
        let view = if self.view == 0 { per.saturating_mul(crate::nav::UNIT) } else { self.view };
        self.scroll = Cursor { at: self.cursor.at.filter(|_| follow).map(|a| a / cols), ..self.scroll }.fitted(rows, per, view);
    }

    /// A tap on the scroll bar or a finger drag puts the view `offset` thousandths of a row from the top (a touch only: the
    /// cursor stays where it is, and the view is not pulled back to it until the cursor moves).
    pub fn scroll_to(&mut self, offset: i32) {
        self.clamp_view();
        self.scroll = self.scroll.scrolled(offset.max(0) as usize);
    }

    /// A tap opens that app; the cursor goes, as a tap drops it in the JUCE lists. While arranging it picks the tile up,
    /// and the next tap puts it down there.
    pub fn tap(&mut self, tile: usize) -> Option<App> {
        if !self.arranging {
            self.clear_cursor();
            return self.tiles.get(tile).cloned();
        }
        if tile < self.tiles.len() {
            match (self.held.take(), self.cursor.at) {
                (Some(from), Some(at)) => {
                    self.carry(at, tile);
                    self.unsaved |= from != tile;
                }
                _ => {
                    self.cursor = self.cursor.to(tile);
                    self.held = Some(tile);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(h: &Home) -> Vec<&str> {
        h.tiles.iter().map(|t| t.name.as_str()).collect()
    }

    fn app(id: &str) -> App {
        App { id: id.into(), name: id.into(), icon: NO_ICON, ..App::default() }
    }

    const STEP: Action = Action::Move { pane: None, by: 1 };
    const BACK: Action = Action::Move { pane: None, by: -1 };

    /// Two cards of two actions each and one.
    fn cards() -> Vec<Card> {
        crate::cards::read(&json!([
            {"title": "Dusk Choir", "actions": [{"label": "Play", "action": "a"}, {"label": "Next", "action": "b"}]},
            {"title": "Takes", "actions": [{"label": "Stop", "action": "c"}]},
        ]))
    }

    #[test]
    fn the_cards_actions_come_before_the_tiles() {
        let mut h = Home::new(&[], 3);
        h.set_cards(cards(), 9);
        let at = |h: &Home| (h.card_at, h.cursor.at);
        assert!(h.act(Action::Confirm(None)).is_none() && at(&h) == (None, None), "no cursor: nothing to confirm");
        h.act(STEP);
        assert_eq!((at(&h), h.at_top()), ((Some(0), None), true), "the first move shows it on the first action");
        h.act(Action::Arrow { dx: 9, dy: 0 });
        assert_eq!((at(&h), h.at_top()), ((Some(2), None), false));
        assert_eq!(h.card_action(2).unwrap().1.label, "Stop");
        h.act(STEP);
        assert_eq!((at(&h), h.at_top()), ((None, Some(0)), false), "then the tiles, whose first is no longer the top");
        h.act(BACK);
        assert_eq!(at(&h), (Some(2), None));
        h.act(Action::Move { pane: None, by: 4 });
        assert_eq!(at(&h), (None, Some(3)), "a fast turn goes on into the tiles");
        h.act(Action::Arrow { dx: 0, dy: -1 });
        assert_eq!(at(&h), (None, Some(0)), "a row up within the tiles");
        h.act(Action::Arrow { dx: 0, dy: -1 });
        assert_eq!(at(&h), (Some(0), None), "and up from their first row to the cards");
        h.act(Action::Arrow { dx: 0, dy: 1 });
        assert_eq!(at(&h), (None, Some(0)));
        h.act(Action::End(1));
        assert_eq!(at(&h), (None, Some(4)));
        h.act(Action::End(-1));
        assert_eq!(at(&h), (Some(0), None));
        h.act(Action::Cancel(None));
        assert_eq!(at(&h), (None, None));
    }

    #[test]
    fn cards_that_go_leave_the_cursor_on_a_stop_there_is() {
        let mut h = Home::new(&[], 3);
        h.set_cards(cards(), 9);
        h.act(STEP);
        h.act(Action::Arrow { dx: 2, dy: 0 });
        h.set_cards(cards(), 1);
        assert_eq!((h.card_at, h.card_action(2).is_none()), (Some(1), true), "room for one card: its last action");
        h.set_cards(vec![], 9);
        assert_eq!((h.card_at, h.cursor.at), (None, Some(0)), "none: the first tile");
        h.set_cards(cards(), 9);
        h.act(BACK);
        h.arrange(true);
        h.act(BACK);
        assert_eq!((h.card_at, h.cursor.at), (None, Some(0)), "arranging is the tiles' alone");
        let mut none = Home::new(&["oscairn.unknown".into()], 3);
        none.set_cards(cards(), 9);
        for action in [STEP, Action::End(1), STEP, Action::Arrow { dx: 0, dy: 1 }] {
            none.act(action);
        }
        assert_eq!((none.card_at, none.cursor.at), (Some(2), None), "no tiles to go on to");
    }

    #[test]
    fn installed_apps_join_the_list_at_its_end_and_leave_it() {
        let mut h = Home::new(&["oscairn.performance".into(), "oscairn.settings".into()], 3);
        assert!(h.set_apps(vec![app("com.b")]), "new to the order");
        assert_eq!(names(&h), ["Performance", "Settings", "com.b"]);
        assert!(h.set_apps(vec![app("com.a"), app("com.b")]));
        assert_eq!(names(&h), ["Performance", "Settings", "com.b", "com.a"], "the newer one is last, whatever its name");
        // The cursor stays on its app when another goes, and on the list when its own does.
        h.act(Action::End(1));
        h.act(Action::End(1));
        assert_eq!(h.cursor.at, Some(3));
        assert!(!h.set_apps(vec![app("com.a")]));
        assert_eq!((names(&h), h.cursor.at), (vec!["Performance", "Settings", "com.a"], Some(2)));
        assert!(!h.set_apps(vec![]));
        assert_eq!((names(&h), h.cursor.at), (vec!["Performance", "Settings"], Some(1)));
        // An update (gone and back) keeps its place; one that takes a built-in's ID does not take its tile.
        assert!(!h.set_apps(vec![app("com.a"), app("com.b"), app("Oscairn.Settings"), app("oscairn.library")]));
        assert_eq!(names(&h), ["Performance", "Settings", "com.b", "com.a"]);
        let mut none = Home::new(&["oscairn.unknown".into()], 3);
        none.set_apps(vec![app("com.a")]);
        none.act(STEP);
        none.set_apps(vec![]);
        assert_eq!(none.cursor.at, None, "no tile, no cursor");
    }

    #[test]
    fn arranging_carries_a_tile_and_keeps_it_or_puts_it_back() {
        let mut h = Home::new(&[], 3);
        h.arrange(true);
        assert_eq!((h.cursor.at, h.held()), (Some(0), None), "on the first tile, nothing held");
        h.act(STEP);
        assert_eq!(names(&h)[..3], ["Performance", "Library", "Setlist"], "nothing held: the cursor moves alone");
        assert!(h.act(Action::Confirm(None)).is_none(), "picks up, opens nothing");
        assert_eq!(h.held(), Some(1));
        h.act(STEP);
        h.act(Action::Arrow { dx: 0, dy: 1 }); // past the end: the last place
        assert_eq!((names(&h), h.held()), (vec!["Performance", "Setlist", "Recordings", "Settings", "Library"], Some(4)));
        assert!(!h.take_unsaved(), "not put down yet");
        h.act(Action::Cancel(None));
        assert_eq!((names(&h)[1], h.cursor.at, h.held(), h.arranging), ("Library", Some(1), None, true), "put back, still arranging");
        assert!(!h.take_unsaved());
        h.act(Action::Confirm(None));
        h.act(BACK);
        h.act(Action::Confirm(None));
        assert_eq!((names(&h)[..2].to_vec(), h.held()), (vec!["Library", "Performance"], None));
        assert!(h.take_unsaved() && !h.take_unsaved());
        h.act(Action::Cancel(None));
        assert!(!h.arranging);
        assert_eq!(h.act(Action::Confirm(None)).unwrap().name, "Library", "a confirm opens again");
        // By touch: a tap picks up, the next puts down there. Ending with one held puts it back.
        h.arrange(true);
        assert!(h.tap(0).is_none() && h.tap(4).is_none());
        assert_eq!(names(&h), ["Performance", "Setlist", "Recordings", "Settings", "Library"]);
        assert!(h.take_unsaved());
        h.tap(1);
        h.act(STEP);
        assert!(h.tap(99).is_none() && h.held() == Some(2), "a tap on nothing keeps hold");
        h.arrange(false);
        assert_eq!((names(&h)[1], h.arranging), ("Setlist", false));
        assert!(!h.take_unsaved());
    }

    #[test]
    fn a_moved_tile_leaves_a_hidden_apps_place_alone() {
        let mut h = Home::new(&["oscairn.performance".into(), "oscairn.settings".into()], 3);
        h.restore(r#"{"order": ["oscairn.performance", "com.gone", "oscairn.settings"]}"#);
        h.set_apps(vec![]);
        h.arrange(true);
        h.tap(0);
        h.tap(1);
        assert_eq!(h.kept()["order"], json!(["oscairn.settings", "com.gone", "oscairn.performance"]));
        h.set_apps(vec![app("com.gone")]);
        assert_eq!(names(&h), ["Settings", "com.gone", "Performance"], "back where it was");
    }

    #[test]
    fn the_order_and_mode_come_back_and_a_hostile_file_is_the_default() {
        let mut h = Home::new(&[], 3);
        h.set_mode(Mode::List);
        assert!(h.take_unsaved());
        h.set_mode(Mode::List);
        assert!(!h.take_unsaved(), "the same again changes nothing");
        h.arrange(true);
        h.tap(4);
        h.tap(0);
        let mut again = Home::new(&[], 3);
        again.restore(&h.kept().to_string());
        again.set_apps(vec![]);
        assert_eq!((names(&again), again.mode), (names(&h), Mode::List));
        assert_eq!(names(&again)[0], "Settings");
        for bad in ["", "[]", "{", r#"{"view": 7, "order": "x"}"#, r#"{"view": "huge", "order": [1, null, "../up", "", {}]}"#] {
            let mut h = Home::new(&[], 3);
            h.restore(bad);
            h.set_apps(vec![]);
            assert_eq!((names(&h), h.mode), (vec!["Performance", "Library", "Setlist", "Recordings", "Settings"], Mode::Large), "{bad}");
        }
        // The same app twice has one place, and the order does not grow without end.
        let many: Vec<String> = (0..5000).map(|i| format!("a{i}")).chain(["a0".into()]).collect();
        let mut h = Home::new(&[], 3);
        h.restore(&json!({"order": many}).to_string());
        assert_eq!(h.order.len(), MAX_ORDER);
        h.set_apps(vec![]);
        assert_eq!(h.order.len(), 5, "those not installed are forgotten past the most kept");
    }

    #[test]
    fn the_profiles_apps_in_the_launchers_order() {
        let h = Home::new(&["oscairn.settings".into(), "oscairn.setlist".into(), "oscairn.unknown".into()], 6);
        assert_eq!(names(&h), ["Setlist", "Settings"]);
        assert_eq!(Home::new(&[], 6).tiles.len(), 5);
    }

    #[test]
    fn the_cursor_moves_and_only_confirm_opens() {
        let mut h = Home::new(&[], 3);
        assert!(h.act(Action::Confirm(None)).is_none(), "no cursor: nothing to confirm");
        assert!(h.act(Action::Move { pane: None, by: 1 }).is_none()); // shown on the first tile
        assert!(h.act(Action::Arrow { dx: 1, dy: 1 }).is_none()); // across and a row down: 0 + 1 + 3
        assert_eq!(h.cursor.at, Some(4));
        assert!(h.act(Action::Arrow { dx: 0, dy: 1 }).is_none()); // past the end: stays at the last
        assert_eq!(h.act(Action::Confirm(None)).unwrap().name, "Settings");
        assert!(h.act(Action::Cancel(None)).is_none() && h.cursor.at.is_none());
        assert_eq!(h.tap(2).unwrap().name, "Setlist");
        assert!(h.tap(9).is_none());
    }

    #[test]
    fn open_apps_are_tiles_after_the_profiles() {
        let mut h = Home::new(&[], 3);
        h.set_open(vec![(7, "Stepper".into()), (9, "Deck".into())]);
        assert_eq!((h.count(), h.surface(4), h.surface(5), h.surface(6), h.surface(7)), (7, None, Some(7), Some(9), None));
        assert!(h.act(Action::End(1)).is_none() && h.act(Action::End(1)).is_none()); // shown, then moved
        assert_eq!(h.cursor.at, Some(6));
        assert!(h.act(Action::Confirm(None)).is_none(), "none of the profile's apps");
        h.set_open(vec![(9, "Deck".into())]);
        assert_eq!(h.cursor.at.and_then(|at| h.surface(at)), Some(9));
        h.set_open(vec![]);
        assert_eq!((h.count(), h.cursor.at), (5, Some(4)));
        let mut none = Home::new(&["oscairn.unknown".into()], 3);
        none.set_open(vec![(1, "Only".into())]);
        assert!(none.act(Action::Move { pane: None, by: 1 }).is_none());
        assert_eq!(none.cursor.at.and_then(|at| none.surface(at)), Some(1));
    }

    #[test]
    fn an_open_app_is_not_moved_and_keeps_the_cursor() {
        let mut h = Home::new(&["oscairn.performance".into(), "oscairn.settings".into()], 3);
        h.set_open(vec![(7, "Stepper".into())]);
        h.act(Action::End(1));
        h.act(Action::End(1));
        assert_eq!(h.cursor.at.and_then(|at| h.surface(at)), Some(7));
        h.set_apps(vec![app("com.a")]);
        assert_eq!((h.cursor.at, h.cursor.at.and_then(|at| h.surface(at))), (Some(3), Some(7)), "an app installed: still on the open one");
        h.arrange(true);
        h.act(Action::Confirm(None));
        assert_eq!(h.held(), None, "an open app is not picked up");
        h.act(BACK);
        h.act(Action::Confirm(None));
        h.act(STEP);
        assert_eq!((names(&h), h.held()), (vec!["Performance", "Settings", "com.a"], Some(2)), "nor passed by a tile carried");
    }

    #[test]
    fn no_known_apps_offers_no_tiles() {
        let mut h = Home::new(&["oscairn.unknown".into(), "com.nobody.nothing".into()], 3);
        assert!(h.tiles.is_empty(), "a profile offering nothing known shows no tiles");
        assert!(h.cursor.at.is_none(), "no cursor on an empty Home");
        assert!(h.act(Action::Confirm(None)).is_none());
        assert!(h.act(Action::Move { pane: None, by: 1 }).is_none() && h.cursor.at.is_none());
        assert!(h.act(Action::Arrow { dx: 1, dy: 1 }).is_none() && h.cursor.at.is_none());
        assert!(h.tap(0).is_none(), "a tap on nothing opens nothing");
    }

    #[test]
    fn one_offered_app_is_the_only_tile() {
        let mut h = Home::new(&["oscairn.performance".into()], 3);
        assert_eq!(h.tiles.len(), 1);
        assert!(h.act(Action::Confirm(None)).is_none(), "no cursor to confirm yet");
        assert!(h.act(Action::Move { pane: None, by: 1 }).is_none(), "the first move shows the one tile");
        assert_eq!(h.cursor.at, Some(0));
        assert_eq!(h.act(Action::Confirm(None)).unwrap().id, "oscairn.performance");
    }

    #[test]
    fn zero_columns_is_one_column() {
        assert_eq!(Home::new(&[], 0).columns, 1, "columns are clamped to at least one");
        let mut h = Home::new(&[], 3);
        assert_eq!(h.cursor.at, None);
        assert!(h.act(Action::Arrow { dx: 1, dy: 0 }).is_none(), "the first move shows the first tile");
        assert_eq!(h.cursor.at, Some(0));
    }

    #[test]
    fn arrows_stop_at_either_end() {
        let mut h = Home::new(&[], 3);
        assert!(h.act(Action::Arrow { dx: 0, dy: 1 }).is_none()); // shows the first tile
        assert_eq!(h.cursor.at, Some(0));
        assert!(h.act(Action::Arrow { dx: -4, dy: -9 }).is_none()); // far past the start
        assert_eq!(h.cursor.at, Some(0), "an arrow never goes before the first tile");
        assert!(h.act(Action::Arrow { dx: 30, dy: 30 }).is_none()); // far past the end
        assert_eq!(h.cursor.at, Some(h.tiles.len() - 1), "an arrow never goes past the last tile");
    }

    #[test]
    fn page_and_end_reach_the_ends() {
        let mut h = Home::new(&[], 3);
        assert!(h.act(Action::End(1)).is_none(), "the first move shows the first tile");
        assert_eq!(h.cursor.at, Some(0));
        assert!(h.act(Action::End(1)).is_none());
        assert_eq!(h.cursor.at, Some(h.tiles.len() - 1), "End reaches the last app");
        assert_eq!(h.act(Action::Confirm(None)).unwrap().name, "Settings");
        assert!(h.act(Action::End(-1)).is_none());
        assert_eq!(h.cursor.at, Some(0), "End back reaches the first app");
        assert!(h.act(Action::End(-1)).is_none());
        assert_eq!(h.cursor.at, Some(0), "End back on the first stays there");
        assert!(h.act(Action::Page(1)).is_none());
        assert_eq!(h.cursor.at, Some(h.tiles.len() - 1), "Page Down reaches the last app");
    }

    #[test]
    fn a_tap_drops_a_live_cursor() {
        let mut h = Home::new(&[], 3);
        assert!(h.act(Action::Move { pane: None, by: 1 }).is_none());
        assert!(h.act(Action::Arrow { dx: 2, dy: 0 }).is_none());
        assert_eq!(h.cursor.at, Some(2));
        assert_eq!(h.tap(2).unwrap().name, "Setlist");
        assert!(h.cursor.at.is_none(), "a tap drops the cursor, as it does in the JUCE lists");
    }

    /// A short view (two rows of two fit) with the five apps: the grid is taller than the view, so reaching the
    /// last app brings its row into view and the scroll bar shows; the first move does not move anything.
    #[test]
    fn the_cursor_keeps_the_last_row_in_view() {
        let mut h = Home::new(&[], 2);
        h.per_view = 4; // two rows of two fit; the five apps do not
        assert!(h.long(), "more apps than fit: the bar shows");
        assert!(h.act(Action::Move { pane: None, by: 1 }).is_none());
        assert!(h.act(Action::Arrow { dx: 0, dy: 9 }).is_none()); // to the last app (index 4)
        assert_eq!(h.cursor.at, Some(4));
        // Rows of two: the last app (4) is in the third row; the view moves by exactly the overflow, one row.
        assert_eq!(h.offset(), 1000, "the view moved the one row that brings the last app's row in");
    }

    /// The five apps in a view that fits them: nothing scrolls, no bar shows, and the first move does not change it.
    #[test]
    fn the_five_apps_show_no_bar_and_do_not_scroll() {
        let mut h = Home::new(&[], 3);
        assert!(!h.long(), "the five apps fit: no bar shows");
        assert_eq!(h.offset(), 0);
        assert!(h.act(Action::Move { pane: None, by: 1 }).is_none());
        assert!(h.act(Action::Arrow { dx: 0, dy: 9 }).is_none());
        assert_eq!(h.cursor.at, Some(h.tiles.len() - 1));
        assert_eq!(h.offset(), 0, "it all fits: the view never moves");
        assert!(!h.long(), "the five apps fit: no bar shows");
    }

    /// A finger drag or a tap on the bar puts the view exactly where it asks (any fraction of a row), inside the grid, and
    /// does not move the cursor.
    #[test]
    fn touch_scrolls_continuously_without_the_cursor() {
        let mut h = Home::new(&[], 2);
        h.per_view = 4;
        assert!(h.act(Action::End(1)).is_none());
        assert!(h.act(Action::End(1)).is_none()); // the first move shows the first app
        assert_eq!(h.cursor.at, Some(4));
        h.scroll_to(300); // a drag on the bar's thumb
        assert_eq!(h.offset(), 300, "a third of a row: the view is where the finger put it");
        assert_eq!(h.cursor.at, Some(4), "a touch scroll does not move the cursor");
        h.scroll_to(9000); // past the end: stays at the last row's foot
        assert_eq!(h.offset(), 1000);
    }

    #[test]
    fn taps_on_the_first_and_last_open_them() {
        let mut h = Home::new(&[], 3);
        assert_eq!(h.tap(0).unwrap().id, "oscairn.performance", "the first tile");
        assert_eq!(h.tap(h.tiles.len() - 1).unwrap().id, "oscairn.settings", "the last tile");
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Navigation: what the musician asks of the lists on a screen, the same whatever asked it, as
//! the JUCE app's ListCursor and ListAction have it (hosts/standalone/Theme.h, ListAction.h).
//! Three sources make these actions: touch (a tap does what confirming does), a computer keyboard
//! (`from_key`), and a device's panel: its map says which control does what in a list
//! (`navigate`, docs/panel-map.schema.json), the engine counts what they did, and the shell reads
//! the totals from `controllers` (`Totals`). The abilities are universal; the map is the device's.

use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// A list's cursor moves by steps: in pane N from the left (None: the pane last touched).
    /// Nothing opens until Confirm.
    Move { pane: Option<u8>, by: i32 },
    /// Cursor keys: across and down, a grid's columns and rows.
    Arrow { dx: i32, dy: i32 },
    /// A page towards the start (-1) or the end (1).
    Page(i32),
    /// The first (-1) or last (1) item.
    End(i32),
    /// What a tap on the cursor's item does.
    Confirm(Option<u8>),
    /// Drops the cursor; with none, goes back.
    Cancel(Option<u8>),
    /// Puts the cursor's item back at its default (the generated parameter list's row, #511).
    Reset,
}

/// A computer keyboard's key (Slint's key text): arrows, Page Up and Down, Home and End, Return
/// and Escape, as the JUCE lists take them.
pub fn from_key(text: &str) -> Option<Action> {
    use slint::platform::Key;
    let is = |k: Key| text == slint::SharedString::from(k).as_str();
    Some(if is(Key::UpArrow) {
        Action::Arrow { dx: 0, dy: -1 }
    } else if is(Key::DownArrow) {
        Action::Arrow { dx: 0, dy: 1 }
    } else if is(Key::LeftArrow) {
        Action::Arrow { dx: -1, dy: 0 }
    } else if is(Key::RightArrow) {
        Action::Arrow { dx: 1, dy: 0 }
    } else if is(Key::PageUp) {
        Action::Page(-1)
    } else if is(Key::PageDown) {
        Action::Page(1)
    } else if is(Key::Home) {
        Action::End(-1)
    } else if is(Key::End) {
        Action::End(1)
    } else if is(Key::Return) || text == "\n" || text == "\r" {
        Action::Confirm(None)
    } else if is(Key::Escape) {
        Action::Cancel(None)
    } else if is(Key::Backspace) {
        Action::Reset
    } else {
        return None;
    })
}

/// The panel's navigation as the engine counts it (`controllers.get`'s `navigation`): totals since
/// the engine started, by key (`move`, `move:N`, `step`, `confirm[:N]`, `cancel[:N]`, `apps`, `library`, `bank`, `number:N`,
/// `release`).
/// The first read sets the baseline; each later one gives the actions since the last, and apart the steps (DEC and INC),
/// for `take_steps`, the presses of a button that opens the app switcher, for `take_apps`, those of one that goes to the Library and back, for `take_library`, the numbered buttons, for
/// `take_recalls`, TEMPO's (`tempo`, and `tempoAt`, when the last was), for `take_tempo`, and SHIFT with WRITE (`reload`),
/// for `take_reload`; and whether a control that confirmed was let go, for `take_release`.
#[derive(Default)]
pub struct Totals(Option<HashMap<String, i64>>, i32, bool, Vec<Recall>, Option<(i64, f64)>, bool, bool, bool);

/// The device's buttons that call up a Performance (#21): BANK, and a numbered button from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Recall {
    Bank,
    Number(usize),
}

impl Totals {
    pub fn read(&mut self, navigation: &Value) -> Vec<Action> {
        let Some(now) = navigation.as_object() else { return Vec::new() };
        let now: HashMap<String, i64> = now.iter().filter_map(|(k, v)| Some((k.clone(), v.as_i64()?))).collect();
        let Some(last) = self.0.replace(now.clone()) else { return Vec::new() };
        let mut actions = Vec::new();
        for (key, total) in now {
            let delta = total - last.get(&key).copied().unwrap_or(0);
            if delta == 0 {
                continue;
            }
            let (what, pane) = key.split_once(':').map_or((key.as_str(), None), |(w, n)| (w, n.parse::<u8>().ok()));
            match what {
                "move" => actions.push(Action::Move { pane, by: delta.clamp(-1000, 1000) as i32 }),
                "step" => self.1 = (i64::from(self.1) + delta).clamp(-1000, 1000) as i32,
                "release" => self.6 = true,
                "apps" if delta > 0 => self.2 ^= delta % 2 == 1, // each press opens it or puts it away
                "library" if delta > 0 => self.7 ^= delta % 2 == 1, // each press goes there or back
                "tempo" if delta > 0 => self.4 = Some((delta, navigation["tempoAt"].as_f64().unwrap_or(0.))),
                "reload" if delta > 0 => self.5 = true,
                // A count gone back (an engine started again) is nothing to press.
                "confirm" if delta > 0 => actions.extend((0..delta.min(4)).map(|_| Action::Confirm(pane))),
                "cancel" if delta > 0 => actions.extend((0..delta.min(4)).map(|_| Action::Cancel(pane))),
                // Pressed twice between two reads, BANK is off again and a number is the one slot.
                "bank" if delta % 2 == 1 => self.3.push(Recall::Bank),
                "number" if delta > 0 => self.3.extend(pane.filter(|n| *n > 0).map(|n| Recall::Number(n.into()))),
                _ => {}
            }
        }
        // Between two reads the moves came first as far as anyone can tell: a turn then a press
        // confirms where the turn went.
        actions.sort_by_key(|a| match a {
            Action::Move { pane, .. } => (0, *pane),
            Action::Confirm(pane) => (1, *pane),
            _ => (2, None),
        });
        actions
    }

    /// The steps (DEC and INC, negative towards the start) read since the last time, taken.
    pub fn take_steps(&mut self) -> i32 {
        std::mem::take(&mut self.1)
    }

    /// The app switcher is to be opened, or put away, by the presses read since the last time, taken.
    pub fn take_apps(&mut self) -> bool {
        std::mem::take(&mut self.2)
    }

    /// The Library is to be gone to, or left for the Performance, by the presses read since the last time, taken.
    pub fn take_library(&mut self) -> bool {
        std::mem::take(&mut self.7)
    }

    /// Whether a control that confirmed was let go since the last time, taken.
    pub fn take_release(&mut self) -> bool {
        std::mem::take(&mut self.6)
    }

    /// BANK and the numbered buttons read since the last time, taken: BANK first, as nothing tells their order within a read.
    pub fn take_recalls(&mut self) -> Vec<Recall> {
        self.3.sort();
        std::mem::take(&mut self.3)
    }

    /// The presses of the panel's TEMPO button read since the last time, and when the last was on the engine's clock in
    /// milliseconds, taken.
    pub fn take_tempo(&mut self) -> Option<(i64, f64)> {
        self.4.take()
    }

    /// The panel asked for the Performance to be loaded fresh since the last time, taken.
    pub fn take_reload(&mut self) -> bool {
        std::mem::take(&mut self.5)
    }

    /// A new connection's first read is a baseline again (the engine may have started again).
    pub fn forget(&mut self) {
        self.0 = None;
    }
}

/// One row, in the thousandths a scroll offset is counted in.
pub const UNIT: usize = 1000;

/// A list's cursor, apart from any selection: none until the first move, which shows it on the
/// first row fully shown; it stops at either end. The view scrolls continuously, never by page: its offset is any
/// value from 0 to the content less the view (so the last row is always reachable and a partial row shows at an
/// edge), and a move of the cursor scrolls by the least that brings its row wholly into view.
/// Offsets and sizes count thousandths of a row's pitch (the row and the gap after it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub at: Option<usize>,
    pub count: usize,
    /// The rows a page key moves (and the view's height in whole rows when `view` is not known).
    pub per_page: usize,
    /// The row at the view's top (partly hidden when `shift` is not 0).
    pub first: usize,
    /// How far the view is past `first`, in thousandths of a row.
    pub shift: usize,
    /// The view's height in thousandths of a row's pitch, the gap after the last row counted; 0: `per_page` rows.
    pub view: usize,
}

impl Cursor {
    pub fn new(count: usize, per_page: usize) -> Cursor {
        Cursor { at: None, count, per_page: per_page.max(1), first: 0, shift: 0, view: 0 }
    }
    /// The view's height.
    pub fn view_h(&self) -> usize {
        if self.view == 0 { self.per_page.max(1).saturating_mul(UNIT) } else { self.view }
    }
    /// The offset of the view's top from the list's.
    pub fn offset(&self) -> usize {
        self.first.saturating_mul(UNIT).saturating_add(self.shift)
    }
    /// The greatest offset: the last row's end at the view's.
    pub fn limit(&self) -> usize {
        self.count.saturating_mul(UNIT).saturating_sub(self.view_h())
    }
    /// The view at `offset` (held between 0 and the limit).
    pub fn scrolled(self, offset: usize) -> Cursor {
        let o = offset.min(self.limit());
        Cursor { first: o / UNIT, shift: o % UNIT, ..self }
    }
    /// The rows at least partly in view.
    pub fn range(&self) -> std::ops::Range<usize> {
        self.first.min(self.count)..self.count.min(self.first.saturating_add(self.shift.saturating_add(self.view_h()).div_ceil(UNIT)))
    }
    /// The rows wholly in view (the ones a count line says are shown), else those at least partly.
    pub fn whole(&self) -> std::ops::Range<usize> {
        let from = self.first.saturating_add(usize::from(self.shift > 0));
        let to = self.count.min(self.offset().saturating_add(self.view_h()) / UNIT);
        if from < to { from..to } else { self.range() }
    }
    /// The cursor and view fitted to `count` rows, `per_page` a page and a view of `view` thousandths (0: whole pages),
    /// the view moved the least that keeps the cursor's row in it.
    pub fn fitted(self, count: usize, per_page: usize, view: usize) -> Cursor {
        let c = Cursor { count, per_page: per_page.max(1), view, at: self.at.map(|a| a.min(count.saturating_sub(1))), ..self };
        match c.at {
            _ if count == 0 => Cursor { at: None, first: 0, shift: 0, ..c },
            Some(at) => c.to(at),
            None => c.scrolled(c.offset()),
        }
    }
    pub fn moved(self, by: i64) -> Cursor {
        if self.count == 0 {
            return self;
        }
        let at = match self.at {
            None => (self.first + usize::from(self.shift > 0)).min(self.count - 1), // the first move shows it
            Some(at) => (at as i64).saturating_add(by).clamp(0, self.count as i64 - 1) as usize,
        };
        self.to(at)
    }
    /// `moved`, but past the view's edge the view turns: the row the cursor left is at the other edge, so the next steps move the
    /// cursor alone. For a list whose rows are dear to repaint on each step (the item picker, RFC 0052).
    pub fn turned(self, by: i64) -> Cursor {
        let next = self.moved(by);
        match (self.at, next.at) {
            (Some(was), Some(at)) if next.offset() > self.offset() => self.scrolled(was * UNIT).to(at),
            (Some(was), Some(at)) if next.offset() < self.offset() => self.scrolled(((was + 1) * UNIT).saturating_sub(self.view_h())).to(at),
            _ => next,
        }
    }
    /// The cursor on `at` (a tap's item), the view scrolled the least that shows its row whole.
    pub fn to(self, at: usize) -> Cursor {
        if self.count == 0 {
            return self;
        }
        let at = at.min(self.count - 1);
        let off = self.offset();
        let off = if at * UNIT < off {
            at * UNIT
        } else {
            off.max((at + 1) * UNIT - self.view_h().min((at + 1) * UNIT))
        };
        Cursor { at: Some(at), ..self.scrolled(off) }
    }
    pub fn clear(self) -> Cursor {
        Cursor { at: None, ..self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys() {
        use slint::platform::Key;
        let k = |key: Key| slint::SharedString::from(key).to_string();
        assert_eq!(from_key(&k(Key::DownArrow)), Some(Action::Arrow { dx: 0, dy: 1 }));
        assert_eq!(from_key(&k(Key::Return)), Some(Action::Confirm(None)));
        assert_eq!(from_key(&k(Key::PageUp)), Some(Action::Page(-1)));
        assert_eq!(from_key(&k(Key::End)), Some(Action::End(1)));
        assert_eq!(from_key("a"), None);
    }

    #[test]
    fn panel_totals_become_actions_once() {
        let mut t = Totals::default();
        assert!(t.read(&json!({"move": 40, "confirm": 3})).is_empty(), "the first read: a baseline");
        let mut a = t.read(&json!({"move": 42, "move:1": -3, "confirm": 4, "cancel:0": 1}));
        assert!(!t.take_release());
        a.sort_by_key(|x| format!("{x:?}"));
        assert_eq!(a, [Action::Cancel(Some(0)), Action::Confirm(None), Action::Move { pane: None, by: 2 }, Action::Move { pane: Some(1), by: -3 }]);
        assert!(t.read(&json!({"move": 42, "move:1": -3, "confirm": 4, "cancel:0": 1})).is_empty(), "nothing new");
        assert!(t.read(&json!({"move": 1, "confirm": 0, "odd": "x"})).iter().all(|x| matches!(x, Action::Move { .. })), "an engine started again: no presses");
        t.forget();
        assert!(t.read(&json!({"move": 99})).is_empty());
        assert!(t.read(&json!(null)).is_empty());
        // The app switcher's button: each press opens it or puts it away, and a count gone back is no press.
        t.forget();
        assert!(t.read(&json!({"apps": 5})).is_empty() && !t.take_apps(), "a baseline");
        assert!(t.read(&json!({"apps": 6})).is_empty() && t.take_apps() && !t.take_apps(), "taken once");
        assert!(t.read(&json!({"apps": 8})).is_empty() && !t.take_apps(), "opened and put away between two reads");
        assert!(t.read(&json!({"apps": 1})).is_empty() && !t.take_apps());
        // The Library's button the same way.
        t.forget();
        assert!(t.read(&json!({"library": 5})).is_empty() && !t.take_library(), "a baseline");
        assert!(t.read(&json!({"library": 6})).is_empty() && t.take_library() && !t.take_library(), "taken once");
        assert!(t.read(&json!({"library": 8})).is_empty() && !t.take_library(), "there and back between two reads");
        assert!(t.read(&json!({"library": 1})).is_empty() && !t.take_library());
        // DEC and INC: their own total, apart from the moves.
        t.forget();
        assert!(t.read(&json!({"move": 99, "step": 5})).is_empty() && t.take_steps() == 0, "a baseline");
        assert!(t.read(&json!({"move": 99, "step": 3})).is_empty(), "steps are no action");
        assert_eq!((t.take_steps(), t.take_steps()), (-2, 0), "taken once");
    }

    #[test]
    fn keys_every_direction_and_rest_and_line_returns() {
        use slint::platform::Key;
        let k = |key: Key| slint::SharedString::from(key).to_string();
        assert_eq!(from_key(&k(Key::UpArrow)), Some(Action::Arrow { dx: 0, dy: -1 }));
        assert_eq!(from_key(&k(Key::LeftArrow)), Some(Action::Arrow { dx: -1, dy: 0 }));
        assert_eq!(from_key(&k(Key::RightArrow)), Some(Action::Arrow { dx: 1, dy: 0 }));
        assert_eq!(from_key(&k(Key::PageDown)), Some(Action::Page(1)));
        assert_eq!(from_key(&k(Key::Home)), Some(Action::End(-1)));
        assert_eq!(from_key(&k(Key::Escape)), Some(Action::Cancel(None)));
        assert_eq!(from_key("\n"), Some(Action::Confirm(None)));
        assert_eq!(from_key("\r"), Some(Action::Confirm(None)));
        assert_eq!(from_key(""), None, "no key text is no action");
        assert_eq!(from_key(" "), None);
        assert_eq!(from_key("é"), None, "a unicode key that is no shortcut");
    }

    #[test]
    fn panel_totals_clamp_a_move_and_cap_a_spam_of_presses() {
        let mut t = Totals::default();
        assert!(t.read(&json!({"move": 0, "confirm": 0, "cancel": 0})).is_empty(), "a start baseline");
        let a = t.read(&json!({"move": 5000}));
        assert_eq!(a, [Action::Move { pane: None, by: 1000 }], "a move past a thousand steps is a thousand");
        let a = t.read(&json!({"confirm": 10}));
        assert_eq!(a, [Action::Confirm(None); 4], "a spam of confirms is at most four");
        let a = t.read(&json!({"cancel": 7}));
        assert_eq!(a, [Action::Cancel(None); 4], "a spam of cancels is at most four");
    }

    #[test]
    fn bank_and_the_numbered_buttons_are_read_apart_from_the_lists() {
        let mut t = Totals::default();
        t.read(&json!({"number:3": 7, "bank": 2}));
        assert_eq!(t.take_recalls(), [], "the first read is a baseline");
        assert_eq!(t.read(&json!({"number:3": 8, "bank": 3})), [], "no list action");
        assert_eq!(t.take_recalls(), [Recall::Bank, Recall::Number(3)], "BANK, then the number");
        assert_eq!(t.take_recalls(), [], "taken once");
        // A button first pressed now; BANK twice; a count gone back; no number, 0 and nonsense.
        t.read(&json!({"number:3": 1, "bank": 5, "number:16": 2, "number": 4, "number:0": 1, "number:x": 1}));
        assert_eq!(t.take_recalls(), [Recall::Number(16)]);
    }

    #[test]
    fn panel_totals_ignore_what_is_not_a_list_count() {
        let mut t = Totals::default();
        assert!(t.read(&json!({"move": 1})).is_empty(), "a baseline");
        // A count that is not an integer, and an unknown key, ask nothing.
        assert!(t.read(&json!({"move": "x", "odd": "x"})).is_empty());
        // A pane that is not a number is the pane last touched; 300 is past a u8.
        let a = t.read(&json!({"move:chant": 1, "move:300": 1}));
        assert_eq!(a, [Action::Move { pane: None, by: 1 }, Action::Move { pane: None, by: 1 }]);
        // A read that is not an object has no counts.
        assert!(t.read(&json!([])).is_empty());
        assert!(t.read(&json!("m")).is_empty());
        assert!(t.read(&json!(1.5)).is_empty());
    }

    #[test]
    fn a_turning_view_moves_once_a_view_and_skips_no_row() {
        let mut c = Cursor { view: 6400, ..Cursor::new(23, 6) }.turned(1);
        let mut turns = vec![];
        for by in [1; 22].into_iter().chain([-1; 22]) {
            let next = c.turned(by);
            assert_eq!(next.at, c.at.map(|a| (a as i64 + by) as usize));
            assert!(next.whole().contains(&next.at.unwrap()), "the cursor's row is whole: {next:?}");
            if next.offset() != c.offset() {
                assert!(next.whole().contains(&c.at.unwrap()), "the row left is still there: {next:?}");
                turns.push(next.offset());
            }
            c = next;
        }
        // Down: row 5 to the top, row 10, row 15, the end. Up: row 17 to the foot, then 12, 7 and the start.
        assert_eq!(turns, [5_000, 10_000, 15_000, 16_600, 11_600, 6_600, 1_600, 0]);
        // A fast turn of the dial, further than a view: the least that shows its row.
        let far = Cursor { view: 6400, ..Cursor::new(23, 6) }.to(2).turned(15);
        assert_eq!((far.at, far.offset()), (Some(17), 18_000 - 6_400));
    }

    #[test]
    fn the_view_scrolls_continuously_and_always_reaches_the_last_row() {
        // 23 rows in a view of 6.4 rows: the offset is any value to the content less the view.
        let c = Cursor { view: 6400, ..Cursor::new(23, 6) };
        assert_eq!(c.limit(), 23_000 - 6_400);
        let end = c.scrolled(usize::MAX);
        assert_eq!((end.first, end.shift, end.offset()), (16, 600, 16_600), "the last row's foot is the view's foot");
        assert_eq!(end.range(), 16..23, "the rows at least partly in view");
        assert_eq!(end.whole(), 17..23, "the rows wholly in view: the first is cut at the top");
        assert_eq!(c.scrolled(2_500).range(), 2..9, "a partial row at each edge");
        // The cursor one row past the foot scrolls by exactly that row's overflow, not a page.
        let at_foot = c.moved(1).moved(5); // row 5 is the last whole one
        assert_eq!((at_foot.at, at_foot.offset()), (Some(5), 0));
        let next = at_foot.moved(1);
        assert_eq!((next.at, next.offset()), (Some(6), 6_000 + 1_000 - 6_400), "row 6 ends at 7000, the view at 6400");
        // And back up: the least that shows the row's top.
        let mid = c.scrolled(10_300).to(12);
        assert_eq!(mid.offset(), 10_300, "a row already whole stays");
        assert_eq!(mid.moved(-1).moved(-1).offset(), 10_000, "row 10's top at the view's");
        // A list shorter than its view never scrolls.
        assert_eq!(Cursor { view: 6400, ..Cursor::new(5, 6) }.scrolled(1_000).offset(), 0);
    }

    #[test]
    fn cursor_shows_on_the_first_move_pages_and_stops_at_the_ends() {
        let c = Cursor::new(25, 10);
        assert_eq!(c.moved(5).at, Some(0), "the first move shows it where the page starts");
        let c = c.moved(1).moved(9);
        assert_eq!((c.at, c.first), (Some(9), 0));
        let c = c.moved(1);
        assert_eq!((c.at, c.first, c.shift), (Some(10), 1, 0), "past the view: it scrolls by that one row, not a page");
        assert_eq!(c.moved(99).at, Some(24));
        assert_eq!(c.clear().at, None);
        let empty = Cursor::new(0, 10);
        assert_eq!((empty.moved(3).at, empty.to(5).at), (None, None));
    }

    #[test]
    fn cursor_stops_at_the_ends_for_any_step() {
        let c = Cursor::new(25, 10).to(5);
        assert_eq!(c.moved(-50).at, Some(0), "a backward step stops at the first");
        assert_eq!(c.moved(50).at, Some(24), "a forward step stops at the last");
        assert_eq!(c.moved(i64::MAX).at, Some(24), "the widest step still reaches the last");
        assert_eq!(c.moved(i64::MIN).at, Some(0), "the smallest step still reaches the first");
        assert_eq!(Cursor::new(10, 0).per_page, 1, "a page is never of width zero");
        // The first move after a clear shows it on the first row wholly in view.
        let cur = Cursor::new(25, 10).to(12).clear().moved(1);
        assert_eq!((cur.at, cur.first), (Some(3), 3));
        let part = Cursor { shift: 400, ..Cursor::new(25, 10).to(12).clear() }.moved(1);
        assert_eq!(part.at, Some(4), "a row cut at the top is not the one shown");
    }
}

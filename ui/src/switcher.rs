// SPDX-License-Identifier: AGPL-3.0-or-later
//! The app switcher (#274): the apps opened, the one used last first (memory.state's `recent`), over the screen
//! (slint/switcher.slint). Each says whether it is in memory or was let go for room, why it is busy (`running`'s
//! `reason`: the app reserved itself) and whether the player locked it. Without touch: the dial, a knob and the up and
//! down keys move over the rows; the second knob, DEC and INC and the left and right keys move to a row's lock and close
//! icon buttons; a press does what the cursor is on. The header's Clear all button closes every app that is neither locked
//! nor busy; it is the cursor's stop above the first row (the top bar's Clear all where the switcher takes the screen). The cursor stays on its app when the list changes, and starts on the first app that is not the one shown, so
//! opening and pressing goes back to the app used before.

use crate::nav::{Action, Cursor};
use crate::{home, AppRow, Shell, SwitcherState};
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::rc::Rc;

/// An app of the list, as the engine reports it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub app: String,
    pub name: String,
    /// The engine let it go for memory; opening it starts it again.
    pub let_go: bool,
    /// The engine runs it as a program of its own: only such an app can be locked.
    pub running: bool,
    /// Why it may not be let go now (the app says it is playing, recording); empty: it may.
    pub reason: String,
    pub locked: bool,
}

/// What a row's cursor can be on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Stop {
    #[default]
    Row,
    Lock,
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Stay,
    /// Put away with nothing chosen.
    Dismiss,
    Open(Entry),
    Lock(Entry),
    Close(Entry),
    /// Close these: every app neither locked nor busy.
    Clear(Vec<String>),
}

/// memory.state as the list: `recent`'s order, then any app running it leaves out; what is not as it should be is left out.
/// `name` names an app that is not the shell's own.
fn entries(state: &Value, name: impl Fn(&str) -> Option<String>) -> Vec<Entry> {
    let list = |key: &str| state[key].as_array().map(Vec::as_slice).unwrap_or_default();
    let running = list("running");
    let mut out: Vec<Entry> = vec![];
    for (item, recent) in list("recent").iter().map(|a| (a, true)).chain(running.iter().map(|a| (a, false))) {
        let Some(app) = item["app"].as_str().filter(|a| !a.is_empty() && *a != crate::apps::LAUNCHER) else { continue }; // Home is not on the list
        if out.iter().any(|e| e.app == app) {
            continue;
        }
        let run = running.iter().find(|r| r["app"] == app);
        let own = home::APPS.iter().find(|a| a.id == app).map(|a| a.name.to_string());
        out.push(Entry {
            app: app.into(),
            name: own.or_else(|| name(app)).filter(|n| !n.is_empty()).unwrap_or_else(|| app.into()),
            let_go: recent && run.is_none() && item["letGo"] == true,
            running: run.is_some(),
            reason: run.and_then(|r| r["reason"].as_str()).unwrap_or_default().into(),
            locked: run.is_some_and(|r| r["locked"] == true),
        });
    }
    out
}

/// "recording" as a chip says it.
fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

pub struct Switcher {
    ui: slint::Weak<Shell>,
    entries: Vec<Entry>,
    /// The app on the screen as the switcher opened.
    front: Option<&'static str>,
    /// The engine has answered: until then nothing is said of an empty list.
    read: bool,
    cursor: Cursor,
    stop: Stop,
    /// Whether the view follows the cursor: a move does, a touch's scroll does not.
    follow: bool,
    /// The cursor is on Clear all, above the rows.
    on_clear: bool,
    rows: Rc<VecModel<AppRow>>,
}

impl Switcher {
    pub fn open(ui: &Shell, front: Option<&'static str>) -> Switcher {
        let rows = Rc::new(VecModel::default());
        let state = ui.global::<SwitcherState>();
        state.set_rows(ModelRc::from(rows.clone()));
        let mut s = Switcher { ui: ui.as_weak(), entries: vec![], front, read: false, cursor: Cursor::default(), stop: Stop::Row, follow: true, on_clear: false, rows };
        s.show();
        state.set_open(true);
        s
    }

    pub fn close(&self) {
        if let Some(ui) = self.ui.upgrade() {
            let state = ui.global::<SwitcherState>();
            state.set_open(false);
            state.set_clear_cursor(false);
        }
    }

    /// The engine's memory.state.
    pub fn read(&mut self, state: &Value, name: impl Fn(&str) -> Option<String>) {
        let on = self.cursor.at.and_then(|at| self.entries.get(at)).map(|e| e.app.clone());
        self.entries = entries(state, name);
        let kept = on.as_ref().and_then(|app| self.entries.iter().position(|e| e.app == *app));
        self.cursor.at = if !self.read {
            self.entries.iter().position(|e| Some(e.app.as_str()) != self.front).or(Some(0))
        } else {
            kept.or(self.cursor.at).or(Some(0))
        };
        if kept.is_none() || !self.stops().contains(&self.stop) {
            self.stop = Stop::Row;
        }
        if !self.can_clear() {
            self.on_clear = false;
        }
        self.read = true;
        self.show();
    }

    fn count(&self) -> usize {
        self.entries.len()
    }

    /// The stops of the cursor's row.
    fn stops(&self) -> &'static [Stop] {
        match self.cursor.at.and_then(|at| self.entries.get(at)) {
            Some(e) if e.running => &[Stop::Row, Stop::Lock, Stop::Close],
            Some(_) => &[Stop::Row, Stop::Close],
            None => &[Stop::Row],
        }
    }

    /// Whether the cursor is on Clear all (the top bar shows it there where the switcher takes the screen).
    pub fn on_clear(&self) -> bool {
        self.on_clear
    }

    /// Whether Clear all would close any app.
    pub fn can_clear(&self) -> bool {
        !self.clearable().is_empty()
    }

    fn clearable(&self) -> Vec<String> {
        self.entries.iter().filter(|e| !e.locked && e.reason.is_empty()).map(|e| e.app.clone()).collect()
    }

    fn line(&self, e: &Entry) -> &'static str {
        match e {
            _ if e.locked => "Locked: stays in memory",
            _ if e.let_go => "Closed to free memory",
            _ if self.front == Some(e.app.as_str()) => "On the screen",
            _ => "In memory",
        }
    }

    fn row(&self, i: usize) -> AppRow {
        let at = self.cursor.at == Some(i);
        let Some(e) = self.entries.get(i) else {
            return AppRow::default();
        };
        AppRow {
            name: e.name.as_str().into(),
            line: self.line(e).into(),
            icon: home::APPS.iter().find(|a| a.id == e.app).map_or(5, |a| a.icon),
            chip: capitalized(&e.reason).into(),
            locked: e.locked,
            dimmed: e.let_go,
            lock: e.running,
            close: true,
            can_close: !e.locked,
            enabled: true,
            cursor: if at && !self.on_clear { self.stop as i32 } else { -1 },
        }
    }

    pub fn clear(&self) -> Outcome {
        match self.clearable() {
            apps if apps.is_empty() => Outcome::Stay,
            apps => Outcome::Clear(apps),
        }
    }

    pub fn show(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let state = ui.global::<SwitcherState>();
        let view = state.get_rows_view().max(1) as usize;
        let at = self.cursor.at;
        let fitted = Cursor { at: at.filter(|_| self.follow), ..self.cursor }.fitted(self.count(), view / crate::nav::UNIT, view);
        self.cursor = Cursor { at: at.filter(|_| self.count() > 0).map(|a| a.min(self.count() - 1)), ..fitted };
        crate::setlist::update_held(&self.rows, self.cursor.range().map(|i| self.row(i)).collect(), state.get_held() && self.cursor.limit() > 0);
        if !self.can_clear() {
            self.on_clear = false;
        }
        state.set_empty(self.read && self.entries.is_empty());
        state.set_clear_cursor(self.on_clear);
        state.set_total(self.count() as i32);
        state.set_first(self.cursor.first as i32);
        state.set_shift(self.cursor.shift as i32);
    }

    /// The touch's view, `offset` thousandths of a row from the top; the cursor stays where it is.
    pub fn scroll_to(&mut self, offset: i32) {
        self.cursor = self.cursor.scrolled(offset.max(0) as usize);
        self.follow = false;
        self.show();
    }

    fn rows_by(&mut self, by: i64) {
        // Up past the first row is Clear all; down from it the first row again.
        if self.on_clear || (by < 0 && self.cursor.at.is_none_or(|at| at as i64 + by < 0)) {
            self.on_clear = by < 0 && self.can_clear();
            self.cursor = self.cursor.moved(i64::MIN); // the first row, where down from it goes
            self.stop = Stop::Row;
            self.follow = true;
            return;
        }
        self.cursor = self.cursor.moved(by);
        self.stop = Stop::Row;
        self.follow = true;
    }

    /// Along the row's stops: the second knob, DEC and INC, the left and right keys.
    pub fn sideways(&mut self, by: i32) {
        if self.on_clear {
            return;
        }
        let stops = self.stops();
        let at = stops.iter().position(|s| *s == self.stop).unwrap_or(0) as i64;
        self.stop = stops[(at + i64::from(by)).clamp(0, stops.len() as i64 - 1) as usize];
        self.follow = true;
        self.show();
    }

    fn press(&self, at: usize, stop: Stop) -> Outcome {
        match (self.entries.get(at), stop) {
            (Some(e), Stop::Row) => Outcome::Open(e.clone()),
            (Some(e), Stop::Lock) if e.running => Outcome::Lock(e.clone()),
            (Some(_), Stop::Lock) => Outcome::Stay,
            (Some(e), Stop::Close) => Outcome::Close(e.clone()),
            (None, _) => Outcome::Stay,
        }
    }

    pub fn act(&mut self, action: Action) -> Outcome {
        match action {
            Action::Move { pane: Some(1..), by } => self.sideways(by),
            Action::Arrow { dx, dy: 0 } => self.sideways(dx),
            Action::Move { by, .. } | Action::Arrow { dy: by, .. } => self.rows_by(by.into()),
            Action::Page(by) => self.rows_by(i64::from(by) * self.cursor.per_page.max(1) as i64),
            Action::End(by) => self.rows_by(i64::from(by) * self.count() as i64),
            Action::Confirm(_) if self.on_clear => return self.clear(),
            Action::Confirm(_) => return self.cursor.at.map_or(Outcome::Stay, |at| self.press(at, self.stop)),
            Action::Cancel(_) => return Outcome::Dismiss,
            Action::Reset => {}
        }
        self.show();
        Outcome::Stay
    }

    /// A tap on stop `stop` of row `row` of those shown.
    pub fn tap(&mut self, row: i32, stop: i32) -> Outcome {
        let at = self.cursor.first + row.max(0) as usize;
        if at >= self.count() {
            return Outcome::Stay;
        }
        self.cursor.at = Some(at);
        self.on_clear = false;
        self.stop = [Stop::Row, Stop::Lock, Stop::Close][stop.clamp(0, 2) as usize];
        self.show();
        self.press(at, self.stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(state: Value) -> Vec<Entry> {
        entries(&state, |app| (app == "com.example.looper").then(|| "Looper".to_string()))
    }

    #[test]
    fn the_list_is_the_recent_order_with_what_the_engine_says_of_each() {
        let list = of(json!({
            "running": [{"app": "com.example.looper", "reserve": 1, "reason": "recording", "locked": true}, {"app": "com.example.late", "reason": "", "locked": false}],
            "recent": [{"app": "oscairn.library", "letGo": false}, {"app": "com.example.looper", "letGo": false}, {"app": "com.example.old", "letGo": true}],
        }));
        let looper = Entry { app: "com.example.looper".into(), name: "Looper".into(), let_go: false, running: true, reason: "recording".into(), locked: true };
        assert_eq!(list.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Library", "Looper", "com.example.old", "com.example.late"], "an unknown name is its id; a running app never goes unlisted");
        assert_eq!(list[1], looper);
        assert_eq!(list.iter().map(|e| (e.let_go, e.running)).collect::<Vec<_>>(), [(false, false), (false, true), (true, false), (false, true)]);
    }

    #[test]
    fn a_wrong_typed_state_lists_only_what_can_be_read() {
        for state in [json!(null), json!({}), json!({"recent": "x", "running": 5}), json!({"recent": [1, null, {"app": 7}, {"app": ""}, {}]})] {
            assert_eq!(of(state.clone()), [], "{state}");
        }
        let list = of(json!({"recent": [{"app": "a", "letGo": "yes"}, {"app": "a", "letGo": true}], "running": [{"app": "b", "reason": 4, "locked": "no"}]}));
        assert_eq!(list.iter().map(|e| (e.app.as_str(), e.let_go, e.locked, e.reason.as_str())).collect::<Vec<_>>(), [("a", false, false, ""), ("b", false, false, "")]);
    }

    #[test]
    fn a_reason_is_a_chips_word() {
        assert_eq!((capitalized("recording"), capitalized("élan"), capitalized("")), ("Recording".into(), "Élan".into(), String::new()));
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell's glue for the app switcher (switcher.rs, #274): opened from the top bar and by a panel button mapped to
//! `apps`, its list read from memory.state as it opens and after each thing done in it, and what is chosen done: an app
//! opened where it was left, locked or unlocked (memory.lock, memory.unlock), closed (memory.letGo, asked first when it
//! is busy), or every app that may be closed (the header's Clear all button).

use super::*;
use crate::switcher::{Entry, Outcome, Switcher};

impl App {
    /// Opens the switcher, or puts it away when it is open. A question or the text keyboard is answered first.
    pub(super) fn switch_apps(&mut self) {
        if self.embedded {
            return;
        }
        // Under an app's surface on the device's compositor (#263) nobody would see it: this UI comes back first.
        #[cfg(unix)]
        if self.app_in_front() {
            self.compositor.show(0);
            self.close_switcher();
        }
        if self.switcher.is_some() {
            return self.close_switcher();
        }
        if self.question.is_some() || self.keyboard.is_some() {
            return;
        }
        let Some(ui) = self.ui() else { return };
        self.close_piano();
        self.close_menu();
        self.close_tempo();
        self.bar_at = None;
        self.show_bar();
        self.switcher = Some(Switcher::open(&ui, crate::windows::app_of(self.screen)));
        self.follow_play_params();
        self.send(Request::Memory, "memory.state", json!({}));
    }

    /// The panel button between the Library and the Performance app (#275): to the Library from any screen, and from it to the
    /// screen the Performance app was left on. A question or the text keyboard is answered first.
    pub(super) fn switch_library(&mut self) {
        // Under an app's surface nobody sees the screen: this UI comes back first, and a Library under it is gone to, not left.
        #[cfg(unix)]
        let hidden = self.app_in_front();
        #[cfg(not(unix))]
        let hidden = false;
        #[cfg(unix)]
        if hidden {
            self.compositor.show(0);
        }
        if self.question.is_some() || self.keyboard.is_some() || (hidden && self.screen == Screen::Library) {
            return;
        }
        if self.screen != Screen::Library {
            return self.go(Screen::Library);
        }
        let screen = self.left.take().unwrap_or(Screen::Play);
        self.go(screen);
    }

    pub(super) fn close_switcher(&mut self) {
        if let Some(s) = self.switcher.take() {
            s.close();
        }
        self.closing = None;
        self.follow_play_params();
    }

    /// memory.state answered: the list again.
    pub(super) fn switcher_read(&mut self, state: &Value) {
        let Some(s) = self.switcher.as_mut() else { return };
        // The apps found are read from the disk, and only for a name the shell does not know.
        let found = std::cell::OnceCell::new();
        s.read(state, |app| found.get_or_init(crate::apps::Registry::found).app(app).map(|m| m.name.clone()));
        self.show_bar(); // whether Clear all closes anything
    }

    pub(super) fn switcher_act(&mut self, action: Action) {
        let outcome = self.switcher.as_mut().map(|s| s.act(action));
        self.switcher_outcome(outcome);
        if self.sub_shown.is_some() {
            self.show_bar(); // the bar's Clear all has the cursor there
        }
    }

    pub(super) fn switcher_tap(&mut self, row: i32, stop: i32) {
        let outcome = self.switcher.as_mut().map(|s| s.tap(row, stop));
        self.switcher_outcome(outcome);
    }

    pub(super) fn switcher_clear(&mut self) {
        let outcome = self.switcher.as_ref().map(|s| s.clear());
        self.switcher_outcome(outcome);
    }

    fn switcher_outcome(&mut self, outcome: Option<Outcome>) {
        match outcome {
            None | Some(Outcome::Stay) => {}
            Some(Outcome::Dismiss) => self.close_switcher(),
            Some(Outcome::Open(e)) => self.switch_to(&e),
            Some(Outcome::Lock(e)) => self.switcher_ask(vec![], if e.locked { "memory.unlock" } else { "memory.lock" }, json!({"app": e.app})),
            Some(Outcome::Close(e)) if e.locked => self.say(&format!("{} is locked. Unlock it to close it.", e.name)),
            Some(Outcome::Close(e)) if !e.reason.is_empty() => {
                self.open_notice(self.screen, &format!("Close {}?", e.name), &format!("It is busy: {}. Closing it stops that.", e.reason), &["Close", "Cancel"]);
                self.closing = Some(e.app);
            }
            Some(Outcome::Close(e)) => self.close_app(e.app, false),
            Some(Outcome::Clear(apps)) => apps.into_iter().for_each(|app| self.close_app(app, false)),
        }
    }

    pub(super) fn close_app(&mut self, app: String, force: bool) {
        let params = if force { json!({"app": app, "force": true}) } else { json!({"app": app}) };
        self.switcher_ask(vec![app], "memory.letGo", params);
    }

    /// Asks the engine, then for the list as it is after it (one connection answers in order).
    fn switcher_ask(&mut self, closes: Vec<String>, method: &str, params: Value) {
        self.send(Request::Switcher(closes), method, params);
        self.send(Request::Memory, "memory.state", json!({}));
    }

    /// The engine let `app` go: its screen, if it is one of the shell's, goes too.
    pub(super) fn app_closed(&mut self, app: &str) {
        if self.front == Some(app) {
            self.front = None; // opened again, it is told in front again
        }
        if app == "oscairn.performance" {
            self.left = None;
        }
        if crate::windows::app_of(self.screen) == Some(app) {
            return self.go(Screen::Home);
        }
        if let Some(window) = crate::windows::APPS.iter().position(|a| a.0 == app).map(|i| i + 1).filter(|w| *w != self.id && crate::windows::multi()) {
            go_in(window, Screen::Home); // hides it, as its close box does
        }
    }

    /// Opens an app of the list: in its window where apps have windows, else on its screen; the Performance app where it was left.
    fn switch_to(&mut self, e: &Entry) {
        if !crate::windows::APPS.iter().any(|a| a.0 == e.app) {
            // shortcut: an app that runs as a program of its own has no screen in the shell yet; open it here once it has.
            return self.say(&format!("{} has no screen to show yet.", e.name));
        }
        self.open_shortcut(&e.app);
    }

    /// Home from the bar: in an app's window, Home is the window beside it, brought forward, and the app window stays.
    /// Not in embedded mode: there is no Home.
    pub(super) fn bar_home(&mut self) {
        if self.embedded {
            return;
        }
        if self.id == 0 || !crate::windows::front_home() {
            self.go(Screen::Home);
        }
    }

    /// Opens an app of the shell's own as the switcher does (#942): a bar's shortcut. Nothing for an app it does not have; a
    /// question or the text keyboard is answered first.
    pub(super) fn open_shortcut(&mut self, app: &str) {
        if self.question.is_some() || self.keyboard.is_some() {
            return;
        }
        let here = crate::windows::app_of(self.screen) == Some(app);
        let Some(first) = crate::windows::APPS.iter().find(|a| a.0 == app).map(|a| a.1) else { return };
        self.close_switcher();
        if here {
            return;
        }
        let window = crate::windows::window_of(first);
        if window != self.id && crate::windows::open(window, None) {
            return;
        }
        let screen = if first == Screen::Play { self.left.take().unwrap_or(first) } else { first };
        self.go(screen);
    }
}

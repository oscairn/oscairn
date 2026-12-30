// SPDX-License-Identifier: AGPL-3.0-or-later
//! A plugin's own screen on the plugin page (RFC 0048 steps 6 and 7, #396, #397). While the page shows and its pick is the
//! plugin's own UI (the top bar's "Plugin's screen"), the shell runs the UI module through the apps' host
//! (`apps/plugin_ui.rs`) and, under the device's compositor, shows its surface below the top bar. It is stopped when the
//! page goes or the pick changes. The panel's navigation goes to the shell's focus handling (`focus.rs`), never to the
//! module as keys: the dial, the arrows, the page buttons, OK, DEC and INC move the shell's cursor and become the calls the
//! module answers. A move into the top bar's pane gives the bar the cursor, the toggle included. A short Back drops the
//! cursor, then leaves the page. Back held (`HOLD`) always opens the generated editor. So do a module that cannot start,
//! one that crashes, hangs or goes over its memory (the host reports it, and the bar says so), and the bar's toggle.
//! Back held is timed from the computer keyboard's press and release. The panel's Back is a short Back only: the engine's
//! navigation totals say when a confirming control is let go, not Back.
//!
//! shortcut: no transport yet carries a module's focus map to the shell or the shell's calls to the module. The RFC says
//! its UI channel, but the engine relays UI channels only between a plugin and its UIs. Until one does, every module is
//! touch-only: the keys reach nothing in it, and Back, Back held and the toggle still get out. `own_map` is where a map
//! arrives and `own_send` where the calls leave, once that transport is decided (#396).

use super::*;
use crate::focus::{Focus, Input, Out};

/// Back held this long on the keyboard is Back held.
const HOLD: Duration = Duration::from_millis(600);
/// The apps' host's tokens for a plugin's own screen, apart from the Library's (small) and Home's (home_glue's, from 1 << 63).
const TOKENS: u64 = 1 << 62;

#[cfg_attr(not(unix), allow(dead_code))] // no compositor there: its surface is never shown
pub(super) struct Own {
    node: u64,
    app: String,
    token: u64,
    /// Its window under the compositor, once both the host's answer and the compositor's surface are there.
    group: Option<i32>,
    window: Option<u32>,
    focus: Focus,
    /// The keyboard's Back pressed and not yet let go, and the timer that makes it Back held.
    back: Option<Instant>,
    hold: slint::Timer,
}

#[cfg(test)]
thread_local! {
    /// Tests: what was asked of the apps' host (the app and its token, or the app closed), and the calls sent to the module.
    pub(super) static ASKED: RefCell<Vec<(String, Option<u64>)>> = const { RefCell::new(Vec::new()) };
    pub(super) static SENT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

impl App {
    /// After every event: the plugin page's own screen runs while the page shows and picks it, and stops otherwise.
    pub(super) fn own_sync(&mut self) {
        let want = if self.screen == Screen::Params && !self.embedded { self.params.own_module().cloned() } else { None };
        let node = self.params.node();
        if self.own.as_ref().is_some_and(|o| want.is_none() || o.node != node) {
            self.own_close();
        }
        if let (None, Some(module)) = (&self.own, want) {
            self.own_open(node, &module);
        }
    }

    fn own_open(&mut self, node: u64, module: &oscairn_package::ui::Module) {
        let found = self.last_graph["nodes"].as_array().and_then(|n| n.iter().find(|n| n["id"].as_u64() == Some(node)));
        let name = found.and_then(|n| n["name"].as_str()).unwrap_or("plugin");
        // Its package's folder: the one its build is in (the install keeps `ui/` beside the bundle, as `Layouts/`).
        let package = found.and_then(|n| n["plugin"]["path"].as_str()).and_then(|b| std::path::Path::new(b).parent());
        let manifest = match (u32::try_from(node), package) {
            (Ok(n), Some(p)) => crate::apps::plugin_ui::manifest(n, name, p, &module.path, module.memory, self.params.own_inputs()),
            _ => Err(format!("The {name} screen's package is not on this device")),
        };
        let manifest = match manifest {
            Ok(m) => m,
            Err(e) => return self.own_off(&e),
        };
        self.own_asked += 1;
        let token = TOKENS + self.own_asked % TOKENS;
        let hold = slint::Timer::default();
        self.own = Some(Own { node, app: manifest.id.clone(), token, group: None, window: None, focus: Focus::default(), back: None, hold });
        #[cfg(test)]
        ASKED.with(|a| a.borrow_mut().push((manifest.id.clone(), Some(token))));
        #[cfg(not(test))]
        self.ask_app(manifest, crate::apps::OPEN, "", token);
    }

    /// Stops the module, which is no crash, and gives the screen back to the shell.
    fn own_close(&mut self) {
        let Some(o) = self.own.take() else { return };
        #[cfg(test)]
        ASKED.with(|a| a.borrow_mut().push((o.app.clone(), None)));
        #[cfg(all(unix, not(test)))]
        if let Some(host) = &self.apps_host {
            host.close(&o.app);
        }
        #[cfg(unix)]
        if o.window.is_some_and(|w| w == self.compositor.front) {
            self.compositor.show(0);
        }
        #[cfg(not(unix))]
        drop(o);
    }

    /// The generated editor instead of the plugin's own screen; `why`, when there is one, said in the bar.
    fn own_off(&mut self, why: &str) {
        self.own_close();
        self.params.own_generated();
        self.show_bar(); // the toggle off
        if !why.is_empty() {
            self.say(why);
        }
    }

    /// The host's answer to an OPEN of the module: its process group, or why it did not start. True when it was one.
    pub(super) fn own_answered(&mut self, token: u64, answer: &Result<String, String>) -> bool {
        if !(TOKENS..TOKENS << 1).contains(&token) {
            return false;
        }
        if self.own.as_ref().is_none_or(|o| o.token != token) {
            return true; // a module closed since
        }
        match answer.as_ref().map(|a| a.parse::<i32>().ok().filter(|g| *g > 0)) {
            Ok(Some(group)) => {
                if let Some(o) = self.own.as_mut() {
                    o.group = Some(group);
                }
                self.own_surface();
            }
            Ok(None) => self.own_off(""), // canceled
            Err(why) => {
                let why = why.clone();
                self.own_off(&why);
            }
        }
        true
    }

    /// What the host reports of the module (it crashed, hung, used too much memory): the generated editor shows. The
    /// report itself is said by `app_stopped`.
    pub(super) fn own_stopped(&mut self, app: &str) {
        if self.own.as_ref().is_some_and(|o| o.app == app) {
            self.own_off("");
        }
    }

    /// Its surface in front, once the compositor has one of its process group's.
    pub(super) fn own_surface(&mut self) {
        #[cfg(unix)]
        {
            let Some(group) = self.own.as_ref().filter(|o| o.window.is_none()).and_then(|o| o.group) else { return };
            if let Some(window) = self.compositor.window_of(group) {
                if let Some(o) = self.own.as_mut() {
                    o.window = Some(window);
                }
                self.compositor.show(window);
            }
        }
    }

    /// Whether the module's surface is in front.
    pub(super) fn own_shown(&self) -> bool {
        #[cfg(unix)]
        return self.own.as_ref().and_then(|o| o.window).is_some_and(|w| w == self.compositor.front);
        #[cfg(not(unix))]
        false
    }

    /// The module's surface in front and the top bar without the cursor: the panel's navigation is the focus handling's.
    pub(super) fn own_in_front(&self) -> bool {
        self.bar_at.is_none() && self.own_shown()
    }

    /// The panel's navigation while the module is in front.
    pub(super) fn own_act(&mut self, action: Action) {
        let input = match action {
            // The top bar's pane: the bar takes the cursor, as on any screen.
            Action::Move { pane: Some(2..), .. } => {
                self.bar_enter(action);
                return;
            }
            Action::Move { by, .. } => Input::Move(by),
            Action::Arrow { dx, dy } => Input::Arrow { dx, dy },
            Action::Page(by) => Input::Section(by),
            Action::End(by) => Input::End(by),
            Action::Confirm(_) => Input::Confirm,
            Action::Cancel(_) => Input::Cancel,
            Action::Reset => return,
        };
        self.own_input(input);
    }

    /// DEC and INC, or an encoder's turn, while the module is in front: they adjust the focused target.
    pub(super) fn own_turn(&mut self, by: i32) {
        self.own_input(Input::Turn(by));
    }

    fn own_input(&mut self, input: Input) {
        let Some(o) = self.own.as_mut() else { return };
        match o.focus.input(input) {
            Out::Nothing => {}
            Out::Back => self.bar_back(),
            Out::Generated => self.own_off(""),
            out => self.own_send(out),
        }
    }

    /// A focus map from the module.
    #[cfg_attr(not(test), allow(dead_code))] // see the shortcut above
    pub(super) fn own_map(&mut self, message: &[u8]) {
        let Some(o) = self.own.as_mut() else { return };
        // A refused map leaves the last good one: the module is no reason to say anything to the person.
        if let Ok(out) = o.focus.declare(message) {
            self.own_send(out);
        }
    }

    fn own_send(&mut self, out: Out) {
        let Some(_message) = out.message() else { return };
        #[cfg(test)]
        SENT.with(|s| s.borrow_mut().push(_message));
    }

    /// The keyboard's Back pressed while the module is in front: held for `HOLD`, it is Back held. True when taken.
    pub(super) fn own_back_down(&mut self) -> bool {
        let id = self.id;
        let Some(o) = self.own.as_mut() else { return false };
        if o.back.is_none() {
            o.back = Some(Instant::now()); // a key's repeat while held starts nothing again
            o.hold.start(slint::TimerMode::SingleShot, HOLD, move || with_app(id, |a| a.own_back_up(true)));
        }
        true
    }

    /// The keyboard's Back let go (`held` false), or held for `HOLD`.
    pub(super) fn own_back_up(&mut self, held: bool) {
        let Some(o) = self.own.as_mut() else { return };
        let Some(at) = o.back.take() else { return };
        o.hold.stop();
        self.own_input(if held || at.elapsed() >= HOLD { Input::BackHeld } else { Input::Cancel });
    }
}

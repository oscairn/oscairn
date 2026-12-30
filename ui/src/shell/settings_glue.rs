// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell's glue for the Settings app (settings_app.rs): the requests its pages ask sent (a step the engine refused as
//! busy is sent again after its delay), the menu and the question a page has ready opened over it, and the question's
//! answer.

use super::*;

/// The theme the user's choice names was shown by the watcher of `appearance.txt` (another program chose it): the
/// Appearance page marks it.
pub fn theme_followed() {
    with_app(0, |a| {
        if a.screen == Screen::Settings {
            a.on_settings(|s| s.theme_shown());
        }
    })
}

/// Looks for the work's end every few frames, only while there is some.
fn await_work(id: usize, awaited: std::sync::mpsc::Receiver<crate::settings_diagnostics::Done>) {
    slint::Timer::single_shot(Duration::from_millis(50), move || match awaited.try_recv() {
        Ok(done) => with_app(id, |a| a.on_settings(|s| s.worked(done))),
        Err(std::sync::mpsc::TryRecvError::Empty) => await_work(id, awaited),
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
    });
}

impl App {
    /// Something for the Settings app, then what it asks the engine sent, and the menu or question it has ready opened.
    pub(super) fn on_settings<R>(&mut self, f: impl FnOnce(&mut settings_app::Screen) -> R) -> R {
        let r = f(&mut self.settings);
        let mut unsent = vec![];
        for send in std::mem::take(&mut self.settings.out) {
            let call = send.call;
            let (method, params) = (call.method, call.params.clone());
            let kept = matches!(call.step, settings_app::Step::Diagnostics(_)).then(|| call.clone());
            let request = Request::SettingsApp(call);
            match send.after {
                None => {
                    if !self.sent(request, method, params) {
                        unsent.extend(kept);
                    }
                }
                Some(after) => {
                    let id = me();
                    slint::Timer::single_shot(after, move || with_app(id, |a| a.send(request, method, params)));
                }
            }
        }
        self.settings_work(unsent);
        // The bar's shortcuts chosen: every window's bar follows, from the event loop, as this window's app is borrowed now.
        if let Some(list) = self.settings.take_shortcuts() {
            slint::Timer::single_shot(Duration::ZERO, move || {
                for w in 0..crate::windows::COUNT {
                    with_app(w, |a| {
                        a.shortcuts = list.clone();
                        a.show_bar();
                    });
                }
            });
        }
        // The on-screen keyboard's switch: every window's bar follows, from the event loop, as the shortcuts do.
        if let Some(on) = self.settings.take_screen_keys() {
            slint::Timer::single_shot(Duration::ZERO, move || {
                for w in 0..crate::windows::COUNT {
                    with_app(w, |a| a.offer_screen_keys(on));
                }
            });
        }
        // A theme chosen, the bar's meters, the control popup's switch or the Tab placement changed are shown from the event loop: putting a
        // theme in the window runs the handlers of the screens, which this cannot be inside of.
        let (theme, meters, popup, placement) = self.settings.take_look();
        if let Some(popup) = popup {
            slint::Timer::single_shot(Duration::ZERO, move || {
                for w in 0..crate::windows::COUNT {
                    with_app(w, |a| {
                        a.popup_on = popup;
                        a.popup_first = false;
                        if !popup {
                            a.hide_popup();
                        }
                        a.subscribe_controls();
                    });
                }
            });
        }
        if theme.is_some() || meters.is_some() || placement.is_some() {
            let weak = self.ui.clone();
            let id = me();
            slint::Timer::single_shot(Duration::ZERO, move || {
                let Some(ui) = weak.upgrade() else { return };
                // Apply theme, tab placement, and top-bar meter settings across every open window at once.
                let mut all: Vec<Shell> = (1..crate::windows::COUNT).filter_map(crate::windows::window).collect();
                let mut has_main = false;
                with_app(0, |a| {
                    if let Some(main) = a.ui() {
                        has_main = true;
                        all.push(main);
                    }
                });
                if (id == 0 && !has_main) || (id > 0 && crate::windows::window(id).is_none()) {
                    all.push(ui);
                }
                for w in all {
                    if let Some(theme) = &theme {
                        crate::theme::apply(&w, theme);
                    }
                    if let Some(placement) = placement {
                        w.global::<crate::Theme>().set_tab_placement_setting(placement);
                    }
                    if let Some(meters) = meters {
                        show_settings(&w, meters);
                    }
                }
            });
        }
        // The Packages page: the Library's Package Manager, opened from the event loop and closed back onto Settings (#991).
        if let Some(view) = self.settings.take_manager() {
            let id = me();
            slint::Timer::single_shot(Duration::ZERO, move || with_app(id, |a| a.open_manager(view)));
        }
        if let Some((title, items)) = self.settings.take_menu() {
            self.open_menu(Screen::Settings, &title, items);
        }
        if let Some((title, message, choices)) = self.settings.take_notice() {
            self.open_notice(Screen::Settings, &title, &message, &choices.iter().map(String::as_str).collect::<Vec<_>>());
            let warning = self.settings.take_notice_warning();
            self.notice_warning(&warning);
            if let Some(i) = self.settings.take_notice_hold() {
                self.notice_hold(i);
            }
        }
        if let Some((title, text)) = self.settings.take_prompt() {
            self.open_keyboard(Screen::Settings, &title, &text);
        }
        #[cfg(feature = "widgets")]
        if crate::widgets::take_installed() {
            self.check_widgets();
        }
        if self.settings.take_rescan_plugins() {
            self.rescan_plugins();
        }
        if self.screen == Screen::Settings {
            self.show_bar();
        }
        r
    }

    /// What the Diagnostics page reads and writes, off the UI thread, and the calls of its that had no engine to go to: answered
    /// as failed, as what it collects is wanted most then.
    fn settings_work(&mut self, unsent: Vec<settings_app::Call>) {
        let id = me();
        for work in self.settings.take_work() {
            let (done, awaited) = std::sync::mpsc::channel();
            std::thread::spawn(move || done.send(work()));
            await_work(id, awaited);
        }
        for (after, done) in self.settings.take_later() {
            slint::Timer::single_shot(after, move || with_app(id, |a| a.on_settings(|s| s.worked(done))));
        }
        for call in unsent {
            let why = crate::client::Error { code: 0, message: "no engine".into(), data: Default::default() };
            self.on_settings(|s| s.reply(call, Err(why)));
        }
    }

    /// A navigation action or tap for the Settings app, and where it takes the shell.
    pub(super) fn settings_act(&mut self, f: impl FnOnce(&mut settings_app::Screen) -> settings_app::Outcome) {
        match self.on_settings(f) {
            settings_app::Outcome::Back => self.go(Screen::Home),
            settings_app::Outcome::Prompt(title, text) => self.open_keyboard(Screen::Settings, &title, &text),
            settings_app::Outcome::Stay => {}
        }
    }
}

/// Tests: the folders the Settings app keeps the theme and the top bar's choice in, and the themes it lists.
#[cfg(test)]
pub fn settings_folders(config: Option<PathBuf>, places: crate::theme::Places) {
    with_app(0, |a| a.settings.set_folders(config, places))
}

/// Tests: the folder the Appearance page's theme chooser starts in.
#[cfg(test)]
pub fn settings_files_dir(dir: PathBuf) {
    with_app(0, |a| a.settings.set_files_dir(dir))
}

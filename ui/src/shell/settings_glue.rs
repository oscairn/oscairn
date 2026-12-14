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

/// A theme install's thread is done (settings_look.rs): the Settings app that started it takes its outcome.
pub fn theme_installed() {
    for id in 0..WINDOWS {
        with_app(id, |a| {
            if a.settings.is_installing() {
                a.on_settings(|s| s.theme_installed());
            }
        })
    }
}

impl App {
    /// Something for the Settings app, then what it asks the engine sent, and the menu or question it has ready opened.
    pub(super) fn on_settings<R>(&mut self, f: impl FnOnce(&mut settings_app::Screen) -> R) -> R {
        let r = f(&mut self.settings);
        for send in std::mem::take(&mut self.settings.out) {
            let call = send.call;
            let (method, params) = (call.method, call.params.clone());
            let request = Request::SettingsApp(call);
            match send.after {
                None => self.send(request, method, params),
                Some(after) => {
                    let id = me();
                    slint::Timer::single_shot(after, move || with_app(id, |a| a.send(request, method, params)));
                }
            }
        }
        // A theme chosen, the bar's meters or the control popup's switch changed are shown from the event loop: putting a
        // theme in the window runs the handlers of the screens, which this cannot be inside of.
        let (theme, meters, popup) = self.settings.take_look();
        if let Some(popup) = popup {
            self.popup_on = popup;
            self.popup_first = false;
            if !popup {
                self.hide_popup();
            }
            self.subscribe_controls();
        }
        if theme.is_some() || meters.is_some() {
            let weak = self.ui.clone();
            let id = me();
            slint::Timer::single_shot(Duration::ZERO, move || {
                let Some(ui) = weak.upgrade() else { return };
                if let Some(theme) = &theme {
                    crate::theme::apply(&ui, theme);
                }
                if let Some(meters) = meters {
                    show_settings(&ui, meters);
                    // Chosen in the Settings window: the main window's bar follows at once.
                    if id != 0 {
                        with_app(0, |a| {
                            if let Some(main) = a.ui() {
                                show_settings(&main, meters);
                            }
                        });
                    }
                }
            });
        }
        if let Some((title, items)) = self.settings.take_menu() {
            self.open_menu(Screen::Settings, &title, items);
        }
        if let Some((title, message, choices)) = self.settings.take_notice() {
            self.open_notice(Screen::Settings, &title, &message, &choices.iter().map(String::as_str).collect::<Vec<_>>());
        }
        if self.screen == Screen::Settings {
            self.show_bar();
        }
        r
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

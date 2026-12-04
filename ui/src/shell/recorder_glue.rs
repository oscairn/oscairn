// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell's glue for the Recorder app (recorder.rs): the requests it asks sent (one refused as busy is sent again after
//! its delay), the menu and the question it has ready opened over it, and what its actions take the shell to.

use super::*;

impl App {
    /// Something for the Recorder, then what it asks the engine sent, and the menu or question it has ready opened.
    pub(super) fn on_recorder<R>(&mut self, f: impl FnOnce(&mut recorder::Screen) -> R) -> R {
        let r = f(&mut self.recorder);
        for send in std::mem::take(&mut self.recorder.out) {
            let call = send.call;
            let (method, params) = (call.method, call.params.clone());
            let request = Request::RecorderApp(call);
            match send.after {
                None => self.send(request, method, params),
                Some(after) => {
                    let id = me();
                    slint::Timer::single_shot(after, move || with_app(id, |a| a.send(request, method, params)));
                }
            }
        }
        if let Some((title, items)) = self.recorder.take_menu() {
            self.open_menu(Screen::Recorder, &title, items);
        }
        if let Some((title, message, choices)) = self.recorder.take_notice() {
            self.open_notice(Screen::Recorder, &title, &message, &choices.iter().map(String::as_str).collect::<Vec<_>>());
        }
        if self.screen == Screen::Recorder {
            self.show_bar();
        }
        self.refresh_wait();
        r
    }

    /// A navigation action or tap for the Recorder, and where it takes the shell.
    pub(super) fn recorder_act(&mut self, f: impl FnOnce(&mut recorder::Screen) -> recorder::Outcome) {
        match self.on_recorder(f) {
            recorder::Outcome::Back => self.go(Screen::Home),
            recorder::Outcome::Prompt(title, text) => self.open_keyboard(Screen::Recorder, &title, &text),
            recorder::Outcome::Stay => {}
        }
    }
}

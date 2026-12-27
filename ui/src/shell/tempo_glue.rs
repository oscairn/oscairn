// SPDX-License-Identifier: AGPL-3.0-or-later
//! The shell's glue for the tempo popup (tempo.rs, #471): opened by the panel's TEMPO button (its first press is the first
//! tap) or from the bar's tempo, its changes sent as transport.set, a number for it typed on the shared keyboard.

use super::*;
use crate::tempo::{Outcome, Popup};

/// A finger's tap's time in milliseconds.
fn now_ms() -> f64 {
    static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64() * 1000.
}

impl App {
    /// `presses` of TEMPO, the last at `at` ms of the engine's clock: each a tap. A question or a text is answered first.
    pub(super) fn tempo_pressed(&mut self, presses: i64, at: f64) {
        if self.tempo.is_none() {
            self.open_tempo();
        }
        self.on_tempo(|t| t.tap(presses, at, true));
    }

    /// The transport's tempo, for the screens that start from it.
    pub(super) fn tempo_known(&mut self, transport: &Value) {
        self.scene.now = transport["tempo"].as_f64();
        self.controls.tempo = self.scene.now;
    }

    pub(super) fn open_tempo(&mut self) {
        if self.embedded {
            return; // the DAW's transport sets the tempo
        }
        // Under an app's surface on the device's compositor nobody would see it: this UI comes back first, as for the open apps.
        #[cfg(unix)]
        if self.app_in_front() {
            self.compositor.show(0);
        }
        if self.question.is_some() || self.keyboard.is_some() || self.tempo.is_some() {
            return;
        }
        let Some(ui) = self.ui() else { return };
        self.close_piano();
        self.close_menu();
        self.close_switcher();
        self.bar_at = None;
        self.show_bar();
        self.tempo = Some(Popup::open(&ui, crate::settings::tempo_change()));
        // Its own read: the bar's is asked only now and then, and says nothing of the clock.
        self.send(Request::Tempo(false), "transport.get", json!({}));
    }

    pub(super) fn close_tempo(&mut self) {
        if let Some(t) = self.tempo.take() {
            t.close();
        }
    }

    pub(super) fn on_tempo<R: Default>(&mut self, f: impl FnOnce(&mut Popup) -> R) -> R {
        let Some(t) = self.tempo.as_mut() else { return R::default() };
        let r = f(t);
        for params in std::mem::take(&mut t.out) {
            self.send(Request::Tempo(true), "transport.set", params);
        }
        r
    }

    /// An answer: to its transport.set (`set`), or to the read as it opened.
    pub(super) fn tempo_reply(&mut self, set: bool, result: Result<Value, Error>) {
        self.on_tempo(|t| match result {
            result if set => t.reply(&result),
            Ok(r) => t.heard(&r),
            Err(_) => {} // the transport topic says it at its next change
        });
    }

    pub(super) fn tempo_act(&mut self, action: Action) {
        let outcome = self.on_tempo(|t| Some(t.act(action, now_ms())));
        self.tempo_outcome(outcome);
    }

    pub(super) fn tempo_press(&mut self, row: i32) {
        let outcome = self.on_tempo(|t| Some(t.press(row.max(0) as usize, now_ms())));
        self.tempo_outcome(outcome);
    }

    fn tempo_outcome(&mut self, outcome: Option<Outcome>) {
        match outcome {
            Some(Outcome::Close) => self.close_tempo(),
            Some(Outcome::Type(text)) => {
                self.open_keyboard(self.screen, "Tempo in BPM", &text);
                if let Some((_, k)) = self.keyboard.as_mut() {
                    k.digits();
                }
            }
            Some(Outcome::Stay) | None => {}
        }
    }
}

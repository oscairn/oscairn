// SPDX-License-Identifier: AGPL-3.0-or-later
//! Quick settings (RFC 0030, "The top bar"): what is reached for while playing, a menu over any screen opened by a touch
//! on the bar's clock or meters or by the bar cursor's last stop. All notes off, Stop, the output level, the way to the
//! tempo's popup, its clock, the touch lock, and the way to the pages of Settings about the rest. And the banner for a plugin that failed,
//! which leads to the Parts list.

use super::*;
use crate::menu::Item;
use crate::settings_app::Id;

/// What a choice does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Quick {
    Failed,
    NotesOff,
    Stop,
    /// The Performance's level on its main output, as a gain.
    Level(f64),
    Tempo,
    Clock(&'static str),
    Page(Id),
    Lock,
}

/// The output levels offered, in dB.
const LEVELS: [f64; 9] = [3., 0., -3., -6., -9., -12., -18., -24., -36.];

fn db(level: f64) -> String {
    if level > 0. { format!("{:.1} dB", 20. * level.log10()).replace('-', "−") } else { "Off".into() }
}

impl App {
    pub(super) fn quick_settings(&mut self) {
        if self.question.is_some() || self.keyboard.is_some() {
            return;
        }
        self.close_piano();
        self.close_menu();
        self.close_switcher();
        self.bar_at = None;
        self.show_bar();
        let mut does: Vec<Quick> = vec![];
        let mut item = |label: String, what: Quick| {
            does.push(what);
            Item::choice(label, does.len() - 1)
        };
        let mut rows = vec![];
        if !self.failed.is_empty() {
            rows.push(item(format!("{}: open the Parts list", self.failed_text()), Quick::Failed));
        }
        rows.push(item("All notes off".into(), Quick::NotesOff));
        if !self.embedded {
            rows.push(Item { enabled: self.playing, ..item("Stop".into(), Quick::Stop) });
        }
        let level = self.last_graph["master"]["level"].as_f64().unwrap_or(1.);
        let gains = LEVELS.iter().map(|d| 10f64.powf(d / 20.)).chain([0.]);
        let levels = gains.map(|g| Item { tick: Some((g - level).abs() < 0.005), ..item(db(g), Quick::Level(g)) }).collect();
        rows.push(Item::sub(format!("Output level: {}", db(level)), levels));
        if self.standalone {
            // The standalone has no DAW: its audio and MIDI devices are its own.
            for (name, page) in [("Audio settings", Id::Audio), ("MIDI and controllers", Id::Controllers)] {
                rows.push(item(name.into(), Quick::Page(page)));
            }
        }
        if self.embedded {
            // In a DAW: the DAW has the transport, the tempo, its clock and the settings; these alone are the plugin's own.
            self.open_menu(self.screen, "Quick settings", rows);
            self.quick = does;
            return;
        }
        rows.push(Item { enabled: !self.midi_clock, ..item(format!("Tempo: {}", self.shown.tempo), Quick::Tempo) });
        let clocks = [("Internal", "internal", false), ("MIDI", "midi", true)].map(|(name, source, midi)| Item { tick: Some(self.midi_clock == midi), ..item(name.into(), Quick::Clock(source)) });
        rows.push(Item::sub(format!("Clock: {}", if self.midi_clock { "MIDI" } else { "Internal" }), clocks.into()));
        for (name, page) in [("Audio settings", Id::Audio), ("MIDI and controllers", Id::Controllers), ("Theme", Id::Appearance)] {
            if self.settings.has(page) {
                rows.push(item(name.into(), Quick::Page(page)));
            }
        }
        rows.push(Item { tick: Some(self.locked), ..item("Touch lock".into(), Quick::Lock) });
        self.open_menu(self.screen, "Quick settings", rows);
        self.quick = does;
    }

    /// All notes off (the bar's Panic, #960, and quick settings' row): every note let go and every plugin taking notes reset.
    pub(super) fn panic(&mut self) {
        self.send(Request::Quick, "notes.panic", json!({}));
    }

    pub(super) fn reset_shift(&mut self) {
        self.send(Request::Quick, "controllers.resetShift", json!({}));
    }

    pub(super) fn quick_do(&mut self, what: Quick) {
        match what {
            Quick::Failed => self.go(Screen::Parts),
            Quick::NotesOff => self.panic(),
            Quick::Stop => self.send(Request::Quick, "transport.set", json!({"playing": false})),
            Quick::Level(level) => {
                let pan = self.last_graph["master"]["pan"].as_f64().unwrap_or(0.);
                self.master_moved(&json!({ "level": level }));
                self.send(Request::Quick, "master.set", json!({"level": level, "pan": pan}));
            }
            Quick::Tempo => self.open_tempo(),
            Quick::Clock(source) => self.send(Request::Quick, "transport.set", json!({"clockSource": source})),
            Quick::Page(page) => {
                self.go(Screen::Settings);
                let open = move |a: &mut App| a.on_settings(|s| s.open_page(page));
                if self.screen == Screen::Settings {
                    open(self)
                } else {
                    with_app(crate::windows::window_of(Screen::Settings), open) // its own window
                }
            }
            Quick::Lock => {
                self.locked = !self.locked;
                if let Some(ui) = self.ui() {
                    ui.global::<Bar>().set_locked(self.locked);
                }
                self.say(if self.locked { "Touch locked: quick settings unlocks it" } else { "Touch unlocked" });
            }
        }
    }

    /// The master moved live: no graph.changed follows it.
    pub(super) fn master_moved(&mut self, master: &Value) {
        for key in ["level", "pan"] {
            if let (Some(v), true) = (master[key].as_f64(), self.last_graph.is_object()) {
                self.last_graph["master"][key] = json!(v);
            }
        }
    }

    /// A touch on the bar while the screens take none: only Back and the status marks do anything. True when it is one.
    pub(super) fn touch_locked(&mut self) -> bool {
        if self.locked {
            self.say("Touch is locked: quick settings unlocks it");
        }
        self.locked
    }

    fn failed_text(&self) -> String {
        let names: Vec<&str> = self.failed.iter().map(|f| f.1.as_str()).collect();
        format!("{} {} silent", names.join(", "), if names.len() == 1 { "is" } else { "are" })
    }

    /// The banner's words for the plugins that failed and have not been looked at; empty when there are none.
    pub(super) fn failed_banner(&self) -> String {
        if self.failed.is_empty() { String::new() } else { format!("{}. The Parts list says why.", self.failed_text()) }
    }

    /// The Parts list, which marks them and says why, has been opened.
    pub(super) fn failures_seen(&mut self) {
        self.failed.clear();
        self.refresh_wait();
    }

    /// The banner touched: the way to what it is about, when it is a plugin.
    pub(super) fn banner_tapped(&mut self) {
        let shown = self.ui().map(|ui| ui.get_engine().to_string()).unwrap_or_default();
        if !shown.is_empty() && shown == self.failed_banner() {
            self.go(Screen::Parts);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_is_said_in_decibels() {
        assert_eq!([1., 0.5, 0.].map(db), ["0.0 dB", "−6.0 dB", "Off"]);
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! The tempo popup (slint/tempo.slint, #471), a sub window over any screen: the tempo with − and +, Tap, a number typed on
//! the shared keyboard, and how a change is made: at once or over seconds, beats or bars, on a curve. The panel's TEMPO
//! button opens it and is the first tap; its later presses tap. A tap on the bar's tempo, or ENTER on it, opens it too.
//! Without touch: it opens with the tempo being changed, so the dial changes it at once; ENTER ends that and the dial moves
//! over the stops; E1 always changes the tempo, the last screen knob its tenths; EXIT closes. Nothing here is an undo step:
//! the transport is set live, as `transport.set` does.

use crate::nav::Action;
use crate::{Shell, TempoState};
use serde_json::{json, Value};
use slint::ComponentHandle;
use std::time::{Duration, Instant};

/// What the engine takes (transport.set).
pub const RANGE: (f64, f64) = (1.0, 1000.0);
/// The curves of a change, as `transport.set` and `scenes.tempo` name them, and in words.
pub const CURVES: [(&str, &str); 3] = [("linear", "Even"), ("exponential", "Exponential"), ("s-curve", "Ease in and out")];
/// How long a change may take: 0 at once, seconds, and beats as negative numbers (the engine's own form in graph.get).
/// A bar is four beats: the transport has no meter.
pub const LENGTHS: [f64; 15] = [0., 1., 2., 4., 8., 16., 30., -1., -2., -4., -8., -16., -32., -64., -128.];
/// Taps further apart than this start anew.
const PAUSE_MS: f64 = 2000.;
/// The beats a tapped tempo is measured over.
const TAPS: i64 = 8;

/// How a tempo is changed: the length (`LENGTHS`' form) and the curve's number.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Change {
    pub length: f64,
    pub curve: usize,
}

impl Change {
    /// Its members in a request: `seconds` or `beats`, and `curve`; none for a change at once.
    pub fn members(self) -> Option<Value> {
        let name = if self.length > 0. {
            "seconds"
        } else if self.length < 0. {
            "beats"
        } else {
            return None;
        };
        Some(json!({name: self.length.abs(), "curve": CURVES[self.curve].0}))
    }

    /// tempo-change.txt's line, the length and the curve's name; anything else is a change at once.
    pub fn read(text: &str) -> Change {
        let mut words = text.split_whitespace();
        let length = words.next().and_then(|w| w.parse::<f64>().ok()).filter(|l| LENGTHS.contains(l)).unwrap_or(0.);
        Change { length, curve: curve_named(words.next()) }
    }

    pub fn text(self) -> String {
        format!("{} {}\n", self.length, CURVES[self.curve].0)
    }

    /// The seconds it takes from `from` to `to` at most: beats at the slower of the two.
    fn seconds(self, from: f64, to: f64) -> f64 {
        if self.length >= 0. { self.length } else { -self.length * 60. / from.min(to).max(RANGE.0) }
    }
}

pub fn curve_named(name: Option<&str>) -> usize {
    CURVES.iter().position(|(n, _)| Some(*n) == name).unwrap_or(0)
}

/// A length in words: "At once", "4 s", "2 beats", "1 bar".
pub fn length_text(length: f64) -> String {
    let count = |n: f64, one: &str| if n == 1. { format!("1 {one}") } else { format!("{n} {one}s") };
    if length == 0. {
        "At once".into()
    } else if length > 0. {
        format!("{length} s")
    } else if length % 4. == 0. {
        count(-length / 4., "bar")
    } else {
        count(-length, "beat")
    }
}

/// The length `by` choices on; one no choice is (a file written by hand) goes to the first.
pub fn length_step(length: f64, by: i64) -> f64 {
    let at = LENGTHS.iter().position(|l| *l == length).map_or(0, |at| at as i64 + by);
    LENGTHS[at.clamp(0, LENGTHS.len() as i64 - 1) as usize]
}

/// A tempo as the popup and the scene's setup say it: a tenth, or a hundredth where it has one.
pub fn bpm_text(bpm: f64) -> String {
    let hundredths = (bpm * 100.).round();
    if hundredths % 10. == 0. { format!("{:.1}", bpm) } else { format!("{:.2}", hundredths / 100.) }
}

/// `bpm` in what the engine takes, to a hundredth.
pub fn held(bpm: f64) -> f64 {
    ((bpm * 100.).round() / 100.).clamp(RANGE.0, RANGE.1)
}

/// A tempo typed: a number, a comma as its point too, held in range.
pub fn typed(text: &str) -> Option<f64> {
    text.trim().replace(',', ".").parse::<f64>().ok().filter(|t| t.is_finite()).map(held)
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Close,
    /// A number asked for on the keyboard, with the tempo it starts from; `entered` takes it.
    Type(String),
}

/// The cursor's stops.
const BPM: usize = 0;
const TAP: usize = 1;
const TYPE: usize = 2;
const LENGTH: usize = 3;
const CURVE: usize = 4;
const STOPS: usize = 5;

pub struct Popup {
    ui: slint::Weak<Shell>,
    /// The engine's tempo as last heard.
    now: Option<f64>,
    midi: bool,
    /// The tempo asked for, and when to stop waiting for the engine's to come to it.
    target: Option<(f64, Instant)>,
    pub change: Change,
    at: usize,
    editing: bool,
    /// When each press was in milliseconds, and its number; a panel's are timed by the engine, a finger's here.
    taps: Vec<(f64, i64)>,
    by_panel: bool,
    /// One transport.set is out at a time; the newest tempo asked meanwhile follows it.
    waiting: bool,
    next: Option<Value>,
    said: String,
    pub out: Vec<Value>,
}

impl Popup {
    pub fn open(ui: &Shell, change: Change) -> Popup {
        let p = Popup { ui: ui.as_weak(), now: None, midi: false, target: None, change, at: BPM, editing: true, taps: vec![], by_panel: false, waiting: false, next: None, said: String::new(), out: vec![] };
        p.show();
        ui.global::<TempoState>().set_open(true);
        p
    }

    pub fn close(&self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<TempoState>().set_open(false);
        }
    }

    /// What it shows: the tempo asked for until the engine's has come to it, else the engine's.
    fn shown(&self) -> Option<f64> {
        self.target.map(|t| t.0).or(self.now)
    }

    fn show(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let state = ui.global::<TempoState>();
        state.set_bpm(self.shown().map(bpm_text).unwrap_or_default().into());
        state.set_note(
            if !self.said.is_empty() {
                self.said.clone()
            } else if let (Some(_), Some(now)) = (self.target, self.now) {
                format!("Now {}", bpm_text(now))
            } else if self.midi {
                "Following MIDI clock".into()
            } else {
                String::new()
            }
            .into(),
        );
        state.set_length(length_text(self.change.length).into());
        state.set_curve(CURVES[self.change.curve].1.into());
        state.set_curves(self.change.length != 0.);
        state.set_cursor(self.at as i32);
        state.set_editing(self.editing);
    }

    /// transport.get's answer or a `transport` notification.
    pub fn heard(&mut self, transport: &Value) {
        self.now = transport["tempo"].as_f64().filter(|t| t.is_finite()).or(self.now);
        self.midi = transport["clockSource"].as_str().map_or(self.midi, |s| s == "midi");
        let there = |t: f64, now: Option<f64>| now.is_some_and(|n| (n - t).abs() < 0.005);
        // Come to, or not taken after all (a MIDI clock leads): the engine's own again.
        if self.target.is_some_and(|(t, until)| there(t, self.now) || Instant::now() > until) {
            self.target = None;
        }
        self.show();
    }

    fn set(&mut self, bpm: f64) {
        let bpm = held(bpm);
        let length = self.change.seconds(self.now.unwrap_or(bpm), bpm);
        self.target = Some((bpm, Instant::now() + Duration::from_secs_f64(length + 1.)));
        self.said.clear();
        let mut params = json!({"tempo": bpm});
        if let Some(ramp) = self.change.members() {
            params["ramp"] = ramp;
        }
        if self.waiting {
            self.next = Some(params);
        } else {
            self.waiting = true;
            self.out.push(params);
        }
    }

    /// The engine answered a transport.set.
    pub fn reply(&mut self, result: &Result<Value, crate::client::Error>) {
        self.waiting = false;
        if let Err(e) = result {
            (self.target, self.next, self.said) = (None, None, crate::client::refusal(e));
        }
        if let Some(params) = self.next.take() {
            self.waiting = true;
            self.out.push(params);
        }
        self.show();
    }

    fn nudge(&mut self, by: f64) {
        if let Some(bpm) = self.shown() {
            self.set(bpm + by);
        }
    }

    /// `presses` more taps, the last at `ms` on the panel's clock or the UI's: the tempo is the time over the beats they span.
    pub fn tap(&mut self, presses: i64, ms: f64, by_panel: bool) {
        let presses = presses.max(1);
        let last = self.taps.last().copied().filter(|(at, _)| self.by_panel == by_panel && ms > *at && (ms - at) / presses as f64 <= PAUSE_MS);
        if last.is_none() {
            self.taps.clear();
        }
        self.by_panel = by_panel;
        self.taps.push((ms, last.map_or(0, |(_, n)| n + presses)));
        let newest = self.taps.last().map_or(0, |t| t.1);
        self.taps.retain(|t| newest - t.1 < TAPS);
        if let [(from, first), .., (to, last)] = self.taps[..] {
            self.set(((last - first) as f64 * 600_000. / (to - from)).round() / 10.);
        }
        self.show();
    }

    fn choose(&mut self, change: Change) {
        self.change = change;
        crate::settings::keep_tempo_change(change);
    }

    /// − or + (or the dial) on a row.
    pub fn step(&mut self, row: usize, by: i64) {
        match row {
            BPM => self.nudge(by as f64),
            LENGTH => self.choose(Change { length: length_step(self.change.length, by), ..self.change }),
            CURVE if self.change.length != 0. => {
                let curve = (self.change.curve as i64 + by).clamp(0, CURVES.len() as i64 - 1) as usize;
                self.choose(Change { curve, ..self.change });
            }
            _ => {}
        }
        self.show();
    }

    /// ENTER on a stop, or a tap on it, `ms` the UI's clock.
    pub fn press(&mut self, row: usize, ms: f64) -> Outcome {
        self.editing = !(self.editing && row == self.at) && matches!(row, BPM | LENGTH | CURVE);
        self.at = row.min(STOPS - 1);
        if row == TAP {
            self.tap(1, ms, false);
        }
        self.show();
        if row == TYPE { Outcome::Type(self.shown().map(bpm_text).unwrap_or_default()) } else { Outcome::Stay }
    }

    /// The keyboard's text.
    pub fn entered(&mut self, text: &str) {
        match typed(text) {
            Some(bpm) => self.set(bpm),
            None => self.said = "That is not a tempo".into(),
        }
        self.show();
    }

    fn go(&mut self, by: i64) {
        self.editing = false;
        self.at = (self.at as i64 + by).clamp(0, STOPS as i64 - 1) as usize;
    }

    pub fn act(&mut self, action: Action, ms: f64) -> Outcome {
        match action {
            Action::Cancel(_) => return Outcome::Close,
            Action::Confirm(_) => return self.press(self.at, ms),
            Action::Move { pane: Some(0), by } => self.nudge(f64::from(by)),
            Action::Move { pane: Some(_), by } => self.nudge(f64::from(by) / 10.),
            Action::Move { pane: None, by } if self.editing => self.step(self.at, i64::from(by)),
            Action::Move { pane: None, by } => self.go(i64::from(by)),
            Action::Arrow { dx, dy: 0 } if matches!(self.at, TAP | TYPE) => self.go(i64::from(dx)),
            Action::Arrow { dx, dy: 0 } => self.step(self.at, i64::from(dx)),
            Action::Arrow { dy, .. } => self.go(i64::from(dy)),
            Action::Page(by) => self.nudge(f64::from(by) * -10.),
            Action::End(by) => self.go(i64::from(by) * STOPS as i64),
            Action::Reset => {}
        }
        self.show();
        Outcome::Stay
    }

    /// What the screen's first and last knobs do in it (issue #473): the tempo, and its tenths.
    pub fn knobs() -> [&'static str; 2] {
        ["Tempo", "Fine"]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_read_in_words_and_step_through_the_choices() {
        let all: Vec<_> = LENGTHS.iter().map(|&l| length_text(l)).collect();
        assert_eq!(all, ["At once", "1 s", "2 s", "4 s", "8 s", "16 s", "30 s", "1 beat", "2 beats", "1 bar", "2 bars", "4 bars", "8 bars", "16 bars", "32 bars"]);
        assert_eq!((length_step(0., -1), length_step(30., 1), length_step(-128., 1), length_step(3.3, 1)), (0., -1., -128., 0.));
    }

    #[test]
    fn a_change_is_kept_as_a_line_and_a_line_of_nonsense_is_at_once() {
        for change in [Change::default(), Change { length: 4., curve: 1 }, Change { length: -16., curve: 2 }] {
            assert_eq!(Change::read(&change.text()), change);
        }
        for bad in ["", "NaN linear", "1e999 s-curve x", "3 warp", "-0.5"] {
            assert_eq!(Change::read(bad).length, 0., "{bad}");
        }
        assert_eq!(Change { length: -4., curve: 2 }.members(), Some(json!({"beats": 4.0, "curve": "s-curve"})));
        assert_eq!(Change { length: 2., curve: 0 }.members(), Some(json!({"seconds": 2.0, "curve": "linear"})));
        assert_eq!(Change { length: 0., curve: 2 }.members(), None);
    }

    #[test]
    fn a_typed_tempo_is_a_number_held_in_range() {
        assert_eq!(["120", " 97,5 ", "0", "5000", "88.123"].map(typed), [Some(120.), Some(97.5), Some(1.), Some(1000.), Some(88.12)]);
        assert_eq!(["", "fast", "NaN", "inf", "1.2.3"].map(typed), [None; 5]);
        assert_eq!([120., 97.25, 99.999].map(bpm_text), ["120.0", "97.25", "100.0"]);
    }
}

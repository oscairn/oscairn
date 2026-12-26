// SPDX-License-Identifier: AGPL-3.0-or-later
//! The FANTOM's panel as a test's hands: only what its panel map (devices/roland-fantom0/panels/fantom-07.json) gives a
//! `navigate` can be pressed or turned, sent as the totals the engine counts.

use super::*;
use crate::{Bar, HomeState, MenuState};
use serde_json::Value;

const MAP: &str = include_str!("../../../devices/roland-fantom0/panels/fantom-07.json");

pub struct Keys<F> {
    map: Value,
    totals: serde_json::Map<String, Value>,
    /// Gives the shell the panel's totals and answers what it asks.
    pub send: F,
}

impl<F: FnMut(Value)> Keys<F> {
    pub fn new(mut send: F) -> Keys<F> {
        send(json!({})); // the first read is a baseline
        Keys { map: serde_json::from_str(MAP).unwrap(), totals: Default::default(), send }
    }

    /// Answers what the shell asks, with nothing pressed: the totals stay (lower ones would count as new presses).
    pub fn serve(&mut self) {
        (self.send)(json!(self.totals));
    }

    /// Presses a button, or turns a knob by one step (`by` 1 or -1).
    fn move_control(&mut self, control: &str, by: i64) {
        let entry = self.map["controls"].as_array().unwrap().iter().find(|c| c["control"] == control).unwrap_or_else(|| panic!("no {control} on the panel"));
        assert!(entry["id"].is_u64(), "{control} sends nothing: its number is not known");
        let navigate = &entry["navigate"];
        let action = navigate["action"].as_str().unwrap_or_else(|| panic!("{control} does not navigate"));
        let steps = if matches!(action, "move" | "step") { navigate["steps"].as_i64().unwrap_or(1) } else { 1 };
        let key = navigate["pane"].as_u64().map_or(action.to_string(), |pane| format!("{action}:{pane}"));
        let total = self.totals.get(&key).and_then(Value::as_i64).unwrap_or(0) + steps * by;
        self.totals.insert(key, json!(total));
        (self.send)(json!(self.totals));
    }

    pub fn press(&mut self, control: &str) {
        self.move_control(control, 1);
    }

    /// Turns a knob until `there`.
    #[track_caller]
    pub fn turn(&mut self, knob: &str, by: i64, there: impl Fn() -> bool) {
        for _ in 0..40 {
            if there() {
                return;
            }
            self.move_control(knob, by);
        }
        panic!("{knob} does not get there");
    }

    /// Turns the VALUE dial until `there`.
    #[track_caller]
    pub fn dial(&mut self, by: i64, there: impl Fn() -> bool) {
        self.turn("data", by, there);
    }

    /// From Home, the app with this tile.
    #[track_caller]
    pub fn open(&mut self, ui: &Shell, tile: &str) {
        self.dial(1, || ui.global::<HomeState>().get_tiles().iter().any(|t| t.cursor && t.name == tile));
        self.press("enter");
    }

    /// The top bar's action `label`, from wherever the cursor is: LEFT to the bar and along it, ENTER; in "More" where the
    /// bar folds its actions into that, or only "More" has it.
    #[track_caller]
    pub fn action(&mut self, ui: &Shell, label: &str) {
        let bar = ui.global::<Bar>();
        for _ in 0..12 {
            if bar.get_actions().iter().any(|a| a.cursor && a.label == label) {
                return self.press("enter");
            }
            if bar.get_more_cursor() && (bar.get_more() || bar.get_actions().iter().all(|a| a.label != label)) {
                self.press("enter");
                self.dial(1, || ui.global::<MenuState>().get_rows().iter().any(|r| r.cursor && r.label == label));
                return self.press("enter");
            }
            self.press("cursorLeft");
        }
        panic!("LEFT does not get to {label}");
    }
}

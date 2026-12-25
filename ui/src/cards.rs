// SPDX-License-Identifier: AGPL-3.0-or-later
//! Home's cards (RFC 0030, "Home: cards and apps"): described, never drawn, by an app's manifest (`cards` in app.json) or
//! by the launcher's answer to `oscairn.home`, and drawn by the shell on Home (home.slint). Another process writes them, so
//! every text and list is cut to what a card shows, and what is not a card is left out.

use crate::apps::{app_id, named, prompt::shown};
use serde_json::{json, Value};

/// The most cards Home takes, and what one holds.
const MAX_CARDS: usize = 4;
const MAX_LINES: usize = 2;
const MAX_VALUES: usize = 4;
const MAX_ACTIONS: usize = 3;
/// The longest argument an action passes on, in bytes; an action with a longer one is left out, as a cut one would lie.
const MAX_ARGUMENT: usize = 1024;

/// The card action the shell does itself: the app its argument names is opened, as its tile does.
pub const OPEN_APP: &str = "oscairn.open";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    /// The installed app it is of, which its actions go to; empty: the launcher's own.
    pub app: String,
    pub title: String,
    pub lines: Vec<String>,
    /// What each value is, and the value as text.
    pub values: Vec<(String, String)>,
    pub actions: Vec<Act>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Act {
    pub label: String,
    pub action: String,
    pub argument: String,
    pub enabled: bool,
}

impl Card {
    fn read(v: &Value) -> Option<Card> {
        let text = |v: &Value, max| shown(v.as_str().unwrap_or_default(), max);
        let list = |key: &str| v[key].as_array().map_or(&[][..], Vec::as_slice);
        let title = text(&v["title"], 64);
        if title.trim().is_empty() {
            return None;
        }
        Some(Card {
            app: v["app"].as_str().filter(|a| app_id(a)).unwrap_or_default().into(),
            title,
            lines: list("lines").iter().map(|l| text(l, 80)).filter(|l| !l.trim().is_empty()).take(MAX_LINES).collect(),
            values: list("values").iter().map(|v| (text(&v["label"], 16), text(&v["value"], 16))).filter(|v| !v.1.trim().is_empty()).take(MAX_VALUES).collect(),
            actions: list("actions").iter().filter_map(Act::read).take(MAX_ACTIONS).collect(),
        })
    }

    pub fn json(&self) -> Value {
        json!({
            "app": self.app,
            "title": self.title,
            "lines": self.lines,
            "values": self.values.iter().map(|(label, value)| json!({"label": label, "value": value})).collect::<Vec<_>>(),
            "actions": self.actions.iter().map(|a| json!({"label": a.label, "action": a.action, "argument": a.argument, "enabled": a.enabled})).collect::<Vec<_>>(),
        })
    }

    /// Its state in one line: its lines, then each value after what it is.
    pub fn state(&self) -> String {
        let values = self.values.iter().map(|(label, value)| format!("{label} {value}").trim().to_string());
        self.lines.iter().cloned().chain(values).collect::<Vec<_>>().join("  ·  ")
    }
}

impl Act {
    fn read(v: &Value) -> Option<Act> {
        let label = shown(v["label"].as_str()?, 24);
        let action = v["action"].as_str().filter(|a| named(a))?;
        let argument = v["argument"].as_str().unwrap_or_default();
        (!label.trim().is_empty() && argument.len() <= MAX_ARGUMENT).then(|| Act { label, action: action.into(), argument: argument.into(), enabled: v["enabled"] != false })
    }
}

/// The cards in `v`, a list of them; anything else is none.
pub fn read(v: &Value) -> Vec<Card> {
    v.as_array().into_iter().flatten().filter_map(Card::read).take(MAX_CARDS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_reads_as_it_was_written_and_says_its_state() {
        let v = json!([{"app": "com.a", "title": "Takes", "lines": ["Recording"], "values": [{"label": "Time", "value": "1:05"}],
            "actions": [{"label": "Stop", "action": "com.a.stop", "argument": "7", "enabled": false}]}]);
        let cards = read(&v);
        assert_eq!(json!(cards.iter().map(Card::json).collect::<Vec<_>>()), v);
        assert_eq!(cards[0].state(), "Recording  ·  Time 1:05");
    }

    #[test]
    fn hostile_cards_are_cut_or_left_out() {
        for none in [json!(null), json!({}), json!("x"), json!([null, 4, [], {}, {"title": 3}, {"title": " \u{202e}\n "}])] {
            assert_eq!(read(&none), [], "{none}");
        }
        let act = json!({"label": "Go", "action": "a.b"});
        let bad = [json!({"label": "Go", "action": "../a b"}), json!({"label": "", "action": "a"}), json!({"action": "a"}), json!({"label": "Go", "action": "a", "argument": "x".repeat(1025)})];
        let card = json!({"app": "../up", "title": "T".repeat(5000), "lines": vec!["l\n\u{202e}x"; 90], "values": vec![json!({"label": "v", "value": "1"}); 90],
            "actions": bad.into_iter().chain(vec![act; 90]).collect::<Vec<_>>()});
        let cards = read(&json!(vec![card; 90]));
        assert_eq!(cards.len(), MAX_CARDS);
        let c = &cards[0];
        assert_eq!((c.app.as_str(), c.title.chars().count(), c.lines.len(), c.values.len(), c.actions.len()), ("", 64, MAX_LINES, MAX_VALUES, MAX_ACTIONS));
        assert!(!c.lines[0].contains(['\n', '\u{202e}']), "{:?}", c.lines[0]);
        assert!(c.actions.iter().all(|a| a.action == "a.b" && a.enabled && a.argument.is_empty()));
    }
}

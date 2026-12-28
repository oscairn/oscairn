// SPDX-License-Identifier: AGPL-3.0-or-later
//! Play's controls panel (issue #513): a cell for each physical control the Performance assigns, in the panel's order, with
//! what it plays and its value now. What the Performance keeps of it is one choice, the view (the part strips, the controls,
//! or both; unsaid, both when it assigns a fader), and a label for a control where the person gave one (`play.get`).
//! play.rs shows it and moves the cursor into and out of it; the targets' values are the knob row's (row.rs).

use crate::knobs::{Group, Override, Target};
use crate::nav::{Cursor, UNIT};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Mixer,
    Controls,
    Both,
}

impl View {
    pub const ALL: [(View, &'static str, &'static str); 3] = [(View::Mixer, "mixer", "Mixer"), (View::Controls, "controls", "Controls"), (View::Both, "both", "Both")];
}

/// A control with an assignment: its identity ("fader:1") and what it plays, the first when it plays several.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub control: String,
    pub target: Target,
}

#[derive(Default)]
pub struct Panel {
    /// The Performance's choice; None: it says nothing.
    chosen: Option<View>,
    labels: BTreeMap<String, String>,
    /// Its plugins' pages Play offers too, in order: a node and the page's name.
    pub pages: Vec<(u64, String)>,
    pub cells: Vec<Cell>,
    pub cursor: Cursor,
    /// The view over the rows of cells, as Home's over its tiles.
    scroll: Cursor,
    /// How many cells a row has, and the view's height in thousandths of a row: the screen's.
    pub columns: usize,
    pub view_h: usize,
}

/// "fader:1" as "Fader 1", and a control no profile describes, "cc:2:74", as "CC 74 (channel 2)".
pub fn control_name(id: &str) -> String {
    if let Some((channel, number)) = id.strip_prefix("cc:").and_then(|c| c.split_once(':')) {
        return format!("CC {number} (channel {channel})");
    }
    let (kind, number) = id.split_once(':').unwrap_or((id, ""));
    let mut kind = kind.to_string();
    if let Some(first) = kind.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    if number.is_empty() { kind } else { format!("{kind} {number}") }
}

impl Panel {
    /// play.get's answer: the view and the labels.
    pub fn read(&mut self, r: &Value) {
        self.chosen = View::ALL.iter().find(|v| r["view"] == v.1).map(|v| v.0);
        self.labels = r["labels"].as_object().into_iter().flatten().filter_map(|(c, l)| Some((c.clone(), l.as_str()?.to_string()))).collect();
        self.read_pages(r);
    }

    pub fn read_pages(&mut self, r: &Value) {
        self.pages = r["pages"].as_array().into_iter().flatten().filter_map(|p| Some((p["node"].as_u64()?, p["page"].as_str()?.to_string()))).collect();
    }

    /// The Performance's assignments: a cell for each control among them, in the order the device's profile has its groups
    /// (`groups`; controls of a kind it does not name come after, as does everything on a computer), then by number.
    pub fn assigned(&mut self, assignments: &[Override], groups: &[Group]) {
        let on = self.cursor.at.and_then(|at| self.cells.get(at)).map(|c| c.control.clone());
        let mut cells: Vec<Cell> = Vec::new();
        for a in assignments.iter().filter(|a| a.target != Target::None && !a.control.is_empty()) {
            if !cells.iter().any(|c| c.control == a.control) {
                cells.push(Cell { control: a.control.clone(), target: a.target });
            }
        }
        // A profile's "faders" are the controls "fader:1" and on.
        let place = |control: &str| {
            let (kind, number) = control.split_once(':').unwrap_or((control, ""));
            let group = groups.iter().position(|g| g.kind.strip_suffix('s').unwrap_or(&g.kind) == kind || (kind == "knob" && g.is_knobs())).unwrap_or(groups.len());
            (group, if group == groups.len() { kind.to_string() } else { String::new() }, number.split(':').map(|n| n.parse().unwrap_or(u32::MAX)).collect::<Vec<u32>>())
        };
        cells.sort_by_cached_key(|c| place(&c.control));
        let at = on.and_then(|on| cells.iter().position(|c| c.control == on));
        self.cursor = Cursor { at, ..Cursor::new(cells.len(), cells.len().max(1)) };
        self.cells = cells;
    }

    /// What Play shows.
    pub fn view(&self) -> View {
        self.chosen.unwrap_or(if self.cells.iter().any(|c| c.control.starts_with("fader:")) { View::Both } else { View::Mixer })
    }

    /// The person's own label for a control; empty: none.
    pub fn label(&self, control: &str) -> &str {
        self.labels.get(control).map_or("", String::as_str)
    }

    /// The view's offset in thousandths of a row, moved the least that keeps the cursor's row in it.
    pub fn offset(&mut self) -> i32 {
        self.fit(true);
        self.scroll.offset() as i32
    }

    fn fit(&mut self, follow: bool) {
        let columns = self.columns.max(1);
        let rows = self.cells.len().div_ceil(columns);
        let at = self.cursor.at.filter(|_| follow).map(|a| a / columns);
        self.scroll = Cursor { at, ..self.scroll }.fitted(rows, (self.view_h / UNIT).max(1), self.view_h.max(1));
    }

    /// The scroll bar puts the view `offset` thousandths of a row from the top; the cursor goes, as a touch drops it.
    pub fn scroll_to(&mut self, offset: i32) {
        self.cursor = self.cursor.clear();
        self.fit(false);
        self.scroll = self.scroll.scrolled(offset.max(0) as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn plays(control: &str, id: u32) -> Override {
        Override { control: control.into(), target: Target::Control(id), part: 0 }
    }

    fn group(kind: &str) -> Group {
        Group::from_profile(&json!({"kind": kind, "count": 8, "role": "assign"}))
    }

    fn controls(p: &Panel) -> Vec<&str> {
        p.cells.iter().map(|c| c.control.as_str()).collect()
    }

    #[test]
    fn a_cell_for_each_assigned_control_in_the_panels_order() {
        let mut p = Panel::default();
        let none = Override { control: "fader:3".into(), target: Target::None, part: 0 };
        let all = [plays("pedal:1", 9), plays("fader:10", 1), plays("knob:2", 2), plays("fader:2", 3), plays("fader:2", 4), none];
        p.assigned(&all, &[group("faders"), group("knobs")]);
        assert_eq!(controls(&p), ["fader:2", "fader:10", "knob:2", "pedal:1"], "the profile's groups, by number, then the rest");
        assert_eq!(p.cells[0].target, Target::Control(3), "the first of several");
        p.assigned(&all, &[group("knobs"), group("faders")]);
        assert_eq!(controls(&p)[0], "knob:2", "another panel's order");
        p.assigned(&[plays("cc:2:7", 1), plays("cc:1:74", 2), plays("fader:1", 3), plays("cc:1:8", 4)], &[group("faders")]);
        assert_eq!(controls(&p), ["fader:1", "cc:1:8", "cc:1:74", "cc:2:7"], "those of no profile last, by channel and number");
        p.assigned(&all, &[group("knobs"), group("faders")]);
        // The cursor stays on its control, and goes with it.
        p.cursor = p.cursor.to(3);
        p.assigned(&[plays("pedal:1", 9)], &[]);
        assert_eq!(p.cursor.at, Some(0));
        p.assigned(&[plays("knob:1", 9)], &[]);
        assert_eq!(p.cursor.at, None);
    }

    #[test]
    fn the_view_is_the_performances_or_both_when_it_assigns_a_fader() {
        let mut p = Panel::default();
        assert_eq!(p.view(), View::Mixer);
        p.assigned(&[plays("knob:1", 1)], &[]);
        assert_eq!(p.view(), View::Mixer);
        p.assigned(&[plays("fader:1", 1)], &[]);
        assert_eq!(p.view(), View::Both);
        for (view, word, _) in View::ALL {
            p.read(&json!({"view": word, "labels": {"fader:1": "16'", "knob:1": 7}}));
            assert_eq!(p.view(), view);
        }
        assert_eq!((p.label("fader:1"), p.label("knob:1")), ("16'", ""));
        for other in [json!({"view": null, "labels": {}}), json!({}), json!(null), json!({"view": "huge", "labels": []})] {
            p.read(&other);
            assert_eq!((p.view(), p.label("fader:1")), (View::Both, ""), "{other}");
        }
    }

    #[test]
    fn a_long_panel_scrolls_with_its_cursor_and_by_touch() {
        let mut p = Panel { columns: 3, view_h: 2000, ..Panel::default() };
        p.assigned(&(1..=9).map(|i| plays(&format!("fader:{i}"), i)).collect::<Vec<_>>(), &[]);
        assert_eq!(p.offset(), 0);
        p.cursor = p.cursor.to(8);
        assert_eq!(p.offset(), 1000, "the third row in view");
        p.scroll_to(300);
        assert_eq!((p.offset(), p.cursor.at), (300, None));
        p.scroll_to(99_000);
        assert_eq!(p.offset(), 1000, "no further than the last row");
        assert_eq!(control_name("fader:1"), "Fader 1");
        assert_eq!(control_name("cc:2:74"), "CC 74 (channel 2)");
        assert_eq!((control_name("aftertouch").as_str(), control_name("").as_str()), ("Aftertouch", ""));
    }
}

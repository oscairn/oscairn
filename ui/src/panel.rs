// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Panel screen (issues #287 and #15): every control of the device with what it plays now, and
//! whether that is the built-in default or the Performance's own: `assignments.controls`, on the Part
//! screen's list component. A row shows the control, what it plays, and in its detail `Default`,
//! `Custom` (the Performance gave a control that plays nothing by default a job) or `Replaced` with what
//! it replaced; a custom or replaced row's value is drawn in the accent. Other notes ride along: stacked
//! targets, a Sound's own mapping that plays in a part (a plugin's own panel mapping), an extra input
//! unlinked from the wheel it follows, a switch that is momentary. The first row is the part the knobs
//! follow (the Performance's own controls, or one part: the defaults differ). A press on a control goes
//! back to its default (`assignments.reset`: undone with Undo). The bar's action takes the part's panel
//! mapping up to the Performance (`assignments.takeUp`): what the controls play for the part's plugins
//! by default becomes the Performance's, stacked with other parts', so it works with the editor closed.
//! Without touch: the left knob or the dial moves the cursor, a press on the first row starts changing it
//! (the dial then steps the part), a press on a control resets it, Cancel ends a change, drops the
//! cursor, then goes back.

use crate::browser::{Browser, Nav};
use crate::nav::Action;
use crate::topbar::Tool;
use crate::{InfoLine, SettingData, Shell};
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// assignments.controls: the list for the part followed.
    Controls,
    /// assignments.reset of a control.
    Reset,
    /// assignments.takeUp of the part followed.
    TakeUp,
}

pub type Out = (Request, &'static str, Value);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Back,
}

/// A control as `assignments.controls` gives it, the words the screen shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct Control {
    id: String,
    function: String,
    follows: String,
    status: String,
    label: String,
    layer: String,
    default_label: String,
    default_layer: String,
    also: usize,
    parts: Vec<u64>,
    unlinked: bool,
    momentary: bool,
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}

fn read(c: &Value) -> Control {
    Control {
        id: text(&c["control"]),
        function: text(&c["function"]),
        follows: text(&c["follows"]),
        status: text(&c["status"]),
        label: text(&c["label"]),
        layer: text(&c["layer"]),
        default_label: text(&c["default"]["label"]),
        default_layer: text(&c["default"]["layer"]),
        also: c["also"].as_array().map_or(0, Vec::len),
        parts: c["parts"].as_array().into_iter().flatten().filter_map(|p| p["part"].as_u64()).collect(),
        unlinked: c["unlinked"].as_bool().unwrap_or(false),
        momentary: c["momentary"].as_bool().unwrap_or(false),
    }
}

/// "knob:1" as "Knob 1".
fn name(id: &str) -> String {
    let (kind, number) = id.split_once(':').unwrap_or((id, ""));
    let mut kind = kind.to_string();
    if let Some(first) = kind.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    if number.is_empty() { kind } else { format!("{kind} {number}") }
}

/// The layer a default comes from, in words.
fn layer_text(layer: &str) -> &'static str {
    match layer {
        "sound" => "the Sound's own",
        "role" => "the plugin's roles",
        "convention" => "the built-in",
        "effects" => "the effects bank",
        "editor" => "the editor page",
        _ => "",
    }
}

impl Control {
    fn custom(&self) -> bool {
        self.status != "default"
    }

    /// What it plays now.
    fn plays(&self) -> String {
        if !self.label.is_empty() {
            self.label.clone()
        } else if !self.function.is_empty() {
            self.function.clone()
        } else {
            "Nothing".into()
        }
    }

    /// Whether Reset would change anything.
    fn resettable(&self) -> bool {
        self.custom() || self.unlinked || self.momentary || !self.parts.is_empty()
    }

    /// The row's detail: its state first, then what rides along.
    fn detail(&self) -> String {
        let mut out = vec![match self.status.as_str() {
            "custom" => "Custom".to_string(),
            "replaced" => format!("Replaced: {}", self.default_label),
            _ => "Default".to_string(),
        }];
        if self.also > 0 {
            out.push(format!("+{} more targets", self.also));
        }
        if !self.parts.is_empty() {
            out.push(format!("{} Sound mapping{}", self.parts.len(), if self.parts.len() == 1 { "" } else { "s" }));
        }
        if self.unlinked {
            out.push(format!("not following {}", name(&self.follows)));
        }
        if self.momentary {
            out.push("momentary".into());
        }
        out.join(" · ")
    }
}

pub struct Screen {
    b: Browser,
    /// The part the controls follow: 0, the Performance's own.
    part: u64,
    parts: Vec<(u64, String)>,
    controls: Vec<Control>,
    pub out: Vec<Out>,
}

impl Screen {
    pub fn new(ui: &Shell) -> Screen {
        Screen { b: Browser::new(ui), part: 0, parts: vec![], controls: vec![], out: vec![] }
    }

    pub fn at_top(&self) -> bool {
        self.b.at_top()
    }

    /// Opened from the Parts page.
    pub fn open(&mut self) {
        self.b.reset();
        self.b.say("");
        self.ask();
    }

    fn ask(&mut self) {
        self.out.push((Request::Controls, "assignments.controls", json!({"part": self.part})));
    }

    pub fn graph(&mut self, graph: &Value) {
        self.parts = graph["parts"].as_array().into_iter().flatten().filter_map(|p| Some((p["id"].as_u64()?, text(&p["name"])))).collect();
        if self.part != 0 && !self.parts.iter().any(|(id, _)| *id == self.part) {
            self.part = 0;
        }
        if self.b.active() {
            self.ask();
        }
    }

    fn follows(&self) -> String {
        self.parts.iter().find(|(id, _)| *id == self.part).map_or("The Performance".to_string(), |(_, n)| n.clone())
    }

    fn rows(&self) -> Vec<SettingData> {
        let mut rows = vec![SettingData { label: "Follows".into(), value: self.follows().into(), kind: 0, ..Default::default() }];
        rows.extend(self.controls.iter().map(|c| {
            let label = if c.function.is_empty() { name(&c.id) } else { format!("{} ({})", name(&c.id), c.function) };
            SettingData { label: label.into(), value: c.plays().into(), detail: c.detail().into(), kind: 2, on: c.custom(), fluid: true, ..Default::default() }
        }));
        rows
    }

    fn info(&self) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { head: false, text: t.into(), ..Default::default() };
        let mut out = vec![];
        if let Some(c) = self.b.cursor.at.and_then(|at| at.checked_sub(1)).and_then(|i| self.controls.get(i)) {
            out.push(head(&name(&c.id)));
            out.push(line(format!("Plays now: {}", c.plays())));
            let layer = layer_text(&c.layer);
            if !layer.is_empty() {
                out.push(line(format!("From {layer} mapping")));
            }
            out.push(line(if c.default_label.is_empty() { "By default: nothing".into() } else { format!("By default: {} ({} mapping)", c.default_label, layer_text(&c.default_layer)) }));
            if c.also > 0 {
                out.push(line(format!("The Performance gives it {} more targets, all played together", c.also)));
            }
            for id in &c.parts {
                out.push(line(format!("{} plays its own mapping of it", self.parts.iter().find(|(p, _)| p == id).map_or("A part", |(_, n)| n.as_str()))));
            }
            if c.resettable() {
                out.push(line("Press to go back to the default".into()));
            }
        }
        out.push(head("Panel"));
        out.push(line("Default: nothing changed by the Performance. Custom: the Performance gave it a job. Replaced: the Performance changed what it plays by default.".into()));
        out.push(line("The bar's Take up copies the mapping the controls have for the part's plugins to the Performance.".into()));
        out
    }

    fn show(&mut self) {
        let (rows, info) = (self.rows(), self.info());
        self.b.show("Panel", "Panel controls", "Control", rows, info);
    }

    /// The bar's action: take the part's panel mapping up (a part is followed).
    pub fn bar_tools(&self) -> Vec<Tool> {
        let mut take_up = Tool::new("Take up");
        take_up.enabled = self.part != 0;
        vec![take_up]
    }

    pub fn bar_tool(&mut self, i: usize) {
        if i == 0 && self.part != 0 {
            self.out.push((Request::TakeUp, "assignments.takeUp", json!({"part": self.part})));
        }
    }

    pub fn reply(&mut self, request: Request, result: Result<Value, crate::client::Error>) {
        match (request, result) {
            (_, Err(e)) if e.code != 0 => self.b.say(&crate::client::refusal(&e)),
            (Request::Controls, Ok(r)) => self.controls = r["controls"].as_array().into_iter().flatten().map(read).collect(),
            (Request::Reset, Ok(_)) => {
                self.b.say("Back to the default");
                self.ask();
            }
            (Request::TakeUp, Ok(r)) => {
                let n = r["added"].as_u64().unwrap_or(0);
                self.b.say(&if n == 0 { "Nothing new to take up".to_string() } else { format!("Took up {n} controls") });
                self.ask();
            }
            _ => {}
        }
        self.show();
    }

    /// The dial on the first row: the next or previous part, the Performance first.
    fn step(&mut self, at: usize, by: i64) {
        if at != 0 {
            return;
        }
        let ids: Vec<u64> = std::iter::once(0).chain(self.parts.iter().map(|(id, _)| *id)).collect();
        let now = ids.iter().position(|&id| id == self.part).unwrap_or(0) as i64;
        let to = (now + by.signum()).clamp(0, ids.len() as i64 - 1) as usize;
        if ids[to] != self.part {
            self.part = ids[to];
            self.ask();
        }
    }

    fn press(&mut self, at: usize) {
        let Some(c) = at.checked_sub(1).and_then(|i| self.controls.get(i)) else {
            if at == 0 {
                self.b.editing = true;
            }
            return;
        };
        if c.resettable() {
            self.out.push((Request::Reset, "assignments.reset", json!({"control": c.id})));
        } else {
            self.b.say("Already the default");
        }
    }

    fn handle(&mut self, nav: Nav) -> Outcome {
        let outcome = match nav {
            Nav::Press(at) => {
                if self.b.editing {
                    self.b.editing = false;
                } else {
                    self.press(at);
                }
                Outcome::Stay
            }
            Nav::Dial(at, by) => {
                self.step(at, by);
                Outcome::Stay
            }
            Nav::Pane(by) => {
                self.b.scroll_info(by.signum());
                Outcome::Stay
            }
            Nav::Back => Outcome::Back,
            Nav::None => Outcome::Stay,
        };
        self.show();
        outcome
    }

    pub fn act(&mut self, action: Action) -> Outcome {
        let nav = self.b.nav(action);
        self.handle(nav)
    }

    pub fn tap(&mut self, row: i32) -> Outcome {
        let nav = self.b.tap(row);
        self.handle(nav)
    }

    /// − or + on the first row.
    pub fn step_row(&mut self, row: i32, by: i32) {
        self.step(self.b.index(row), by as i64);
        self.show();
    }

    pub fn scroll_to(&mut self, first: i32) {
        self.b.scroll_to(first.max(0) as usize);
        self.show();
    }

    pub fn scroll_info(&mut self, by: i32) {
        self.b.scroll_info(by as i64);
        self.show();
    }

    pub fn hidden(&mut self) {
        self.b.hidden();
        self.show();
    }

    pub fn shown(&mut self) {
        self.b.install();
        self.show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_are_named_by_kind_and_number() {
        assert_eq!(name("knob:1"), "Knob 1");
        assert_eq!(name("button:101"), "Button 101");
        assert_eq!(name("wheel"), "Wheel");
    }

    #[test]
    fn a_control_reads_its_default_and_what_rides_along() {
        let c = read(&json!({"control": "wheel:2", "function": "modulation", "follows": "", "status": "replaced", "label": "Cutoff", "layer": "override",
            "default": {"label": "", "layer": ""}, "also": [{}, {}], "parts": [{"part": 4}], "unlinked": true, "momentary": false}));
        assert!(c.custom() && c.resettable());
        assert_eq!(c.detail(), "Replaced:  · +2 more targets · 1 Sound mapping · not following Wheel 2".replace("Wheel 2", &name(&c.follows)));
        assert_eq!(read(&json!({"control": "knob:1", "status": "default"})).detail(), "Default");
        assert!(!read(&json!({"control": "knob:1", "status": "default"})).resettable());
        assert_eq!(read(&json!({"control": "knob:1", "status": "custom", "label": "Mute"})).detail(), "Custom");
    }

    #[test]
    fn a_control_reads_wrong_typed_fields_as_nothing() {
        let c = read(&json!({"control": 3, "status": 4, "also": "x", "parts": {}, "unlinked": "yes"}));
        assert_eq!((c.id.as_str(), c.status.as_str(), c.also, c.parts.len(), c.unlinked), ("", "", 0, 0, false));
        assert_eq!(c.plays(), "Nothing");
    }
}

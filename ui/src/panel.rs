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
//! Without touch: the left knob or the dial moves the cursor, a press on a row that is not a control starts
//! changing it (on the first the dial then steps the part), a press on a control resets it, Cancel ends a change, drops the
//! cursor, then goes back. Under Follows, one row per part shows how it takes the functioned control
//! assigned to it — the part's own `input.receive` for that control's function: `own` is Replace
//! (the Sound's mapping plays instead of the function), `all` is Both, `none` is Off — and the dial
//! on the row (after a press, or its − and +) steps it by sending `parts.input` for that part only, its
//! assignment untouched. The last row chooses the control that selects scenes by value in every
//! Performance (`controllers.sceneSelect`, a system-wide setting, not an edit): the dial steps through
//! the controls with a position and no function of their own, None first; a Performance's own
//! assignment of that control plays instead there, and the row says so.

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
    /// parts.input: how a part takes the control assigned to it (its existing `receive`).
    Take,
    /// controllers.sceneSelect: the control selecting scenes in every Performance, read.
    SceneSelect,
    /// controllers.sceneSelect, set.
    SetSceneSelect,
}

pub type Out = (Request, &'static str, Value);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    Back,
}

/// How a part takes a control assigned to it: the functioned control it has a Sound mapping of,
/// from the last `assignments.controls` answer (`parts`), paired with the part's `input.receive`.
#[derive(Clone, Debug, Default, PartialEq)]
struct PartTake {
    part: u64,
    control: String,
    function: String,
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
    /// The Performance's assignment plays beside the control's function.
    passes: bool,
    also: usize,
    parts: Vec<u64>,
    unlinked: bool,
    momentary: bool,
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}

/// A take-up's answer in words, here and on a plugin's page (params.rs).
pub fn took_up(answer: &Value) -> String {
    match answer["added"].as_u64().unwrap_or(0) {
        0 => "Nothing new to take up".into(),
        1 => "Took up 1 control".into(),
        n => format!("Took up {n} controls"),
    }
}

fn read(c: &Value) -> Control {
    // A standard function (modulation, sustain) is what the control plays by default, so an assignment it does not
    // pass by replaces it, though the engine, whose `default` names targets only, says `custom`.
    let function = text(&c["function"]);
    let passes = c["passes"].as_bool().unwrap_or(false);
    let label = text(&c["default"]["label"]);
    let replaced = c["status"] == "custom" && !function.is_empty() && !passes;
    Control {
        id: text(&c["control"]),
        follows: text(&c["follows"]),
        status: if replaced { "replaced".into() } else { text(&c["status"]) },
        label: text(&c["label"]),
        layer: text(&c["layer"]),
        default_label: if label.is_empty() { function.clone() } else { label },
        passes,
        function,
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
        "system" => "the system-wide",
        _ => "",
    }
}

impl Control {
    fn custom(&self) -> bool {
        self.status != "default"
    }

    /// Whether it can select scenes by its position: no switch, no dial, and no standard function to lose.
    fn selects_scenes(&self) -> bool {
        let kind = self.id.split(':').next().unwrap_or_default();
        !matches!(kind, "button" | "footswitch" | "jog" | "screen") && self.function.is_empty() && self.follows.is_empty()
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
            _ if self.layer == "system" => "Every Performance".to_string(),
            _ => "Default".to_string(),
        }];
        if self.passes && !self.function.is_empty() {
            out.push(format!("{} plays too", self.function));
        }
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
    /// How each part takes a functioned control assigned to it, from the last list.
    takes: Vec<PartTake>,
    /// Each part's `input` as `graph.get` gives it, kept to send a `parts.input` change whole.
    inputs: Vec<(u64, Value)>,
    /// The control selecting scenes in every Performance; empty: none.
    scene_select: String,
    pub out: Vec<Out>,
}

impl Screen {
    pub fn new(ui: &Shell) -> Screen {
        Screen { b: Browser::new(ui), part: 0, parts: vec![], controls: vec![], takes: vec![], inputs: vec![], scene_select: String::new(), out: vec![] }
    }

    pub fn at_top(&self) -> bool {
        self.b.at_top()
    }

    /// Opened from the Parts page.
    pub fn open(&mut self) {
        self.b.reset();
        self.b.say("");
        self.ask();
        self.out.push((Request::SceneSelect, "controllers.sceneSelect", json!({})));
    }

    fn ask(&mut self) {
        self.out.push((Request::Controls, "assignments.controls", json!({"part": self.part})));
    }

    pub fn graph(&mut self, graph: &Value) {
        self.parts = graph["parts"].as_array().into_iter().flatten().filter_map(|p| Some((p["id"].as_u64()?, text(&p["name"])))).collect();
        self.inputs = graph["parts"].as_array().into_iter().flatten().filter_map(|p| Some((p["id"].as_u64()?, p["input"].clone()))).collect();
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

    /// A part's `input.receive` for a control's function, in words: `all`, `none` or `own`.
    fn receive_of(&self, id: u64, function: &str) -> &'static str {
        match self.inputs.iter().find(|(i, _)| *i == id).and_then(|inp| inp.1["receive"][function].as_str()) {
            Some("none") => "none",
            Some("own") => "own",
            _ => "all",
        }
    }

    /// How a part takes a control assigned to it, in words: its `receive` for that control's
    /// function (own is Replace, all is Both, none is Off), or Off when no control is assigned.
    fn mode(&self, id: u64) -> &'static str {
        let Some(t) = self.takes.iter().find(|t| t.part == id) else { return "Off" };
        match self.receive_of(id, &t.function) {
            "own" => "Replace",
            "none" => "Off",
            _ => "Both",
        }
    }

    fn rows(&self) -> Vec<SettingData> {
        let mut rows = vec![SettingData { label: "Follows".into(), value: self.follows().into(), kind: 0, ..Default::default() }];
        rows.extend(self.controls.iter().map(|c| {
            let label = if c.function.is_empty() { name(&c.id) } else { format!("{} ({})", name(&c.id), c.function) };
            SettingData { label: label.into(), value: c.plays().into(), detail: c.detail().into(), kind: 2, on: c.custom(), fluid: true, ..Default::default() }
        }));
        for (id, part_name) in &self.parts {
            rows.push(SettingData {
                label: part_name.clone().into(),
                value: self.mode(*id).into(),
                detail: self.takes.iter().find(|t| t.part == *id).map_or(String::new(), |t| format!("{} ({})", name(&t.control), t.function)).into(),
                kind: 0,
                ..Default::default()
            });
        }
        rows.push(SettingData { label: "Scene select".into(), value: self.scene_value().into(), detail: self.scene_detail().into(), kind: 0, ..Default::default() });
        rows
    }

    /// The last row's place.
    fn scene_row(&self) -> usize {
        1 + self.controls.len() + self.parts.len()
    }

    fn scene_value(&self) -> String {
        if self.scene_select.is_empty() { "None".into() } else { name(&self.scene_select) }
    }

    fn scene_detail(&self) -> String {
        let here = self.controls.iter().find(|c| c.id == self.scene_select);
        match here {
            Some(c) if c.layer == "override" => format!("Every Performance · here it plays {}", c.plays()),
            None if !self.scene_select.is_empty() => "Every Performance · not on this device".into(),
            _ => "Every Performance".into(),
        }
    }

    fn info(&self) -> Vec<InfoLine> {
        let head = |t: &str| InfoLine { head: true, text: t.into(), ..Default::default() };
        let line = |t: String| InfoLine { head: false, text: t.into(), ..Default::default() };
        let mut out = vec![];
        if let Some(r) = self.b.cursor.at.and_then(|at| at.checked_sub(1 + self.controls.len())).and_then(|i| self.parts.get(i)) {
            let take = self.takes.iter().find(|t| t.part == r.0);
            out.push(head(&r.1));
            out.push(line(match &take {
                Some(t) => format!("Takes {} ({}) as {}: its own mapping replaces the function (Replace), plays with it (Both), or the part hears neither (Off).", name(&t.control), t.function, match self.receive_of(r.0, &t.function) { "own" => "Replace", "none" => "Off", _ => "Both" }),
                None => "Takes no control assigned to it (Off).".into(),
            }));
            out.push(line("The dial steps how it takes the control: Replace, Both, Off, round. The Sound's own assignment is kept either way.".into()));
        }
        if self.b.cursor.at == Some(self.scene_row()) {
            out.push(head("Scene select"));
            out.push(line("The control that selects scenes in every Performance that has scenes: its position picks one from the list, the bottom the first. Without scenes it plays its default.".into()));
            out.push(line("A Performance that assigns this control something else plays that instead. An endless encoder has no position, so it selects nothing.".into()));
        }
        if let Some(c) = self.b.cursor.at.and_then(|at| at.checked_sub(1)).and_then(|i| self.controls.get(i)) {
            out.push(head(&name(&c.id)));
            out.push(line(format!("Plays now: {}", c.plays())));
            let layer = layer_text(&c.layer);
            if !layer.is_empty() {
                out.push(line(format!("From {layer} mapping")));
            }
            out.push(line(match (c.default_label.as_str(), layer_text(&c.default_layer)) {
                ("", _) => "By default: nothing".into(),
                (label, "") => format!("By default: {label}"),
                (label, layer) => format!("By default: {label} ({layer} mapping)"),
            }));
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
            (request, Err(e)) if e.code != 0 => {
                self.b.say(&crate::client::refusal(&e));
                if request == Request::SetSceneSelect {
                    self.out.push((Request::SceneSelect, "controllers.sceneSelect", json!({}))); // what it still is
                }
            }
            (Request::Controls, Ok(r)) => {
                self.controls = r["controls"].as_array().into_iter().flatten().map(read).collect();
                // How each part takes a functioned control assigned to it, the live list.
                self.takes = self.controls.iter().filter(|c| !c.function.is_empty())
                    .flat_map(|c| c.parts.iter().map(|p| PartTake { part: *p, control: c.id.clone(), function: c.function.clone() }).collect::<Vec<_>>()).collect();
            }
            (Request::Reset, Ok(_)) => {
                self.b.say("Back to the default");
                self.ask();
            }
            (Request::TakeUp, Ok(r)) => {
                self.b.say(&took_up(&r));
                self.ask();
            }
            (Request::Take, Ok(_)) => self.ask(),
            (Request::SceneSelect, Ok(r)) => self.scene_select = text(&r["control"]),
            _ => {}
        }
        self.show();
    }

    /// The dial on a row: the first chooses the next or previous part (the Performance first);
    /// a part's own row steps how it takes a control assigned to it; the last, the control that selects scenes.
    fn step(&mut self, at: usize, by: i64) {
        if at == 0 {
            let ids: Vec<u64> = std::iter::once(0).chain(self.parts.iter().map(|(id, _)| *id)).collect();
            let now = ids.iter().position(|&id| id == self.part).unwrap_or(0) as i64;
            let to = (now + by.signum()).clamp(0, ids.len() as i64 - 1) as usize;
            if ids[to] != self.part {
                self.part = ids[to];
                self.ask();
            }
        } else if let Some((id, _)) = at.checked_sub(1 + self.controls.len()).and_then(|i| self.parts.get(i)) {
            self.part_cycle(*id, by);
        } else if at == self.scene_row() {
            let ids: Vec<&str> = std::iter::once("").chain(self.controls.iter().filter(|c| c.selects_scenes()).map(|c| c.id.as_str())).collect();
            let now = ids.iter().position(|id| *id == self.scene_select).unwrap_or(0) as i64;
            let to = ids[(now + by.signum()).clamp(0, ids.len() as i64 - 1) as usize].to_string();
            if to != self.scene_select {
                self.out.push((Request::SetSceneSelect, "controllers.sceneSelect", json!({"control": to})));
                self.scene_select = to; // shown now; a refusal reads it again
            }
        }
    }

    /// Steps how a part takes the control assigned to it: Replace, Both, Off, then round, by
    /// setting the part's `input.receive` for the control's function (`parts.input`).
    fn part_cycle(&mut self, id: u64, by: i64) {
        let Some(t) = self.takes.iter().find(|t| t.part == id) else { return }; // no control assigned
        let current = match self.receive_of(id, &t.function) {
            "own" => 0,   // Replace
            "none" => 2,  // Off
            _ => 1,       // Both
        };
        let to = (current + by.signum()).rem_euclid(3);
        if to == current {
            return;
        }
        let Some(input) = self.inputs.iter().find(|(i, _)| *i == id).map(|inp| inp.1.clone()) else { return };
        let mut input = input;
        if !input["receive"].is_object() {
            input["receive"] = json!({});
        }
        match to {
            0 => input["receive"][t.function.as_str()] = json!("own"),  // Replace
            1 => { input["receive"].as_object_mut().map(|r| r.remove(t.function.as_str())); } // Both: all is the default, left out
            _ => input["receive"][t.function.as_str()] = json!("none"), // Off
        }
        self.out.push((Request::Take, "parts.input", json!({"part": id, "input": input})));
    }

    fn press(&mut self, at: usize) {
        let Some(c) = at.checked_sub(1).and_then(|i| self.controls.get(i)) else {
            self.b.editing = true; // Follows, a part's row or Scene select: the dial steps it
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
        assert_eq!(c.detail(), "Replaced: modulation · +2 more targets · 1 Sound mapping · not following Wheel 2".replace("Wheel 2", &name(&c.follows)));
        assert_eq!(read(&json!({"control": "knob:1", "status": "default"})).detail(), "Default");
        assert!(!read(&json!({"control": "knob:1", "status": "default"})).resettable());
        assert_eq!(read(&json!({"control": "knob:1", "status": "custom", "label": "Mute"})).detail(), "Custom");
    }

    #[test]
    fn an_assignment_over_a_controls_function_shows_what_it_does_to_it() {
        // The engine says `custom` for both: a function is no target of its own.
        let wheel = |passes: bool| read(&json!({"control": "wheel:2", "function": "modulation", "status": "custom", "label": "Cutoff", "default": {"label": "", "layer": ""}, "passes": passes}));
        assert_eq!(wheel(false).detail(), "Replaced: modulation");
        assert_eq!(wheel(true).detail(), "Custom · modulation plays too");
    }

    #[test]
    fn a_take_up_says_how_many() {
        assert_eq!([0, 1, 9].map(|n| took_up(&json!({"added": n}))), ["Nothing new to take up", "Took up 1 control", "Took up 9 controls"]);
        assert_eq!(took_up(&json!({"added": "x"})), "Nothing new to take up");
    }

    #[test]
    fn a_control_reads_wrong_typed_fields_as_nothing() {
        let c = read(&json!({"control": 3, "status": 4, "also": "x", "parts": {}, "unlinked": "yes"}));
        assert_eq!((c.id.as_str(), c.status.as_str(), c.also, c.parts.len(), c.unlinked), ("", "", 0, 0, false));
        assert_eq!(c.plays(), "Nothing");
    }
}

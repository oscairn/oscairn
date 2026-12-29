// SPDX-License-Identifier: AGPL-3.0-or-later
//! One part's settings, what Part Edit's PART page (part/page.rs, #531) shows and edits: the mixer's, which devices play
//! it, its key range and transpose, what it receives, where it plays to, its voices and its key.
//!
//! Everything is read from `graph.get` (asked by the shell on each `graph.changed`), the levels and
//! mutes that move live from `controls.changed` and the inputs from `session.status`. Edits are
//! `parts.level`, `parts.pan`, `parts.solo` and `parts.input` (the part's own input as `graph.get`
//! gives it with the one setting changed), `parts.midiOut`, `parts.output`, `parts.send`, `parts.lane`,
//! `parts.name` and `parts.remove`, each followed by `graph.commit`.
//!
//! The part's key (RFC 0033): "Key" follows the Performance's (named from `harmony.get`) or is a root of its own, then
//! "Scale" names its scale; `harmony.set` with the part.

use crate::play::{chain_nodes, devices_name, is_instrument};
use serde_json::{json, Value};
use std::collections::HashMap;

mod page;
pub use page::LAYOUT as PAGE_LAYOUT;
pub(crate) use page::{played, sounding};

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// session.status: the MIDI inputs the devices list offers.
    Status,
    /// graph.get with `saved`: the Performance as last saved or opened.
    Saved,
    /// harmony.get: the Performance's key and the names of the scales.
    Harmony,
    /// Any edit: its refusal is said.
    Edit,
}

pub type Out = (Request, &'static str, Value);

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Stay,
    /// The part was removed: out of Part Edit, to where it was opened from.
    Removed,
    /// The insert chain, and the sound chooser.
    Chain,
    Sound,
    /// The on-screen playing keyboard for this input (empty: the built-in keys).
    Keys(String),
    /// A press on the name: the on-screen keyboard, with this title and text; `entered` takes the result.
    Prompt(String, String),
}

/// What a press acts on, and the choices.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    Name,
    Mute,
    Solo,
    /// The part's note input (its input wires): off, it takes no new notes and held ones end.
    InputOn,
    /// The part's power: off, its plugins ring out and are not run.
    PluginOn,
    Output,
    Key,
    Scale,
    Channel,
    MaxNotes,
    Reserve,
    Priority,
    Keyboard,
    MidiChannel,
    Remove,
}

/// The two lists of devices: where the part plays from, and the outputs its MIDI goes to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Menu {
    Devices,
    MidiOut,
}

/// Notes at once and reserved notes, as the JUCE menus offer them (0: any, none).
const NOTE_CHOICES: [i64; 14] = [1, 2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 24, 32, 64];

/// What a part receives of a class of controls, as the file says it: every device's, none, its own devices'.
const RECEIVE: [&str; 3] = ["all", "none", "own"];
const TRANSPOSE: i64 = 24;
/// The twelve roots, as the pad editor names them.
const ROOTS: [&str; 12] = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];
/// A key with no scale name (the Performance's before harmony.get answers): major.
const MAJOR: [i64; 7] = [0, 2, 4, 5, 7, 9, 11];

/// A key as the pad editor names it: "D Minor", else "D, custom" for a scale with no name.
fn key_text(key: &Value) -> String {
    let root = ROOTS[key["root"].as_u64().unwrap_or(0) as usize % 12];
    match key["name"].as_str() {
        Some(name) => format!("{root} {name}"),
        None => format!("{root}, custom"),
    }
}

/// A level in dB, as the JUCE page's label has it.
fn db(level: f64) -> String {
    if level > 0. { format!("{:.1} dB", 20. * level.log10()).replace('-', "−") } else { "−∞ dB".into() }
}

pub(crate) fn pan_text(pan: f64) -> String {
    let n = (pan.abs() * 100.).round() as i64;
    match n {
        0 => "Center".into(),
        _ => format!("{} {n}", if pan < 0. { "L" } else { "R" }),
    }
}

fn signed(n: i64) -> String {
    match n {
        0 => "0".into(),
        n if n > 0 => format!("+{n}"),
        n => format!("−{}", -n),
    }
}

#[derive(Clone, Default)]
pub struct Screen {
    graph: Value,
    id: u64,
    /// The part as graph.get gives it, with the edits made since: successive steps build on each other.
    part: Value,
    /// session.status's midiInputs and midiOutputs.
    inputs: Vec<Value>,
    outputs: Vec<Value>,
    /// harmony.get: the Performance's key (`root`, `scale`, `name`; null until read) and the scales' names.
    perf_key: Value,
    scales: Vec<String>,
    /// Remove part was pressed once: the next press removes it.
    removing: bool,
    /// The profile offers the on-screen playing keyboard ("Play on the screen keys").
    pub keys: bool,
    /// What was said last (a refusal), for the PART page too.
    said: String,
    /// The octave the PART page's steppers last showed when one was pressed: a transpose reads as it and the semitones
    /// left while they stay within an octave of it (part/page.rs `octave_split`), so Octave + at −1 shows +1 and −1,
    /// not 0 and +11, and Transpose + at −12 shows −1 and +1, not 0 and −11.
    octave: Option<i64>,
    /// The part's own range limited its zones since the part was opened: the page keeps its row, so widening it to every key
    /// does not take the row away from under the dial.
    limited: bool,
    /// Each part's plugins that played when its power went off: power on brings back those, not the ones already off.
    /// shortcut: kept while the app runs; after a restart power on wakes every plugin. The engine would have to store it.
    asleep: HashMap<u64, Vec<u64>>,
    /// graph.get's answer with `saved`: what the edited marks differ from; null until read.
    saved: Value,
    /// Requests for the shell to send.
    pub out: Vec<Out>,
}

impl Screen {
    /// The input that plays this part, for its keyboard: the first device rule that names a connected
    /// input; else the built-in keys (empty).
    fn keys_input(&self) -> String {
        let named = self.part["input"]["devices"].as_array().into_iter().flatten().filter(|r| matches!(r["kind"].as_str(), Some("usbNamed" | "network" | "app")));
        for rule in named {
            if let Some(e) = self.inputs.iter().find(|e| e["name"].as_str().is_some_and(|n| crate::piano::rule_names(rule, n))) {
                return e["name"].as_str().unwrap_or_default().to_string();
            }
        }
        String::new()
    }

    pub fn open(&mut self, id: u32) {
        self.id = id as u64;
        self.removing = false;
        self.octave = None;
        self.limited = false;
        self.say(String::new());
        self.load();
    }

    pub fn graph(&mut self, graph: &Value) {
        self.graph = graph.clone();
        self.load();
    }

    fn load(&mut self) {
        self.part = self.graph["parts"].as_array().and_then(|p| p.iter().find(|p| p["id"].as_u64() == Some(self.id))).cloned().unwrap_or(Value::Null);
        let (low, high, _) = self.zone();
        self.limited |= (low, high) != (0, 127) || self.velocities() != (0, 127);
    }

    /// controls.changed: this part's level, pan and mute moved live.
    pub fn controls(&mut self, params: &Value) {
        if !self.part.is_object() {
            return;
        }
        for c in params["parts"].as_array().into_iter().flatten().filter(|c| c["part"].as_u64() == Some(self.id)) {
            for key in ["level", "pan"] {
                if let Some(v) = c[key].as_f64() {
                    self.part[key] = json!(v);
                }
            }
            if let Some(m) = c["mute"].as_bool() {
                self.part["mute"] = json!(m);
            }
        }
    }

    /// session.status, as a reply or a notification: the MIDI inputs, when it has them.
    pub fn endpoints(&mut self, status: &Value) {
        if let Some(inputs) = status["midiInputs"].as_array() {
            self.inputs = inputs.clone();
        }
        if let Some(outputs) = status["midiOutputs"].as_array() {
            self.outputs = outputs.clone();
        }
    }

    /// Whether an edit was refused: the shell then asks the graph again, which puts the page right.
    pub fn reply(&mut self, request: Request, result: Result<Value, crate::client::Error>) -> bool {
        match (request, result) {
            (Request::Status, Ok(r)) => self.endpoints(&r),
            (Request::Saved, Ok(r)) => self.saved = r,
            (Request::Harmony, Ok(r)) => {
                self.perf_key = r["key"].clone();
                self.scales = r["scales"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(String::from)).collect();
            }
            (Request::Edit, Err(e)) if e.code != 0 => {
                self.say(crate::client::refusal(&e));
                return true;
            }
            _ => {}
        }
        false
    }

    fn say(&mut self, text: String) {
        self.said = text;
    }

    /// The buses a part can play to or send to: every bus but itself, as the JUCE page lists them.
    fn buses(&self) -> Vec<(u64, String)> {
        self.graph["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["input"]["kind"] == "bus" && p["id"].as_u64() != Some(self.id))
            .filter_map(|p| Some((p["id"].as_u64()?, p["name"].as_str().unwrap_or_default().to_string())))
            .collect()
    }

    /// A list's choices, as the JUCE page's menus: any, (for inputs) the kinds, then each endpoint; a rule is None for "any".
    fn options(&self, menu: Menu) -> Vec<(String, Option<Value>)> {
        let rule = |kind: &str, port: i64, pattern: &str, matches: &str| json!({"kind": kind, "port": port, "pattern": pattern, "match": matches});
        let mut options: Vec<(String, Option<Value>)> = vec![(if menu == Menu::Devices { "Any device" } else { "Off" }.into(), None)];
        if menu == Menu::Devices {
            for kind in ["builtIn", "external", "usb", "network"] {
                let r = rule(kind, 0, "", "contains");
                options.push((devices_name(&json!([r.clone()])), Some(r)));
            }
        }
        let endpoints = if menu == Menu::Devices { &self.inputs } else { &self.outputs };
        for e in endpoints {
            let name = e["name"].as_str().unwrap_or_default();
            let r = match e["kind"].as_str() {
                Some("builtIn") => rule("builtIn", 0, "", "contains"),
                Some("port") => rule("port", e["port"].as_i64().unwrap_or(0), "", "contains"),
                Some("network") => rule("network", 0, name, "equals"),
                Some("app") => rule("app", 0, name, "equals"),
                _ => rule("usbNamed", 0, name, "equals"),
            };
            if options.iter().any(|(_, o)| o.as_ref() == Some(&r)) {
                continue;
            }
            let label = if e["kind"] == "port" { format!("{} ({name})", devices_name(&json!([r.clone()]))) } else { name.to_string() };
            options.push((label, Some(r)));
        }
        if menu == Menu::MidiOut {
            // Rules naming outputs that are not connected stay on the list, to untick.
            for r in self.part["midiOut"]["devices"].as_array().into_iter().flatten() {
                if !options.iter().any(|(_, o)| o.as_ref() == Some(r)) {
                    options.push((format!("{} (not connected)", devices_name(&json!([r.clone()]))), Some(r.clone())));
                }
            }
        }
        options
    }

    /// The rules the list ticks: the part's input devices, or its MIDI out's.
    fn rules(&self, menu: Menu) -> Vec<Value> {
        let key = if menu == Menu::Devices { &self.part["input"]["devices"] } else { &self.part["midiOut"]["devices"] };
        key.as_array().cloned().unwrap_or_default()
    }

    fn zone(&self) -> (i64, i64, i64) {
        let z = &self.part["input"]["zones"][0];
        (z["keys"][0].as_i64().unwrap_or(0), z["keys"][1].as_i64().unwrap_or(127), z["transpose"].as_i64().unwrap_or(0))
    }

    /// The first zone's velocities as MIDI values.
    fn velocities(&self) -> (i64, i64) {
        let z = &self.part["input"]["zones"][0];
        let v = |i: usize, d: f64| (z["velocities"][i].as_f64().unwrap_or(d) * 127.).round() as i64;
        (v(0, 0.), v(1, 1.))
    }

    /// The MIDI channel the zones take: 1 to 16, 0 any, -1 more than one, as the JUCE page's zoneChannel.
    fn channel(&self) -> i64 {
        let zones = self.part["input"]["zones"].as_array().cloned().unwrap_or_default();
        let mask = |z: &Value| z["channels"].as_u64().unwrap_or(65535);
        let first = zones.first().map_or(65535, mask);
        if zones.iter().any(|z| mask(z) != first) {
            -1
        } else if first == 65535 {
            0
        } else if first.is_power_of_two() && first < 65536 {
            first.trailing_zeros() as i64 + 1
        } else {
            -1
        }
    }

    fn input_number(&self, key: &str) -> i64 {
        self.part["input"][key].as_i64().unwrap_or(0)
    }

    /// The values a dial steps through for a choice, and the one now; None for an item that is no choice.
    fn choices(&self, item: Item) -> Option<(Vec<i64>, i64)> {
        let max = self.input_number("maxNotes");
        Some(match item {
            Item::Channel => ((0..=16).collect(), self.channel().max(0)),
            Item::MaxNotes => (std::iter::once(0).chain(NOTE_CHOICES).collect(), max),
            Item::Reserve => (std::iter::once(0).chain(NOTE_CHOICES.into_iter().filter(|n| max == 0 || *n <= max)).collect(), self.input_number("reserve")),
            Item::Priority => ((0..=10).collect(), self.input_number("priority")),
            Item::MidiChannel => ((0..=16).collect(), self.part["midiOut"]["channel"].as_i64().unwrap_or(0)),
            Item::Output => (std::iter::once(0).chain(self.buses().into_iter().map(|(id, _)| id as i64)).collect(), self.part["bus"].as_i64().unwrap_or(0)),
            // Follow the Performance's key (-1), or a root.
            Item::Key => (std::iter::once(-1).chain(0..12).collect(), self.part["key"]["root"].as_i64().unwrap_or(-1)),
            // The scales by name; -1 stands for the one it has now when that is none of them.
            Item::Scale => {
                let at = self.scales.iter().position(|n| self.part["key"]["name"].as_str() == Some(n));
                (if at.is_none() { std::iter::once(-1).chain(0..self.scales.len() as i64).collect() } else { (0..self.scales.len() as i64).collect() }, at.map_or(-1, |a| a as i64))
            }
            _ => return None,
        })
    }

    fn choice_text(&self, item: Item, value: i64) -> String {
        let channel = |zero: &str| if value == 0 { zero.to_string() } else { format!("Channel {value}") };
        match item {
            Item::Channel if self.channel() < 0 => "Several channels".into(),
            Item::Channel => channel("Any channel"),
            Item::MaxNotes if value == 0 => "Any".into(),
            Item::Reserve if value == 0 => "None".into(),
            Item::MaxNotes | Item::Reserve => value.to_string(),
            Item::Priority => match value {
                0 => "0 (gives way first)".into(),
                10 => "10 (gives way last)".into(),
                n => n.to_string(),
            },
            Item::MidiChannel => channel("Own channels"),
            Item::Key if value < 0 => match self.perf_key["root"].as_u64() {
                Some(_) => format!("Performance's ({})", key_text(&self.perf_key)),
                None => "Performance's".into(),
            },
            Item::Key => ROOTS[value as usize % 12].into(),
            Item::Scale if value < 0 => format!("Custom ({})", self.part["key"]["scale"].as_array().into_iter().flatten().filter_map(Value::as_i64).map(|n| n.to_string()).collect::<Vec<_>>().join(" ")),
            Item::Scale => self.scales.get(value as usize).cloned().unwrap_or_default(),
            Item::Output if value == 0 => "Main".into(),
            Item::Output => self.buses().into_iter().find(|(id, _)| *id as i64 == value).map_or_else(|| "a bus".into(), |b| b.1),
            _ => String::new(),
        }
    }

    fn send_level_of(&self, bus: u64) -> f64 {
        self.part["sends"].as_array().into_iter().flatten().find(|s| s["bus"].as_u64() == Some(bus)).and_then(|s| s["level"].as_f64()).unwrap_or(0.)
    }

    /// The part's sound as the panel names it: the first instrument.
    fn sound_name(&self) -> String {
        let nodes: HashMap<u64, &Value> = self.graph["nodes"].as_array().into_iter().flatten().filter_map(|n| Some((n["id"].as_u64()?, n))).collect();
        let mut flat = Vec::new();
        chain_nodes(&self.part["chain"], &self.part["splits"], 0, &mut flat);
        flat.iter().find_map(|n| nodes.get(n).filter(|n| is_instrument(n)).and_then(|n| n["name"].as_str())).unwrap_or("No instrument").to_string()
    }

    pub fn id(&self) -> u32 {
        self.id as u32
    }

    /// "Off" for no outputs, else the outputs by name, "(not connected)" when none of the rules finds one.
    fn midi_out_name(&self) -> String {
        let rules = self.rules(Menu::MidiOut);
        if rules.is_empty() {
            return "Off".into();
        }
        let name = devices_name(&Value::Array(rules.clone()));
        let found = self.options(Menu::MidiOut).iter().any(|(label, o)| o.as_ref().is_some_and(|r| rules.contains(r)) && !label.ends_with("(not connected)"));
        if found { name } else { format!("{name} (not connected)") }
    }

    /// The wires that bring the part its notes: owned by it, from the graph's input (0xFFFFFFFE).
    fn input_wires(&self) -> Vec<u64> {
        let wires = self.graph["wires"].as_array().into_iter().flatten();
        wires.filter(|w| w["owner"] == "part" && w["part"].as_u64() == Some(self.id) && w["kind"] == "notes" && w["from"].as_u64() == Some(0xFFFF_FFFE)).filter_map(|w| w["id"].as_u64()).collect()
    }

    fn input_on(&self) -> bool {
        let ids = self.input_wires();
        self.graph["wires"].as_array().into_iter().flatten().any(|w| w["enabled"] != false && ids.contains(&w["id"].as_u64().unwrap_or(u64::MAX)))
    }

    /// The part's first instrument, as the info panel names it.
    fn instrument(&self) -> Option<u64> {
        let mut flat = Vec::new();
        chain_nodes(&self.part["chain"], &self.part["splits"], 0, &mut flat);
        let nodes = self.graph["nodes"].as_array()?;
        flat.into_iter().find(|n| nodes.iter().any(|x| x["id"].as_u64() == Some(*n) && is_instrument(x)))
    }

    fn plugin_on(&self) -> bool {
        self.part.is_object() && !crate::edit::asleep(&self.graph, &self.part)
    }

    /// The part's power (#531): off puts every plugin of it to sleep, on wakes those that played before.
    fn set_power(&mut self, on: bool) {
        let mut flat = Vec::new();
        chain_nodes(&self.part["chain"], &self.part["splits"], 0, &mut flat);
        let Some(nodes) = self.graph["nodes"].as_array_mut() else { return };
        let mut turn: Vec<&mut Value> = nodes.iter_mut().filter(|n| n["id"].as_u64().is_some_and(|id| flat.contains(&id)) && (n["enabled"] != false) != on).collect();
        if on {
            let slept = self.asleep.remove(&self.id).unwrap_or_default();
            // None of them there (the app restarted, the chain changed): all of the part's.
            if turn.iter().any(|n| n["id"].as_u64().is_some_and(|id| slept.contains(&id))) {
                turn.retain(|n| n["id"].as_u64().is_some_and(|id| slept.contains(&id)));
            }
        } else {
            self.asleep.insert(self.id, turn.iter().filter_map(|n| n["id"].as_u64()).collect());
        }
        for n in turn {
            n["enabled"] = json!(on);
            self.out.push((Request::Edit, "graph.enable", json!({"node": n["id"], "enabled": on})));
        }
        self.out.push((Request::Edit, "graph.commit", json!({})));
        self.say(String::new());
    }

    /// An edit, followed by `graph.commit` as every JUCE setter does (what the engine stages is
    /// compiled; after a live one, a fader or a pan, it compiles nothing).
    fn edit(&mut self, method: &'static str, params: Value) {
        self.say(String::new());
        self.out.push((Request::Edit, method, params));
        self.out.push((Request::Edit, "graph.commit", json!({})));
    }

    fn send_input(&mut self) {
        let params = json!({"part": self.id, "input": self.part["input"].clone()});
        self.edit("parts.input", params);
    }

    fn send_midi_out(&mut self) {
        let params = json!({"part": self.id, "midiOut": self.part["midiOut"].clone()});
        self.edit("parts.midiOut", params);
    }

    fn send_level(&mut self) {
        let params = json!({"part": self.id, "level": self.part["level"].as_f64().unwrap_or(1.), "mute": self.part["mute"].as_bool().unwrap_or(false)});
        self.edit("parts.level", params);
    }

    /// A change to the first zone; a zone that passes everything is no zone, as the JUCE page's editZone has it.
    fn edit_zone(&mut self, change: impl FnOnce(&mut Value)) {
        let list = self.part["input"]["zones"].as_array().cloned().unwrap_or_default();
        self.part["input"]["zones"] = Value::Array(edit_zones(list, change));
    }

    /// The first zone's keys and transpose set, the highest key never under the lowest.
    fn set_zone(&mut self, low: i64, high: i64, transpose: i64) {
        self.edit_zone(|z| {
            z["keys"] = json!([low, high]);
            z["transpose"] = json!(transpose);
        });
    }

    fn set_velocities(&mut self, low: i64, high: i64) {
        self.edit_zone(|z| z["velocities"] = json!([low as f64 / 127., high as f64 / 127.]));
    }

    /// The MIDI channel every zone takes (0 any), as the JUCE page's zoneChannels: zones left identical
    /// are one zone, and one that passes everything goes.
    fn set_channel(&mut self, channel: i64) {
        let mask = if channel == 0 { 65535 } else { 1u64 << (channel - 1) };
        let mut zones = self.part["input"]["zones"].as_array().cloned().unwrap_or_default();
        if zones.is_empty() && channel != 0 {
            zones.push(default_zone());
        }
        for z in &mut zones {
            z["channels"] = json!(mask);
        }
        let mut kept: Vec<Value> = Vec::new();
        for z in zones {
            if !kept.contains(&z) {
                kept.push(z);
            }
        }
        if channel == 0 && kept.len() == 1 && kept[0] == default_zone() {
            kept.clear();
        }
        self.part["input"]["zones"] = Value::Array(kept);
    }

    /// A send's level; without a level the send is removed, as the JUCE page's setSendLevel does at 0.
    fn set_send(&mut self, bus: u64, level: f64) {
        let mut sends = self.part["sends"].as_array().cloned().unwrap_or_default();
        sends.retain(|s| s["bus"].as_u64() != Some(bus));
        let params = if level > 0. {
            sends.push(json!({"bus": bus, "level": level}));
            json!({"part": self.id, "bus": bus, "level": level})
        } else {
            json!({"part": self.id, "bus": bus})
        };
        self.part["sends"] = Value::Array(sends);
        self.edit("parts.send", params);
    }

    /// A choice stepped along its values.
    fn dial_choice(&mut self, item: Item, by: i64) {
        let Some((values, now)) = self.choices(item) else { return };
        let at = values.iter().position(|v| *v == now).map_or_else(|| values.iter().position(|v| *v >= now).unwrap_or(values.len() - 1) as i64, |p| p as i64);
        let to = values[(at + by).clamp(0, values.len() as i64 - 1) as usize];
        if to == now {
            return;
        }
        match item {
            Item::Channel => {
                self.set_channel(to);
                self.send_input();
            }
            Item::MaxNotes => {
                self.part["input"]["maxNotes"] = json!(to);
                if to > 0 && self.input_number("reserve") > to {
                    self.part["input"]["reserve"] = json!(to);
                }
                self.send_input();
            }
            Item::Reserve => {
                self.part["input"]["reserve"] = json!(to);
                self.send_input();
            }
            Item::Priority => {
                self.part["input"]["priority"] = json!(to);
                self.send_input();
            }
            // Disabled while no output is chosen, as the JUCE menu is.
            Item::MidiChannel if !self.rules(Menu::MidiOut).is_empty() => {
                self.part["midiOut"]["channel"] = json!(to);
                self.send_midi_out();
            }
            Item::Key if to < 0 => {
                self.part["key"] = Value::Null; // follows the Performance's again
                self.edit("harmony.set", json!({"part": self.id, "key": null}));
            }
            Item::Key => {
                // A root of its own, in the scale it had (else the Performance's, else major).
                let own = self.part["key"].is_object();
                let was = if own { self.part["key"].clone() } else { self.perf_key.clone() };
                let scale = match was["name"].as_str() {
                    Some(name) => json!(name),
                    None => was["scale"].as_array().filter(|a| !a.is_empty()).map_or_else(|| json!(MAJOR), |a| json!(a)),
                };
                let key = json!({"root": to, "scale": scale});
                self.part["key"] = json!({"root": to, "scale": was["scale"].clone(), "name": was["name"].clone()});
                self.edit("harmony.set", json!({"part": self.id, "key": key}));
            }
            Item::Scale => {
                let Some(name) = self.scales.get(to.max(0) as usize).cloned() else { return };
                let root = self.part["key"]["root"].as_i64().unwrap_or(0);
                self.part["key"] = json!({"root": root, "scale": [], "name": name});
                self.edit("harmony.set", json!({"part": self.id, "key": {"root": root, "scale": name}}));
            }
            Item::Output => {
                self.part["bus"] = json!(to);
                let params = if to == 0 { json!({"part": self.id}) } else { json!({"part": self.id, "bus": to}) };
                self.edit("parts.output", params);
            }
            _ => {}
        }
    }

    fn toggle(&mut self, menu: Menu, option: Option<Value>) {
        let mut rules = self.rules(menu);
        match option {
            None => rules.clear(),
            Some(r) => match rules.iter().position(|x| x == &r) {
                Some(p) => {
                    rules.remove(p);
                }
                None => rules.push(r),
            },
        }
        match menu {
            Menu::Devices => {
                self.part["input"]["devices"] = Value::Array(rules);
                self.send_input();
            }
            Menu::MidiOut => {
                if !self.part["midiOut"].is_object() {
                    self.part["midiOut"] = json!({"channel": 0});
                }
                self.part["midiOut"]["devices"] = Value::Array(rules);
                self.send_midi_out();
            }
        }
    }

    /// A press on an item: what it switches, opens or asks.
    fn press(&mut self, item: Item) -> Outcome {
        if item != Item::Remove {
            self.removing = false;
        }
        match item {
            Item::Mute => {
                let on = !self.part["mute"].as_bool().unwrap_or(false);
                self.part["mute"] = json!(on);
                self.send_level();
            }
            Item::Solo => {
                let on = !self.part["solo"].as_bool().unwrap_or(false);
                self.part["solo"] = json!(on);
                let params = json!({"part": self.id, "solo": on});
                self.edit("parts.solo", params);
            }
            Item::InputOn => {
                let on = !self.input_on();
                for w in self.input_wires() {
                    self.out.push((Request::Edit, "wires.enable", json!({"wire": w, "enabled": on})));
                    if let Some(wire) = self.graph["wires"].as_array_mut().and_then(|ws| ws.iter_mut().find(|x| x["id"].as_u64() == Some(w))) {
                        wire["enabled"] = json!(on);
                    }
                }
                self.out.push((Request::Edit, "graph.commit", json!({})));
                self.say(String::new());
            }
            Item::PluginOn if self.instrument().is_some() => self.set_power(!self.plugin_on()),
            Item::Name => {
                return Outcome::Prompt("Name of the part".into(), self.part["name"].as_str().unwrap_or_default().into());
            }
            Item::Keyboard => return Outcome::Keys(self.keys_input()),
            Item::Remove if !self.removing => self.removing = true,
            Item::Remove => {
                self.removing = false;
                let params = json!({"part": self.id});
                self.edit("parts.remove", params);
                return Outcome::Removed;
            }
            _ => {}
        }
        Outcome::Stay
    }

    /// The keyboard's text, after Done: the part's new name. Nothing typed keeps the name it has.
    pub fn entered(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() || self.part["name"].as_str() == Some(text) {
            return;
        }
        self.part["name"] = json!(text);
        let params = json!({"part": self.id, "name": text});
        self.edit("parts.name", params);
    }
}

/// A list of zones with a change to the first (a default zone when there is none); a zone that passes every
/// note is no zone, as `editZone` and `setLaneKeys` have it.
pub(crate) fn edit_zones(mut list: Vec<Value>, change: impl FnOnce(&mut Value)) -> Vec<Value> {
    let mut zone = list.first().cloned().unwrap_or_else(default_zone);
    change(&mut zone);
    let everything = zone == default_zone();
    if list.is_empty() {
        if !everything {
            list.push(zone);
        }
    } else if everything && list.len() == 1 {
        list.clear();
    } else {
        list[0] = zone;
    }
    list
}

/// A zone that passes every note, as `graph.get` words it.
pub(crate) fn default_zone() -> Value {
    json!({"keys": [0, 127], "velocities": [0, 1], "channels": 65535, "transpose": 0, "curve": 1, "fixedVelocity": 0})
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_text_names_root_and_scale() {
        assert_eq!(key_text(&json!({"root": 2, "name": "Minor"})), "D Minor");
        assert_eq!(key_text(&json!({"root": 0, "name": "Major"})), "C Major");
        assert_eq!(key_text(&json!({"root": 11, "name": "Phrygian"})), "B Phrygian");
    }

    #[test]
    fn key_text_without_a_scale_is_custom() {
        assert_eq!(key_text(&json!({"root": 7})), "G, custom");
        assert_eq!(key_text(&json!({"root": 3, "name": null})), "D♯, custom");
        // A name that is not a string is no scale's name.
        assert_eq!(key_text(&json!({"root": 4, "name": 6})), "E, custom");
    }

    #[test]
    fn key_text_wraps_odd_roots_for_the_pad() {
        // The twelve roots repeat; an editor that sends no root or one off the pad is C.
        assert_eq!(key_text(&json!({"root": 25, "name": "Minor"})), "C♯ Minor");
        assert_eq!(key_text(&json!({"name": "Minor"})), "C Minor");
        assert_eq!(key_text(&json!({"root": -1})), "C, custom");
    }

    #[test]
    fn db_shows_decibels_or_silence() {
        assert_eq!(db(1.), "0.0 dB");
        assert_eq!(db(0.5), "−6.0 dB");
        assert_eq!(db(2.), "6.0 dB");
        assert_eq!(db(0.001), "−60.0 dB");
        // 0 dB is unity: louder and quieter are the two signs of the same size.
        assert_eq!(db(0.5).replace('−', "-"), "-6.0 dB");
        // Not a level: silence's own label.
        assert_eq!(db(0.), "−∞ dB");
        assert_eq!(db(-3.), "−∞ dB");
        assert_eq!(db(f64::NAN), "−∞ dB");
    }

    #[test]
    fn pan_text_steps_hundredths_one_side_or_center() {
        assert_eq!(pan_text(0.), "Center");
        assert_eq!(pan_text(0.5), "R 50");
        assert_eq!(pan_text(-0.5), "L 50");
        assert_eq!(pan_text(-1.), "L 100");
        // Rounding, never a sign on silence.
        assert_eq!(pan_text(0.004), "Center");
        assert_eq!(pan_text(f64::NAN), "Center");
    }

    #[test]
    fn signed_is_zero_or_unbroken_above() {
        assert_eq!(signed(0), "0");
        assert_eq!(signed(5), "+5");
        assert_eq!(signed(-5), "−5");
        assert_eq!(signed(24), "+24");
        assert_eq!(signed(-24), "−24");
    }

    #[test]
    fn default_zone_passes_every_note() {
        assert_eq!(default_zone(), json!({"keys": [0, 127], "velocities": [0, 1], "channels": 65535, "transpose": 0, "curve": 1, "fixedVelocity": 0}));
    }

    #[test]
    fn edit_zones_keeps_one_zone_passing_everything_out() {
        let changed = |z: &mut Value| { z["transpose"] = json!(3); };
        // None yet: a change adds the zone, a zone that passes everything stays none.
        assert_eq!(edit_zones(vec![], changed), vec![default_zone_ref(3)]);
        assert_eq!(edit_zones(vec![], |z| { z["transpose"] = json!(0); }), Vec::<Value>::new());
        // The only zone now all-passing: clearing it leaves none.
        assert_eq!(edit_zones(vec![default_zone()], |z| { z["transpose"] = json!(0); }), Vec::<Value>::new());
        // With more than one, the first takes the change and the rest keep theirs.
        let list = vec![default_zone(), default_zone()];
        let out = edit_zones(list, changed);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], default_zone_ref(3));
        assert_eq!(out[1], default_zone());
        // A single zone in use: it is changed, never dropped.
        assert_eq!(edit_zones(vec![default_zone_ref(3)], changed), vec![default_zone_ref(3)]);
    }

    fn default_zone_ref(transpose: i64) -> Value {
        let mut z = default_zone();
        z["transpose"] = json!(transpose);
        z
    }

}

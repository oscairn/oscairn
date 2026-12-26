// SPDX-License-Identifier: AGPL-3.0-or-later
//! The PART page (#531): the part's settings as the parameters of a page drawn from the host's own layout file
//! (`ui/layouts/part.json`, docs/layout-file.md), by the same renderer as a plugin's page (params.rs). The page asks
//! the engine nothing: the shell gives it this part's parameters, values and value texts whole (`page`), and a value
//! the page sets comes back here (`page_set`), which edits the part with the requests its settings take (part.rs).
//!
//! A choice is a stepped parameter whose value is the choice's place in its list (an output, a key, notes at once).
//! An action (Rename, Load sound, Remove part...) is a two-valued parameter the layout draws as a `button`: a press sets
//! it, which does the action, and the value goes back to 0 with the next snapshot. A hidden fact a visibility rule needs
//! (the part takes notes, a send's bus is there) is a read-only parameter on no page.

use super::{pan_text, signed, Item, Menu, Outcome, Screen, RECEIVE};
use crate::play::{devices_name, fraction, level_at, note_name};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// The page's parameters (as `params.list` words them), their values, each value's text by parameter and value bits,
/// and the parameters marked edited (they differ from the Performance as last saved or opened, or the sound from the one
/// the part was loaded from).
pub type Page = (Value, Vec<(u32, f64)>, Texts, HashSet<u32>);
/// A value's words, by its parameter and its bits.
type Texts = HashMap<(u32, u64), String>;

/// The host's layout file of the PART page.
pub const LAYOUT: &str = include_str!("../../layouts/part.json");

/// The sends the page has room for: the layout file names one slider for each.
pub const SENDS: u32 = 8;

const NAME: u32 = 1;
const POWER: u32 = 2;
const MUTE: u32 = 3;
const SOLO: u32 = 4;
const SOUND: u32 = 5;
const LEVEL: u32 = 6;
const PAN: u32 = 7;
const KEY_LOW: u32 = 8;
const KEY_HIGH: u32 = 9;
const VELOCITY_LOW: u32 = 10;
const VELOCITY_HIGH: u32 = 11;
const TRANSPOSE: u32 = 12;
const OCTAVE: u32 = 13;
/// The actions: Load sound, Save as sound, Insert effects, Play on the screen keys, Remove part.
const LOAD_SOUND: u32 = 14;
const SAVE_SOUND: u32 = 15;
const EFFECTS: u32 = 16;
const SCREEN_KEYS: u32 = 17;
const REMOVE: u32 = 18;
const DEVICES: u32 = 20;
const CHANNEL: u32 = 21;
const KEY_INPUT: u32 = 22;
/// The receive classes from here on, in `CLASSES`' order.
const RECEIVES: u32 = 23;
const CURVE: u32 = 33;
const OUTPUT: u32 = 40;
const MIDI_OUT: u32 = 41;
const MIDI_CHANNEL: u32 = 42;
/// Send n (1 to `SENDS`) is `SEND + n`; whether its bus is there, `SEND_SHOWN + n`.
const SEND: u32 = 50;
const SEND_SHOWN: u32 = 60;
const MAX_NOTES: u32 = 70;
const RESERVE: u32 = 71;
const PRIORITY: u32 = 72;
const KEY: u32 = 80;
const SCALE: u32 = 81;
/// Zone n's (1 to `ZONES`) lowest and highest key, lowest and highest velocity and whether it is there, from `ZONE * n + 100`.
const ZONE: u32 = 10;
const ZONE_BASE: u32 = 100;
/// The zones the page has room for: the layout file names a row for each.
/// shortcut: a part's zones past the eighth are set on the chain screen; more rows when anyone makes that many.
pub const ZONES: u32 = 8;
/// Hidden facts for visibility rules: the part takes notes, it is no bus, it has note input wires, a key of its own, an
/// instrument (what Power switches).
const TAKES_NOTES: u32 = 90;
const NOT_BUS: u32 = 91;
const HAS_INPUT: u32 = 92;
const OWN_KEY: u32 = 93;
const HAS_INSTRUMENT: u32 = 94;
/// The part's own range shows: it has no zones, or it limits them.
const OWN_RANGE: u32 = 95;
/// The profile offers the on-screen playing keyboard, for a part that has notes to play.
const KEYS_OFFERED: u32 = 96;

/// What `parts.input`'s `receive` names, the pedals first, with the page's names (the pedals under a Pedals heading).
const CLASSES: [(&str, &str); 10] = [
    ("sustain", "Sustain"),
    ("sostenuto", "Sostenuto"),
    ("soft", "Soft"),
    ("pitchBend", "Pitch bend"),
    ("modulation", "Mod wheel"),
    ("breath", "Breath"),
    ("foot", "Foot"),
    ("expression", "Expression"),
    ("portamento", "Portamento"),
    ("aftertouch", "Aftertouch"),
];
/// The pedals' receives (`RECEIVE`'s order) as the page words them.
const PEDAL_WORDS: [&str; 3] = ["Every device", "None", "Its devices'"];

/// The velocity curves the page offers: a zone's `curve`, velocity out = in^curve (docs/control-protocol.md "Zones").
/// Below 1 a light touch plays louder; above 1 it takes a heavier one.
const CURVES: [f64; 5] = [0.5, 0.7, 1., 1.4, 2.];

fn curve_text(c: f64) -> String {
    if c == 1. {
        "Normal".into()
    } else if c < 1. {
        format!("Light ({c})")
    } else {
        format!("Heavy ({c})")
    }
}

/// The choice items by their parameter.
fn choice_item(id: u32) -> Option<Item> {
    Some(match id {
        CHANNEL => Item::Channel,
        OUTPUT => Item::Output,
        MIDI_CHANNEL => Item::MidiChannel,
        MAX_NOTES => Item::MaxNotes,
        RESERVE => Item::Reserve,
        PRIORITY => Item::Priority,
        KEY => Item::Key,
        SCALE => Item::Scale,
        _ => return None,
    })
}

/// A parameter of the page as `params.list` words one; its default (what Reset puts back) the least it can be from 0.
fn param(id: u32, name: &str, min: f64, max: f64, stepped: bool) -> Value {
    json!({"id": id, "name": name, "module": "Part", "minimum": min, "maximum": max, "defaultValue": min.max(0.).min(max), "stepped": stepped})
}

fn read_only(id: u32, name: &str) -> Value {
    json!({"id": id, "name": name, "module": "Part", "minimum": 0, "maximum": 1, "stepped": true, "flags": crate::grid::FLAG_READONLY})
}

impl Screen {
    /// The part's own settings as the PART page shows them: its parameters (as `params.list` gives a plugin's), their
    /// values, the texts of each value shown, and what is marked edited. What was said last (a refusal) is `said`.
    pub fn page(&self) -> Page {
        let (list, values, texts) = self.settings();
        let mut edited = self.edited(&values, &texts);
        if self.part["from"]["modified"] == true {
            edited.insert(SOUND);
        }
        (list, values, texts, edited)
    }

    /// The settings that differ from the part's as last saved or opened (#531), by the value or its words (a list of
    /// devices has only words). None for a part added since, which has no reference.
    fn edited(&self, values: &[(u32, f64)], texts: &Texts) -> HashSet<u32> {
        let Some(part) = self.saved["parts"].as_array().and_then(|p| p.iter().find(|p| p["id"].as_u64() == Some(self.id))) else { return HashSet::new() };
        // The same page over the saved part: the graph as it is, but for what was on.
        let mut was = Screen { part: part.clone(), ..self.clone() };
        was.graph["wires"] = self.saved["wires"].clone();
        for n in was.graph["nodes"].as_array_mut().into_iter().flatten() {
            n["enabled"] = json!(!self.saved["disabled"].as_array().is_some_and(|d| d.contains(&n["id"])));
        }
        if was.zone().2 != self.zone().2 {
            was.octave = None; // the octave last shown is this transpose's, not the saved one's
        }
        let (_, was_values, was_texts) = was.settings();
        let words = |texts: &Texts, (id, v): (u32, f64)| texts.get(&(id, v.to_bits())).cloned();
        values.iter().zip(was_values).filter(|(now, was)| now.1 != was.1 || words(texts, **now) != words(&was_texts, *was)).map(|(now, _)| now.0).collect()
    }

    fn settings(&self) -> (Value, Vec<(u32, f64)>, Texts) {
        let mut list = Vec::new();
        let mut values = Vec::new();
        let mut texts = HashMap::new();
        // A stepped parameter's words are its values' from the minimum; a continuous one's, its value's.
        let mut put = |p: Value, value: f64, words: Vec<String>| {
            let id = p["id"].as_u64().unwrap_or(0) as u32;
            let min = p["minimum"].as_f64().unwrap_or(0.);
            let stepped = p["stepped"] == true;
            for (k, w) in words.into_iter().enumerate() {
                texts.insert((id, if stepped { min + k as f64 } else { value }.to_bits()), w);
            }
            list.push(p);
            values.push((id, value));
        };
        let flag = |key: &str| self.part[key].as_bool().unwrap_or(false);
        let on_off = || vec!["Off".to_string(), "On".to_string()];
        let notes = self.part["input"]["kind"] == "notes";
        let not_bus = self.part["input"]["kind"] != "bus";
        // The name as the title bar says it, "Part 2 · Jazz Organ": a press renames it.
        let parts = self.graph["parts"].as_array().map(Vec::as_slice).unwrap_or_default();
        let number = parts.iter().position(|p| p["id"].as_u64() == Some(self.id)).map_or(String::new(), |i| format!("Part {} · ", i + 1));
        let name = format!("{number}{}", self.part["name"].as_str().unwrap_or_default());
        put(param(NAME, "Name", 0., 1., true), 0., vec![name.clone(), name]);
        put(json!({"id": POWER, "name": "Power", "module": "Part", "minimum": 0, "maximum": 1, "defaultValue": 1, "stepped": true}), self.plugin_on() as u8 as f64, on_off());
        put(param(MUTE, "Mute", 0., 1., true), flag("mute") as u8 as f64, on_off());
        put(param(SOLO, "Solo", 0., 1., true), flag("solo") as u8 as f64, on_off());
        put(read_only(SOUND, "Sound"), 0., vec![self.sound_name()]);
        for (id, name) in [(LOAD_SOUND, "Load sound…"), (SAVE_SOUND, "Save as sound…"), (EFFECTS, "Insert effects…"), (SCREEN_KEYS, "Play on the screen keys…")] {
            put(param(id, name, 0., 1., true), 0., vec![name.into(), name.into()]);
        }
        // Remove part waits for a second press: lit, and saying so, in between.
        let remove = if self.removing { "Remove part? Press again" } else { "Remove part…" };
        put(param(REMOVE, "Remove part", 0., 1., true), self.removing as u8 as f64, vec![remove.into(), remove.into()]);
        let level = self.part["level"].as_f64().unwrap_or(1.);
        put(json!({"id": LEVEL, "name": "Level", "module": "Part", "minimum": 0, "maximum": 1, "defaultValue": 1, "stepped": false}), fraction(level, 1.) as f64, vec![super::db(level)]);
        let pan = self.part["pan"].as_f64().unwrap_or(0.);
        put(param(PAN, "Pan", -1., 1., false), pan, vec![pan_text(pan)]);
        let (low, high, transpose) = self.zone();
        let (low_velocity, high_velocity) = self.velocities();
        let ranged_at = |field: &str, id: u32, name: &str, min: i64, index: u32| json!({"id": id, "name": name, "module": "Part", "field": field, "index": index, "minimum": min, "maximum": 127, "defaultValue": if id.is_multiple_of(2) { min } else { 127 }, "stepped": true});
        let ranged = |field: &str, id: u32, name: &str, min: i64| ranged_at(field, id, name, min, 1);
        put(ranged("keyLow", KEY_LOW, "Lowest key", 0), low as f64, (0..128).map(note_name).collect());
        put(ranged("keyHigh", KEY_HIGH, "Highest key", 0), high as f64, (0..128).map(note_name).collect());
        // A velocity of 0 is no note: the lowest a zone takes reads as 1.
        put(ranged("velocityLow", VELOCITY_LOW, "Lowest velocity", 1), low_velocity.max(1) as f64, (1..128).map(|v| v.to_string()).collect());
        put(ranged("velocityHigh", VELOCITY_HIGH, "Highest velocity", 1), high_velocity.max(1) as f64, (1..128).map(|v| v.to_string()).collect());
        // A lane for each zone, named by its number and its instrument: "1 Piano".
        let zones = self.zones();
        for n in 1..=ZONES {
            let zone = zones.get(n as usize - 1);
            let at = ZONE_BASE + ZONE * n;
            let name = zone.map_or_else(|| format!("Zone {n}"), |z| format!("{n} {}", z.name));
            let (keys, velocities) = zone.map_or(((0, 127), (0, 127)), |z| (z.keys, z.velocities));
            put(ranged_at("keyLow", at, &name, 0, n + 1), keys.0 as f64, (0..128).map(note_name).collect());
            put(ranged_at("keyHigh", at + 1, &format!("{name}, highest key"), 0, n + 1), keys.1 as f64, (0..128).map(note_name).collect());
            put(ranged_at("velocityLow", at + 2, &format!("{n} Velocity"), 1, n + 1), velocities.0.max(1) as f64, (1..128).map(|v| v.to_string()).collect());
            put(ranged_at("velocityHigh", at + 3, &format!("{n} Highest velocity"), 1, n + 1), velocities.1.max(1) as f64, (1..128).map(|v| v.to_string()).collect());
            put(read_only(at + 4, &format!("Zone {n} shown")), zone.is_some() as u8 as f64, vec![]);
        }
        let (octave, semitones) = self.octave_split(transpose);
        put(param(TRANSPOSE, "Transpose", -11., 11., true), semitones as f64, (-11..=11).map(signed).collect());
        put(param(OCTAVE, "Octave", -2., 2., true), octave as f64, (-2..=2).map(signed).collect());
        let mut menu = |id: u32, name: &str, m: Menu, summary: String| {
            let rules = self.rules(m);
            let mut words = vec![summary];
            words.extend(self.options(m).into_iter().map(|(label, o)| {
                let ticked = match &o {
                    None => rules.is_empty(),
                    Some(r) => rules.contains(r),
                };
                format!("{}{label}", if ticked { "✓ " } else { "" })
            }));
            put(param(id, name, 0., words.len() as f64 - 1., true), 0., words);
        };
        menu(DEVICES, "Plays from", Menu::Devices, devices_name(&self.part["input"]["devices"]));
        menu(MIDI_OUT, "MIDI out", Menu::MidiOut, self.midi_out_name());
        put(param(KEY_INPUT, "Key input", 0., 1., true), self.input_on() as u8 as f64, on_off());
        for (k, (_, name)) in CLASSES.iter().enumerate() {
            let at = self.receive(k);
            if k < 3 {
                put(param(RECEIVES + k as u32, name, 0., 2., true), at as f64, PEDAL_WORDS.map(String::from).to_vec());
            } else {
                // On takes the class from every device (or, as the file may say, from its own devices); Off from none.
                let on = if RECEIVE[at] == "own" { PEDAL_WORDS[2] } else { "On" };
                put(param(RECEIVES + k as u32, name, 0., 1., true), (RECEIVE[at] != "none") as u8 as f64, vec!["Off".into(), on.into()]);
            }
        }
        let (curves, now) = self.curves();
        put(param(CURVE, "Velocity curve", 0., curves.len() as f64 - 1., true), now as f64, curves.iter().map(|c| curve_text(*c)).collect());
        for (id, item) in [(CHANNEL, Item::Channel), (OUTPUT, Item::Output), (MIDI_CHANNEL, Item::MidiChannel), (MAX_NOTES, Item::MaxNotes), (RESERVE, Item::Reserve), (PRIORITY, Item::Priority), (KEY, Item::Key), (SCALE, Item::Scale)] {
            let (choices, now) = self.choices(item).unwrap_or_default();
            let at = choices.iter().position(|c| *c == now).unwrap_or(0);
            let name = match item {
                Item::Channel => "Channel",
                Item::Output => "Plays to",
                Item::MidiChannel => "Out channel",
                Item::MaxNotes => "Notes at once",
                Item::Reserve => "Reserved notes",
                Item::Priority => "Priority",
                Item::Key => "Key",
                _ => "Scale",
            };
            put(param(id, name, 0., choices.len().max(1) as f64 - 1., true), at as f64, choices.iter().map(|c| self.choice_text(item, *c)).collect());
        }
        let buses = self.buses();
        for n in 1..=SENDS {
            let bus = buses.get(n as usize - 1);
            let level = bus.map_or(0., |b| self.send_level_of(b.0));
            let name = bus.map_or_else(|| format!("Send {n}"), |b| format!("Send to {}", b.1));
            put(param(SEND + n, &name, 0., 1., false), fraction(level, 1.) as f64, vec![super::db(level)]);
            put(read_only(SEND_SHOWN + n, &format!("Send {n} shown")), bus.is_some() as u8 as f64, vec![]);
        }
        for (id, name, on) in [(TAKES_NOTES, "Takes notes", notes), (NOT_BUS, "Not a bus", not_bus), (HAS_INPUT, "Has key input", !self.input_wires().is_empty()), (OWN_KEY, "Own key", self.part["key"].is_object()), (HAS_INSTRUMENT, "Has an instrument", self.instrument().is_some()), (OWN_RANGE, "Own range", notes && (zones.is_empty() || self.limited)), (KEYS_OFFERED, "Screen keys offered", self.keys && not_bus)] {
            put(read_only(id, name), on as u8 as f64, vec![]);
        }
        (json!({"parameters": list}), values, texts)
    }

    /// Values the page set: each applied to the part with the request it takes. What it
    /// leads to (the keyboard for a name, the sound chooser, the part removed) is the last thing that is not Stay.
    pub fn page_set(&mut self, values: &[(u32, f64)]) -> Outcome {
        let mut outcome = Outcome::Stay;
        for &(id, value) in values {
            let to = value.round() as i64;
            let o = match id {
                // An action's press; Remove part's second press removes it, whichever value it sets.
                NAME if to == 1 => self.press(Item::Name),
                LOAD_SOUND | SAVE_SOUND if to == 1 => Outcome::Sound, // the sound chooser, where saving is (sounds.rs)
                EFFECTS if to == 1 => Outcome::Chain,                 // the chain screen: splits, presets, removing a plugin
                SCREEN_KEYS if to == 1 => self.press(Item::Keyboard),
                REMOVE => self.press(Item::Remove),
                POWER if (to == 1) != self.plugin_on() => self.press(Item::PluginOn),
                MUTE if (to == 1) != self.part["mute"].as_bool().unwrap_or(false) => self.press(Item::Mute),
                SOLO if (to == 1) != self.part["solo"].as_bool().unwrap_or(false) => self.press(Item::Solo),
                KEY_INPUT if (to == 1) != self.input_on() => self.press(Item::InputOn),
                LEVEL => {
                    let level = level_at(value as f32, 1.);
                    if self.part["level"].as_f64() != Some(level) {
                        self.part["level"] = json!(level);
                        self.send_level();
                    }
                    Outcome::Stay
                }
                PAN => {
                    let pan = (value.clamp(-1., 1.) * 100.).round() / 100.;
                    if self.part["pan"].as_f64() != Some(pan) {
                        self.part["pan"] = json!(pan);
                        let params = json!({"part": self.id, "pan": pan});
                        self.edit("parts.pan", params);
                    }
                    Outcome::Stay
                }
                KEY_LOW | KEY_HIGH | TRANSPOSE | OCTAVE => {
                    let (low, high, transpose) = self.zone();
                    let (octave, semitones) = self.octave_split(transpose);
                    let key = to.clamp(0, 127);
                    // The low end pushes the high one up; the high end stops at the low one.
                    let (l, h, t) = match id {
                        KEY_LOW => (key, high.max(key), transpose),
                        KEY_HIGH => (low, key.max(low), transpose),
                        TRANSPOSE => {
                            self.octave = Some(octave); // the octave shown stays as it is
                            (low, high, octave * 12 + to.clamp(-11, 11))
                        }
                        _ => {
                            self.octave = Some(to.clamp(-2, 2));
                            (low, high, to.clamp(-2, 2) * 12 + semitones)
                        }
                    };
                    let t = t.clamp(-super::TRANSPOSE, super::TRANSPOSE);
                    if (l, h, t) != (low, high, transpose) {
                        self.set_zone(l, h, t);
                        self.send_input();
                    }
                    Outcome::Stay
                }
                VELOCITY_LOW | VELOCITY_HIGH => {
                    let (low, high) = self.velocities();
                    let to = to.clamp(1, 127);
                    let (l, h) = if id == VELOCITY_LOW { (to, high.max(to)) } else { (low, to.max(low)) };
                    // 1, the least the page shows, is a zone's 0: every velocity.
                    let l = if l <= 1 { 0 } else { l };
                    if (l, h) != (low, high) {
                        self.set_velocities(l, h);
                        self.send_input();
                    }
                    Outcome::Stay
                }
                id if (ZONE_BASE + ZONE..ZONE_BASE + ZONE * (ZONES + 1)).contains(&id) => {
                    self.set_zone_end((id - ZONE_BASE) / ZONE, (id - ZONE_BASE) % ZONE, to);
                    Outcome::Stay
                }
                CURVE => {
                    let (curves, now) = self.curves();
                    if let Some(&c) = curves.get(to.max(0) as usize).filter(|_| to as usize != now) {
                        // A whole curve as a whole number, as graph.get words the default (1), so the zone can be left out.
                        let c = if c.fract() == 0. { json!(c as i64) } else { json!(c) };
                        self.edit_zone(|z| z["curve"] = c);
                        self.send_input();
                    }
                    Outcome::Stay
                }
                DEVICES | MIDI_OUT if to >= 1 => {
                    let menu = if id == DEVICES { Menu::Devices } else { Menu::MidiOut };
                    if let Some((_, o)) = self.options(menu).into_iter().nth(to as usize - 1) {
                        self.toggle(menu, o);
                    }
                    Outcome::Stay
                }
                id if (RECEIVES..RECEIVES + 3).contains(&id) => {
                    self.set_receive((id - RECEIVES) as usize, to.clamp(0, 2) as usize);
                    Outcome::Stay
                }
                id if (RECEIVES + 3..RECEIVES + CLASSES.len() as u32).contains(&id) => {
                    // Off is none; On every device, unless it was on already (its own devices' is kept).
                    let class = (id - RECEIVES) as usize;
                    let on = RECEIVE[self.receive(class)] != "none";
                    if (to == 1) != on {
                        self.set_receive(class, if to == 1 { 0 } else { 1 });
                    }
                    Outcome::Stay
                }
                id if id > SEND && id <= SEND + SENDS => {
                    if let Some((bus, _)) = self.buses().get((id - SEND) as usize - 1).cloned() {
                        let was = self.send_level_of(bus);
                        let level = level_at(value as f32, 1.);
                        if level != was {
                            self.set_send(bus, level);
                        }
                    }
                    Outcome::Stay
                }
                id => {
                    if let (Some(item), Some((choices, now))) = (choice_item(id), choice_item(id).and_then(|i| self.choices(i))) {
                        let at = choices.iter().position(|c| *c == now).unwrap_or(0) as i64;
                        if to != at {
                            self.dial_choice(item, to - at);
                        }
                    }
                    Outcome::Stay
                }
            };
            if o != Outcome::Stay {
                outcome = o;
            }
        }
        // Remove part waits for a second press of it; anything else lets it go.
        if !values.iter().any(|&(id, _)| id == REMOVE) {
            self.removing = false;
        }
        outcome
    }

    pub fn said(&self) -> &str {
        &self.said
    }

    /// A transpose as the Octave and Transpose steppers show it: the octave shown when one of them was last pressed and the
    /// semitones left while they are within an octave of it, else octaves and semitones toward zero.
    fn octave_split(&self, t: i64) -> (i64, i64) {
        match self.octave {
            Some(o) if (t - 12 * o).abs() <= 11 => (o, t - 12 * o),
            _ => split_transpose(t),
        }
    }

    /// The part's zones (edit::zone_split), none while it has only one: each one's name, and its keys as they are played.
    fn zones(&self) -> Vec<Zone> {
        let Some(split) = crate::edit::zone_split(&self.graph, &self.part).filter(|_| self.part["input"]["kind"] == "notes") else { return vec![] };
        let lanes = split["lanes"].as_array().map(Vec::as_slice).unwrap_or_default();
        if lanes.len() < 2 {
            return vec![];
        }
        let transpose = self.zone().2;
        lanes
            .iter()
            .map(|l| {
                let zone = &l["zones"][0];
                let key = |i: usize, or: i64| played(zone["keys"][i].as_i64().unwrap_or(or), transpose);
                let velocity = |i: usize, or: f64| (zone["velocities"][i].as_f64().unwrap_or(or) * 127.).round() as i64;
                Zone { name: crate::edit::lane_name(&self.graph, &self.part, l), keys: (key(0, 0), key(1, 127)), velocities: (velocity(0, 0.), velocity(1, 1.)) }
            })
            .collect()
    }

    /// One end of zone `n` set (0 lowest key, 1 highest, 2 lowest velocity, 3 highest) as the part's own range's is: the low
    /// end pushes the high one up, the high end stops at the low one. `parts.lane` takes the lane whole.
    fn set_zone_end(&mut self, n: u32, end: u32, to: i64) {
        let Some(zone) = self.zones().into_iter().nth(n as usize - 1) else { return };
        let keys = end < 2;
        let (low, high) = if keys { zone.keys } else { (zone.velocities.0.max(1), zone.velocities.1.max(1)) };
        let to = to.clamp(if keys { 0 } else { 1 }, 127);
        let now = if end.is_multiple_of(2) { (to, high.max(to)) } else { (low, to.max(low)) };
        if now == (low, high) {
            return;
        }
        let transpose = self.zone().2;
        let Some(split) = crate::edit::zone_split(&self.graph, &self.part).and_then(|s| s["id"].as_u64()) else { return };
        let index = n as usize - 1;
        let Some(lane) = self.part["splits"].as_array_mut().and_then(|s| s.iter_mut().find(|s| s["id"].as_u64() == Some(split))).and_then(|s| s["lanes"].get_mut(index)) else { return };
        let list = lane["zones"].as_array().cloned().unwrap_or_default();
        lane["zones"] = Value::Array(super::edit_zones(list, |z| {
            // Only an end that moved is written: the other may be past what the keyboard plays through the transpose.
            let (field, moved) = if keys { ("keys", [low != now.0, high != now.1]) } else { ("velocities", [low != now.0, high != now.1]) };
            for (i, to) in [now.0, now.1].into_iter().enumerate().filter(|(i, _)| moved[*i]) {
                z[field][i] = if keys {
                    json!(sounding(to, transpose))
                } else if to <= 1 {
                    json!(0) // 1, the least the page shows, is every velocity
                } else if to == 127 {
                    json!(1)
                } else {
                    json!(to as f64 / 127.)
                };
            }
        }));
        let params = crate::chain::lane_params(self.id, split, index, lane);
        self.edit("parts.lane", params);
    }

    /// The curves offered, the zone's own among them when it is none of `CURVES`, and the place of the zone's.
    fn curves(&self) -> (Vec<f64>, usize) {
        let now = self.part["input"]["zones"][0]["curve"].as_f64().unwrap_or(1.);
        let mut curves = CURVES.to_vec();
        if !curves.contains(&now) {
            curves.push(now);
            curves.sort_by(f64::total_cmp);
        }
        let at = curves.iter().position(|c| *c == now).unwrap_or(0);
        (curves, at)
    }

    /// A class's receive (`CLASSES`): its place in `RECEIVE`, every device's when the part names none.
    fn receive(&self, class: usize) -> usize {
        RECEIVE.iter().position(|r| self.part["input"]["receive"][CLASSES[class].0] == *r).unwrap_or(0)
    }

    fn set_receive(&mut self, class: usize, to: usize) {
        if to == self.receive(class) {
            return;
        }
        if !self.part["input"]["receive"].is_object() {
            self.part["input"]["receive"] = json!({});
        }
        let receive = &mut self.part["input"]["receive"];
        if to == 0 {
            receive.as_object_mut().map(|r| r.remove(CLASSES[class].0));
        } else {
            receive[CLASSES[class].0] = json!(RECEIVE[to]);
        }
        self.send_input();
    }
}

/// A zone as the page shows it: its instrument's name, and its lowest and highest key and velocity.
struct Zone {
    name: String,
    keys: (i64, i64),
    velocities: (i64, i64),
}

/// The key played that reaches a zone as `key`: a zone sees the keys after the part's transpose. Its ends at the keyboard's
/// own stay there.
pub(crate) fn played(key: i64, transpose: i64) -> i64 {
    if key == 0 || key == 127 { key } else { (key - transpose).clamp(0, 127) }
}

/// The key a zone sees when `key` is played.
pub(crate) fn sounding(key: i64, transpose: i64) -> i64 {
    if key == 0 || key == 127 { key } else { (key + transpose).clamp(0, 127) }
}

/// A transpose in semitones as octaves and the semitones left, each toward zero: +13 is +1 and +1, −13 is −1 and −1.
fn split_transpose(t: i64) -> (i64, i64) {
    (t / 12, t % 12)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transpose_splits_into_octaves_and_semitones_toward_zero() {
        assert_eq!(split_transpose(0), (0, 0));
        assert_eq!(split_transpose(13), (1, 1));
        assert_eq!(split_transpose(-13), (-1, -1));
        assert_eq!(split_transpose(24), (2, 0));
        assert_eq!(split_transpose(-5), (0, -5));
    }
}

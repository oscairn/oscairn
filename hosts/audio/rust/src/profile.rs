// SPDX-License-Identifier: AGPL-3.0-or-later
//! Controller profile data and the matching rules in `hosts/common/Profile.cpp`.

use crate::json::{self, Value};
use std::path::Path;

pub const MAX_PROFILE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub controls: Vec<Control>,
    pub midi: Midi,
}
impl Profile {
    pub fn controller(&self) -> bool {
        !self.midi.ports.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Midi {
    pub ports: Vec<Port>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Port {
    pub name: String,
    pub index: i32,
    pub protocol: String,
    pub ignore: bool,
    pub display: bool,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Control {
    pub kind: String,
    pub count: i32,
    pub role: String,
    pub rows: Vec<Row>,
    pub paging: String,
    pub modes: Vec<String>,
    pub functions: Vec<String>,
    pub follows: Vec<String>,
    pub rest: Vec<f64>,
    pub target: String,
    pub midi: ControlMidi,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub bank: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlMidi {
    pub port: i32,
    pub channel: i32,
    pub channels: Vec<i32>,
    pub cc: Vec<i32>,
    pub notes: Vec<i32>,
    pub pitch_bend: bool,
    pub pressure: bool,
    pub encodings: Vec<String>,
    pub steps: Vec<[i32; 2]>,
    pub button: String,
    pub feedback: bool,
}
impl ControlMidi {
    pub fn channel_of(&self, control: usize) -> i32 {
        self.channels.get(control).copied().unwrap_or(self.channel)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    Notes,
    Screen,
    #[default]
    Assign,
    Fixed,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BankKind {
    #[default]
    Assign,
    Filter,
    AmpEG,
    EQ,
    Levels,
    Effects,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Absolute,
    TwosComplement,
    BinaryOffset,
    SignMagnitude,
    Steps,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MidiMessage {
    #[default]
    CC,
    Note,
    PitchBend,
    Pressure,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ControlGroup {
    pub role: Role,
    pub kind: String,
    pub count: u32,
    pub rows: Vec<GroupRow>,
    pub modes: Vec<String>,
    pub scenes: bool,
    pub paged: bool,
    pub switches: bool,
    pub panic: bool,
    pub jump: bool,
    pub functions: Vec<String>,
    pub follows: Vec<String>,
    pub rest: Vec<f64>,
    pub midi: GroupMidi,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupRow {
    pub name: String,
    pub bank: BankKind,
}
#[derive(Clone, Debug, PartialEq)]
pub struct GroupMidi {
    pub device: String,
    pub port: u32,
    pub channel: u32,
    pub channels: Vec<u32>,
    pub message: MidiMessage,
    pub numbers: Vec<u8>,
    pub encodings: Vec<Encoding>,
    pub steps: Vec<[u8; 2]>,
    pub latch: bool,
    pub feedback: bool,
}
impl Default for GroupMidi {
    fn default() -> Self {
        Self {
            device: String::new(),
            port: 1,
            channel: 1,
            channels: Vec::new(),
            message: MidiMessage::CC,
            numbers: Vec::new(),
            encodings: Vec::new(),
            steps: Vec::new(),
            latch: false,
            feedback: false,
        }
    }
}

pub fn present<'a>(object: &'a Value, key: &str) -> Option<&'a Value> {
    object.get(key).filter(|value| !matches!(value, Value::Null))
}
fn object<'a>(value: &'a Value, what: &str) -> Result<&'a [(String, Value)], String> {
    value.as_object().ok_or_else(|| format!("profile: {what} must be an object"))
}
pub fn fields(value: &Value, allowed: &[&str], what: &str) -> Result<(), String> {
    for (name, _) in object(value, what)? {
        if !allowed.contains(&name.as_str()) {
            return Err(format!("profile: unknown field {name} in {what}"));
        }
    }
    Ok(())
}
pub fn characters(text: &str) -> usize {
    text.chars().count()
}
pub fn text(object: &Value, key: &str, required: bool) -> Result<String, String> {
    let Some(value) = present(object, key) else {
        if required {
            return Err(format!("profile: {key} must be a short string"));
        }
        return Ok(String::new());
    };
    let text = value.as_str().ok_or_else(|| format!("profile: {key} must be a short string"))?;
    if characters(text) > 256 || text.contains('\0') {
        return Err(format!("profile: {key} must be a short string"));
    }
    Ok(text.to_string())
}
pub fn count(object: &Value, key: &str, high: i32) -> Result<i32, String> {
    let Some(value) = present(object, key) else {
        return Ok(0);
    };
    let number = value.as_i64().ok_or_else(|| format!("profile: {key} must be a whole number from 0 to {high}"))?;
    if number < 0 || number > i64::from(high) {
        return Err(format!("profile: {key} must be a whole number from 0 to {high}"));
    }
    Ok(number as i32)
}
pub fn flag(object: &Value, key: &str) -> Result<bool, String> {
    let Some(value) = present(object, key) else {
        return Ok(false);
    };
    value.as_bool().ok_or_else(|| format!("profile: {key} must be true or false"))
}
pub fn names(object: &Value, key: &str) -> Result<Vec<String>, String> {
    let Some(value) = present(object, key) else {
        return Ok(Vec::new());
    };
    let items = value.as_array().ok_or_else(|| format!("profile: {key} must be a list"))?;
    if items.len() > 64 {
        return Err(format!("profile: {key} must be a list"));
    }
    let mut out = Vec::new();
    for item in items {
        let name = item.as_str().filter(|name| !name.is_empty() && characters(name) <= 128).ok_or_else(|| format!("profile: {key} holds names"))?;
        out.push(name.to_string());
    }
    Ok(out)
}
pub fn numbers(object: &Value, key: &str, high: i32) -> Result<Vec<i32>, String> {
    let Some(value) = present(object, key) else {
        return Ok(Vec::new());
    };
    let items = value.as_array().ok_or_else(|| format!("profile: {key} must be a list"))?;
    if items.len() > 1024 {
        return Err(format!("profile: {key} must be a list"));
    }
    let mut out = Vec::new();
    for item in items {
        let number = item
            .as_i64()
            .filter(|number| *number >= 0 && *number <= i64::from(high))
            .ok_or_else(|| format!("profile: {key} holds numbers from 0 to {high}"))?;
        out.push(number as i32);
    }
    Ok(out)
}

/// The profiles that come with the app, by id (`builtInProfiles`).
pub const BUILT_INS: &[(&str, &str)] = &[
    ("qemu-aarch64", include_str!("../../../common/profiles/qemu-aarch64.json")),
    ("kick", include_str!("../../../common/profiles/kick.json")),
    ("imx8mm-evk", include_str!("../../../common/profiles/imx8mm-evk.json")),
    ("fantom-07", include_str!("../../../common/profiles/fantom-07.json")),
    ("modx-m", include_str!("../../../common/profiles/modx-m.json")),
    ("ignite", include_str!("../../../common/profiles/ignite.json")),
    ("smk37-elite", include_str!("../../../common/profiles/smk37-elite.json")),
    ("modx-m-usb", include_str!("../../../common/profiles/modx-m-usb.json")),
    ("android", include_str!("../../../common/profiles/android.json")),
    ("ios", include_str!("../../../common/profiles/ios.json")),
    ("ipad", include_str!("../../../common/profiles/ipad.json")),
];

pub fn read_profile(name_or_file: &str) -> Result<Profile, String> {
    if name_or_file == "desktop" {
        return Ok(Profile { id: "desktop".into(), name: "This computer".into(), ..Profile::default() });
    }
    if let Some((_, json)) = BUILT_INS.iter().find(|(id, _)| *id == name_or_file) {
        return parse_profile(json);
    }
    let path = Path::new(name_or_file);
    let metadata = std::fs::metadata(path).map_err(|_| format!("profile: no profile named {name_or_file} and no such file"))?;
    if !metadata.is_file() || metadata.len() > MAX_PROFILE_BYTES as u64 {
        return Err("profile: larger than 64 KiB".into());
    }
    let bytes = std::fs::read(path).map_err(|error| format!("profile: {error}"))?;
    if bytes.len() > MAX_PROFILE_BYTES {
        return Err("profile: larger than 64 KiB".into());
    }
    let text = String::from_utf8(bytes).map_err(|_| "profile: not valid JSON".to_string())?;
    parse_profile(&text)
}

pub fn controller_profiles(files: &[String]) -> Result<Vec<Profile>, String> {
    let mut out = Vec::new();
    for (_, source) in BUILT_INS {
        let profile = parse_profile(source)?;
        if profile.controller() {
            out.push(profile);
        }
    }
    for file in files {
        let profile = read_profile(file)?;
        if !profile.controller() {
            return Err(format!("profile: {} is not a controller's profile (it names no ports)", profile.id));
        }
        out.retain(|other| other.id != profile.id);
        out.push(profile);
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

/// A controller's profile; of a device's, its id and name only (`hosts/common/rust` reads the rest).
pub fn parse_profile(source: &str) -> Result<Profile, String> {
    let (root, mut profile) = parse_header(source)?;
    if is_controller(&root) {
        parse_controller(&root, &mut profile)?;
    }
    Ok(profile)
}

/// Whether a profile is a controller's: it names ports.
pub fn is_controller(root: &Value) -> bool {
    root.get("midi").is_some_and(|midi| midi.has("ports"))
}

/// What every profile starts with: valid JSON, known fields, format, version, id and name.
pub fn parse_header(source: &str) -> Result<(Value, Profile), String> {
    if source.len() > MAX_PROFILE_BYTES {
        return Err("profile: larger than 64 KiB".into());
    }
    let root = json::parse(source).ok_or_else(|| "profile: not valid JSON".to_string())?;
    fields(
        &root,
        &[
            "format",
            "version",
            "id",
            "name",
            "platform",
            "compute",
            "audio",
            "controls",
            "screens",
            "midi",
            "cv",
            "network",
            "power",
            "panel",
            "keyboard",
            "inputKeys",
            "hardware",
            "reliability",
            "apps",
            "alwaysAvailable",
            "repositories",
            "onScreenKeyboard",
            "screenKnobs",
            "clock",
            "estimated",
            "rolandNextBoot",
            "install",
        ],
        "the profile",
    )?;
    if text(&root, "format", true)? != "oscairn.profile" {
        return Err("profile: format must be oscairn.profile".into());
    }
    if present(&root, "version").and_then(Value::as_i64) != Some(2) {
        return Err("profile: version must be 2".into());
    }
    let id = text(&root, "id", true)?;
    let name = text(&root, "name", true)?;
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.') {
        return Err("profile: id holds letters, digits, dots and hyphens".into());
    }
    if is_controller(&root) {
        for key in [
            "platform",
            "compute",
            "audio",
            "screens",
            "cv",
            "network",
            "power",
            "panel",
            "keyboard",
            "inputKeys",
            "hardware",
            "reliability",
            "apps",
            "alwaysAvailable",
            "repositories",
            "onScreenKeyboard",
            "screenKnobs",
            "clock",
            "install",
        ] {
            if root.has(key) {
                return Err(format!("profile: a controller's profile has no {key}"));
            }
        }
    }
    Ok((root, Profile { id, name, ..Profile::default() }))
}
pub fn parse_controller(root: &Value, profile: &mut Profile) -> Result<(), String> {
    let midi = root.get("midi").ok_or_else(|| "profile: midi must be an object".to_string())?;
    fields(midi, &["ports"], "a controller's midi")?;
    let ports = present(midi, "ports").ok_or_else(|| "profile: ports must be a list of 1 to 16".to_string())?;
    let ports = ports.as_array().ok_or_else(|| "profile: ports must be a list of 1 to 16".to_string())?;
    if ports.is_empty() || ports.len() > 16 {
        return Err("profile: ports must be a list of 1 to 16".into());
    }
    for value in ports {
        fields(value, &["name", "index", "protocol", "ignore", "display"], "a port")?;
        let port = Port {
            name: text(value, "name", true)?,
            index: if value.has("index") { count(value, "index", 64)? } else { 1 },
            protocol: if value.has("protocol") { text(value, "protocol", true)? } else { "midi".into() },
            ignore: flag(value, "ignore")?,
            display: flag(value, "display")?,
        };
        if port.name.is_empty() || port.index < 1 {
            return Err("profile: a port has a name and an index from 1".into());
        }
        if port.protocol != "midi" && port.protocol != "mackie" {
            return Err("profile: a port's protocol is midi or mackie".into());
        }
        if port.ignore && value.has("protocol") {
            return Err("profile: an ignored port has no protocol".into());
        }
        if port.display && port.protocol != "mackie" {
            return Err("profile: only a Mackie port has a display".into());
        }
        profile.midi.ports.push(port);
    }
    if let Some(controls) = present(root, "controls") {
        let controls = controls.as_array().ok_or_else(|| "profile: controls must be a list".to_string())?;
        if controls.len() > 64 {
            return Err("profile: controls must be a list".into());
        }
        for value in controls {
            profile.controls.push(parse_control(value)?);
        }
    }
    let mut messages = std::collections::BTreeSet::new();
    for control in &profile.controls {
        if control.midi.channel == 0 {
            continue;
        }
        let port = usize::try_from(control.midi.port - 1).ok().and_then(|index| profile.midi.ports.get(index));
        if port.is_none_or(|port| port.protocol != "midi" || port.ignore) {
            return Err("profile: a control's port is one of the controller's midi ports, not an ignored one".into());
        }
        let count = control.count as usize;
        let mut add = |kind: i32, number: i32, index: usize| -> Result<(), String> {
            let channel = control.midi.channel_of(index % count);
            if !messages.insert((control.midi.port, channel, kind, number)) {
                return Err("profile: two controls send the same message".into());
            }
            Ok(())
        };
        for (index, number) in control.midi.cc.iter().copied().enumerate() {
            add(0, number, index)?;
        }
        if control.role != "notes" {
            for (index, number) in control.midi.notes.iter().copied().enumerate() {
                add(1, number, index)?;
            }
        }
        if control.midi.pitch_bend {
            add(2, 0, 0)?;
        }
    }
    Ok(())
}

pub fn parse_control(value: &Value) -> Result<Control, String> {
    fields(value, &["kind", "count", "sensing", "role", "rows", "paging", "modes", "functions", "follows", "rest", "target", "midi"], "a control")?;
    let mut control = Control { kind: text(value, "kind", true)?, count: count(value, "count", 1024)?, role: text(value, "role", true)?, ..Control::default() };
    text(value, "sensing", false)?; // checked only: a note for whoever reads the file
    const KINDS: &[&str] = &[
        "keys",
        "pads",
        "encoders",
        "knobs",
        "faders",
        "buttons",
        "pedal",
        "footswitches",
        "expression",
        "jog",
        "touchstrip",
        "wheels",
        "aftertouch",
        "breath",
        "lever",
        "joystick",
        "ribbon",
    ];
    if !KINDS.contains(&control.kind.as_str()) {
        return Err(format!("profile: unknown control kind {}", control.kind));
    }
    if control.count <= 0 {
        return Err("profile: a control's count is at least 1".into());
    }
    if !["notes", "screen", "assign", "fixed"].contains(&control.role.as_str()) {
        return Err("profile: a control's role is notes, screen, assign or fixed".into());
    }
    if (control.role == "notes") != (control.kind == "keys" || control.kind == "pads") {
        return Err("profile: keys and pads, and only they, play notes".into());
    }
    if let Some(rows) = present(value, "rows") {
        let rows = rows.as_array().ok_or_else(|| "profile: rows must be a list of 1 to 16".to_string())?;
        if rows.is_empty() || rows.len() > 16 {
            return Err("profile: rows must be a list of 1 to 16".into());
        }
        for row in rows {
            fields(row, &["name", "bank"], "a row")?;
            let row = Row { name: text(row, "name", true)?, bank: text(row, "bank", true)? };
            if !["assign", "filter", "ampEG", "eq", "levels", "effects"].contains(&row.bank.as_str()) {
                return Err("profile: a row's bank is assign, filter, ampEG, eq, levels or effects".into());
            }
            control.rows.push(row);
        }
    }
    control.paging = text(value, "paging", false)?;
    if !control.paging.is_empty() && control.paging != "button" && control.paging != "screen" {
        return Err("profile: paging is button or screen".into());
    }
    control.modes = names(value, "modes")?;
    if control.modes.iter().any(|mode| !["part", "element", "audio"].contains(&mode.as_str())) {
        return Err("profile: a fader mode is part, element or audio".into());
    }
    control.functions = names(value, "functions")?;
    control.follows = names(value, "follows")?;
    if let Some(rest) = present(value, "rest") {
        let rest = rest.as_array().ok_or_else(|| "profile: rest must be a list".to_string())?;
        if rest.len() > 64 {
            return Err("profile: rest must be a list".into());
        }
        for value in rest {
            if matches!(value, Value::Null) {
                control.rest.push(f64::NAN);
            } else {
                let number = value
                    .as_f64()
                    .filter(|number| (0.0..=1.0).contains(number))
                    .ok_or_else(|| "profile: rest holds positions from 0 to 1, or null".to_string())?;
                control.rest.push(number);
            }
        }
    }
    if control.rest.len() > control.count as usize || control.follows.len() > control.count as usize {
        return Err("profile: follows and rest are at most one per control".into());
    }
    if control.follows.iter().any(|follow| !valid_physical_control(follow)) {
        return Err("profile: follows names a control such as wheel:1".into());
    }
    if (!control.follows.is_empty() || !control.rest.is_empty()) && control.role != "assign" {
        return Err("profile: only an assign group follows another control or rests".into());
    }
    control.target = text(value, "target", false)?;
    let knobs = control.kind == "knobs" || control.kind == "encoders";
    let levers = control.kind == "faders" || control.kind == "buttons";
    let assign = control.role == "assign";
    if assign && knobs && (control.rows.is_empty() == control.paging.is_empty()) {
        return Err("profile: an assign group of knobs has rows or paging, not both".into());
    }
    if (!assign || levers) && (!control.rows.is_empty() || !control.paging.is_empty()) {
        return Err("profile: only an assign group of knobs, wheels or pedals has rows or paging".into());
    }
    if !control.rows.is_empty() && !control.paging.is_empty() {
        return Err("profile: a group has rows or paging, not both".into());
    }
    if !control.modes.is_empty() && control.kind != "faders" {
        return Err("profile: only faders have modes".into());
    }
    if control.role == "fixed" {
        if !control.functions.is_empty() && control.functions.len() != control.count as usize {
            return Err("profile: a fixed group's functions are one per control".into());
        }
    } else if !control.functions.is_empty() {
        if !assign || knobs || levers || !control.rows.is_empty() || !control.paging.is_empty() || control.functions.len() != control.count as usize {
            return Err("profile: an assign group has one function per control and no rows or paging".into());
        }
        const STANDARD: &[&str] = &["pitchBend", "modulation", "breath", "foot", "expression", "sustain", "portamento", "sostenuto", "soft", "aftertouch"];
        if control.functions.iter().any(|function| !STANDARD.contains(&function.as_str())) {
            return Err("profile: an assign group's function is a standard controller".into());
        }
    }
    if !control.target.is_empty() {
        let valid = assign
            && ((knobs && control.target == "banks")
                || (control.kind == "faders" && control.target == "partLevels")
                || (control.kind == "buttons" && ["partMutes", "scenes", "switches", "panic"].contains(&control.target.as_str())));
        if !valid {
            return Err("profile: target is not valid for this control".into());
        }
    }
    if let Some(midi) = present(value, "midi") {
        control.midi = parse_control_midi(midi, &control)?;
    }
    Ok(control)
}

fn valid_physical_control(control: &str) -> bool {
    let Some((kind, number)) = control.split_once(':') else {
        return false;
    };
    const KINDS: &[&str] = &["knob", "fader", "button", "wheel", "strip", "jog", "pedal", "footswitch", "aftertouch", "breath", "lever", "joystick", "ribbon"];
    KINDS.contains(&kind) && !number.is_empty() && number.len() <= 3 && !number.starts_with('0') && number.bytes().all(|c| c.is_ascii_digit())
}

fn parse_control_midi(value: &Value, control: &Control) -> Result<ControlMidi, String> {
    fields(value, &["port", "channel", "cc", "notes", "pitchBend", "pressure", "encoding", "button", "feedback"], "a control's midi")?;
    let mut midi = ControlMidi { port: if value.has("port") { count(value, "port", 16)? } else { 1 }, button: "momentary".into(), ..ControlMidi::default() };
    if let Some(channel) = value.get("channel") {
        if let Some(channels) = channel.as_array() {
            midi.channels = numbers(value, "channel", 16)?;
            if midi.channels.len() != control.count as usize || midi.channels.is_empty() {
                return Err("profile: channel is one, or one per control".into());
            }
            midi.channel = midi.channels[0];
            let _ = channels;
        } else {
            midi.channel = count(value, "channel", 16)?;
        }
    }
    if midi.channel < 1 || midi.channels.iter().any(|channel| *channel < 1) {
        return Err("profile: a control's MIDI channel is 1 to 16".into());
    }
    midi.cc = numbers(value, "cc", 127)?;
    midi.notes = numbers(value, "notes", 127)?;
    midi.pitch_bend = flag(value, "pitchBend")?;
    midi.pressure = flag(value, "pressure")?;
    let kinds = usize::from(!midi.cc.is_empty()) + usize::from(!midi.notes.is_empty()) + usize::from(midi.pitch_bend) + usize::from(midi.pressure);
    if kinds != 1 && !(kinds == 0 && control.kind == "keys") {
        return Err("profile: a control's midi has one message kind".into());
    }
    if midi.pressure && (control.kind != "aftertouch" || control.count != 1) {
        return Err("profile: pressure is a group of one aftertouch".into());
    }
    let per_row = control.count as usize * control.rows.len().max(1);
    if !midi.cc.is_empty() && midi.cc.len() != control.count as usize && (control.rows.is_empty() || midi.cc.len() != per_row) {
        return Err("profile: cc has a number per control, or per control per row".into());
    }
    if !midi.notes.is_empty() && midi.notes.len() != control.count as usize {
        return Err("profile: notes has a number per control".into());
    }
    if midi.pitch_bend && (control.kind != "wheels" || control.count != 1) {
        return Err("profile: pitchBend is a group of one wheel".into());
    }
    if let Some(encoding) = present(value, "encoding") {
        if midi.cc.is_empty() {
            return Err("profile: only CCs have an encoding".into());
        }
        if let Some(items) = encoding.as_array() {
            if items.len() > 1024 {
                return Err("profile: encoding must be a list".into());
            }
            for item in items {
                parse_encoding(item, &mut midi)?;
            }
        } else {
            for _ in 0..control.count {
                parse_encoding(encoding, &mut midi)?;
            }
        }
        if midi.encodings.len() != control.count as usize {
            return Err("profile: encoding is one, or one per control".into());
        }
    }
    if value.has("button") {
        midi.button = text(value, "button", true)?;
        if (control.kind != "buttons" && control.kind != "footswitches") || (midi.button != "momentary" && midi.button != "latch") {
            return Err("profile: a button or footswitch is momentary or latch".into());
        }
    }
    midi.feedback = flag(value, "feedback")?;
    if midi.feedback && (midi.cc.is_empty() || midi.encodings.iter().any(|encoding| encoding != "absolute")) {
        return Err("profile: feedback is for controls sending absolute CCs".into());
    }
    Ok(midi)
}

fn parse_encoding(value: &Value, midi: &mut ControlMidi) -> Result<(), String> {
    if let Some(name) = value.as_str() {
        if !["absolute", "twosComplement", "binaryOffset", "signMagnitude"].contains(&name) {
            return Err("profile: unknown encoding".into());
        }
        midi.encodings.push(name.to_string());
        midi.steps.push([0, 0]);
        return Ok(());
    }
    fields(value, &["increment", "decrement"], "an encoding")?;
    if !value.has("increment") || !value.has("decrement") {
        return Err("profile: an encoding's steps have an increment and a decrement".into());
    }
    let up = count(value, "increment", 127)?;
    let down = count(value, "decrement", 127)?;
    if up == down {
        return Err("profile: an encoding's increment and decrement differ".into());
    }
    midi.encodings.push("steps".into());
    midi.steps.push([up, down]);
    Ok(())
}

pub type ProfileChoices = std::collections::BTreeMap<String, Vec<String>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PortMatch {
    pub input: usize,
    pub profile: usize,
    pub port: i32,
}

pub fn control_groups(profile: &Profile) -> Vec<ControlGroup> {
    let mut out = Vec::new();
    for control in &profile.controls {
        let role = match control.role.as_str() {
            "notes" => Role::Notes,
            "screen" => Role::Screen,
            "fixed" => Role::Fixed,
            _ => Role::Assign,
        };
        let mut group = ControlGroup {
            role,
            kind: control.kind.clone(),
            count: control.count as u32,
            modes: control.modes.clone(),
            scenes: control.target == "scenes",
            switches: control.target == "switches",
            panic: control.target == "panic",
            paged: !control.paging.is_empty(),
            functions: if control.role == "fixed" { Vec::new() } else { control.functions.clone() },
            follows: control.follows.clone(),
            rest: control.rest.clone(),
            ..ControlGroup::default()
        };
        for row in &control.rows {
            let bank = match row.bank.as_str() {
                "filter" => BankKind::Filter,
                "ampEG" => BankKind::AmpEG,
                "eq" => BankKind::EQ,
                "levels" => BankKind::Levels,
                "effects" => BankKind::Effects,
                _ => BankKind::Assign,
            };
            group.rows.push(GroupRow { name: row.name.clone(), bank });
        }
        if profile.controller() && control.midi.channel != 0 {
            let midi = &control.midi;
            group.midi.device = profile.id.clone();
            group.midi.port = midi.port as u32;
            group.midi.channel = midi.channel as u32;
            group.midi.channels = midi.channels.iter().map(|channel| *channel as u32).collect();
            group.midi.message = if midi.pitch_bend {
                MidiMessage::PitchBend
            } else if midi.pressure {
                MidiMessage::Pressure
            } else if midi.cc.is_empty() {
                MidiMessage::Note
            } else {
                MidiMessage::CC
            };
            let numbers = if midi.cc.is_empty() { &midi.notes } else { &midi.cc };
            group.midi.numbers = numbers.iter().map(|number| *number as u8).collect();
            for encoding in &midi.encodings {
                group.midi.encodings.push(match encoding.as_str() {
                    "absolute" => Encoding::Absolute,
                    "twosComplement" => Encoding::TwosComplement,
                    "binaryOffset" => Encoding::BinaryOffset,
                    "signMagnitude" => Encoding::SignMagnitude,
                    _ => Encoding::Steps,
                });
            }
            group.midi.steps = midi.steps.iter().map(|steps| [steps[0] as u8, steps[1] as u8]).collect();
            group.midi.latch = midi.button == "latch";
            group.midi.feedback = midi.feedback;
        }
        out.push(group);
    }
    out
}

fn carries(input: &str, port: &Port) -> bool {
    input.to_ascii_lowercase().contains(&port.name.to_ascii_lowercase())
}

fn port_of(profile: &Profile, inputs: &[String], input: usize) -> usize {
    let Some(name) = inputs.get(input) else {
        return profile.midi.ports.len();
    };
    for (index, port) in profile.midi.ports.iter().enumerate() {
        if !carries(name, port) {
            continue;
        }
        let mut indexes = 1usize;
        for other in &profile.midi.ports {
            if other.name == port.name {
                indexes = indexes.max(other.index.max(0) as usize);
            }
        }
        let turn = inputs.iter().take(input).filter(|previous| carries(previous, port)).count();
        if indexes > 0 && port.index == (turn % indexes + 1) as i32 {
            return index;
        }
    }
    profile.midi.ports.len()
}

pub fn profiles_for(controllers: &[Profile], inputs: &[String], input: usize) -> Vec<usize> {
    controllers.iter().enumerate().filter_map(|(index, profile)| (port_of(profile, inputs, input) < profile.midi.ports.len()).then_some(index)).collect()
}

pub fn profiles_of(controllers: &[Profile], inputs: &[String], input: usize, choices: &ProfileChoices) -> Vec<usize> {
    let Some(name) = inputs.get(input) else {
        return Vec::new();
    };
    if let Some(chosen) = choices.get(name) {
        if chosen.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for id in chosen {
            for (index, profile) in controllers.iter().enumerate() {
                if profile.id == *id && !out.contains(&index) {
                    out.push(index);
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    profiles_for(controllers, inputs, input).first().copied().into_iter().collect()
}

pub fn profile_of(controllers: &[Profile], inputs: &[String], input: usize, choices: &ProfileChoices) -> usize {
    profiles_of(controllers, inputs, input, choices).first().copied().unwrap_or(controllers.len())
}

fn port_in(profile: &Profile, inputs: &[String], input: usize) -> usize {
    let found = port_of(profile, inputs, input);
    if found < profile.midi.ports.len() {
        return found;
    }
    profile.midi.ports.iter().position(|port| port.protocol == "midi" && !port.ignore).unwrap_or(profile.midi.ports.len())
}

pub fn match_ports(controllers: &[Profile], inputs: &[String], protocol: &str, choices: &ProfileChoices) -> Vec<PortMatch> {
    let mut out = Vec::new();
    for input in 0..inputs.len() {
        for profile in profiles_of(controllers, inputs, input, choices) {
            let Some(controller) = controllers.get(profile) else {
                continue;
            };
            let port = port_in(controller, inputs, input);
            if let Some(midi) = controller.midi.ports.get(port) {
                if midi.protocol == protocol && !midi.ignore {
                    out.push(PortMatch { input, profile, port: port as i32 + 1 });
                }
            }
        }
    }
    out
}

pub fn ignored_inputs(controllers: &[Profile], inputs: &[String], choices: &ProfileChoices) -> Vec<String> {
    let mut out = Vec::new();
    for input in 0..inputs.len() {
        let profile = profile_of(controllers, inputs, input, choices);
        let Some(controller) = controllers.get(profile) else {
            continue;
        };
        let port = port_in(controller, inputs, input);
        if controller.midi.ports.get(port).is_some_and(|port| port.ignore) {
            if let Some(name) = inputs.get(input) {
                out.push(name.clone());
            }
        }
    }
    out
}

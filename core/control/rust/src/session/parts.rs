// SPDX-License-Identifier: AGPL-3.0-or-later
//! Parts (RFC 0011, parts.h and parts.cpp): an input, the chain of nodes it reaches, and where it plays. The Session
//! keeps each part's own wires, built from its chain, and compiles them with the user's into the graph's routes and
//! note connections, each part's fader and pan as live gains.

use super::{channels_of, main_port, pairs, sends_audio, sends_notes, takes_audio, takes_notes, RouteKey, Session, Wire, WireKind, WireOwner};
use super::{GRAPH_INPUT, GRAPH_OUTPUT, MASTER_SLOTS};
use oscairn_engine_core::graph::{self, Connection, Zone};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

const FIRST_PART_SLOT: u32 = 3; // Session::firstPartSlot
const RELEASE_SLOT: u8 = 254; // Session::releaseSlot: what a change lets go
const RETIRING_SLOT: u8 = 255; // Session::retiringSlot: the last Performance's fade
const ZONE_CAPACITY: usize = 8; // NoteZones::capacity
const MAX_SOURCES: u8 = 64; // note_zone.h's maxSources
const BUILT_IN_SOURCE: u8 = 0; // note_zone.h's builtInSource
/// A chain entry with this bit stands for one of the part's splits (parts.h's splitMark).
pub const SPLIT_MARK: u32 = 0x8000_0000;

pub const PEDAL_NAMES: [&str; 3] = ["sustain", "sostenuto", "soft"];
pub const RECEIVE_NAMES: [&str; 3] = ["all", "none", "own"];
pub const FUNCTION_NAMES: [&str; 7] = ["pitchBend", "modulation", "breath", "foot", "expression", "portamento", "aftertouch"];
pub const DEVICE_RULE_KINDS: [&str; 7] = ["builtIn", "external", "all", "port", "usb", "usbNamed", "network"];
pub const DEVICE_MATCHES: [&str; 3] = ["equals", "contains", "regex"];

/// A zone on a note connection (note_zone.h's NoteZone): which notes pass, and how they change.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoteZone {
    pub low_key: u8,
    pub high_key: u8,
    pub low_velocity: f64,
    pub high_velocity: f64,
    pub channels: u16,
    pub transpose: i8,
    pub curve: f64,
    pub fixed_velocity: f64,
    pub sources: u64,
    pub max_notes: u16,
    pub part: u32,
    pub reserve: u16,
    pub priority: u8,
    pub pedals: u8,
    pub functions: u16,
}

impl Default for NoteZone {
    fn default() -> Self {
        NoteZone {
            low_key: 0,
            high_key: 127,
            low_velocity: 0.0,
            high_velocity: 1.0,
            channels: 0xFFFF,
            transpose: 0,
            curve: 1.0,
            fixed_velocity: 0.0,
            sources: !0,
            max_notes: 0,
            part: 0,
            reserve: 0,
            priority: 0,
            pedals: 0,
            functions: 0,
        }
    }
}

impl NoteZone {
    /// NoteZone::valid.
    pub fn valid(&self) -> bool {
        self.low_key <= self.high_key
            && self.high_key <= 127
            && self.low_velocity >= 0.0
            && self.low_velocity <= self.high_velocity
            && self.high_velocity <= 1.0
            && self.channels != 0
            && self.transpose >= -127
            && self.curve.is_finite()
            && self.curve > 0.0
            && self.curve <= 16.0
            && self.fixed_velocity >= 0.0
            && self.fixed_velocity <= 1.0
    }
    /// The engine's zone, as Graph::connectNotes takes it.
    fn engine(&self) -> Zone {
        let mut z =
            Zone::new([self.low_key, self.high_key], [self.low_velocity, self.high_velocity], self.channels, self.transpose, self.curve, self.fixed_velocity)
                .hearing(self.sources, self.pedals, self.functions);
        (z.max_notes, z.part, z.reserve, z.priority) = (self.max_notes, self.part, self.reserve, self.priority);
        z
    }
}

/// A MIDI input the host has (parts.h's MidiEndpoint): its source number, name and kind; port: a DIN or TRS port's number.
#[derive(Clone, Debug, PartialEq)]
pub struct MidiEndpoint {
    pub kind: EndpointKind,
    pub source: u8,
    pub name: String,
    pub port: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndpointKind {
    BuiltIn,
    Port,
    Usb,
    Network,
}

/// A rule choosing MIDI inputs (parts.h's DeviceRule): `kind` and `matching` index DEVICE_RULE_KINDS and DEVICE_MATCHES.
/// `pattern` is compiled once, when the rule is first checked or matched, and kept: the inputs change often and a rule
/// meets every endpoint, so compiling on every match is the cost the cache removes.
#[derive(Clone)]
pub struct DeviceRule {
    pub kind: usize,
    pub matching: usize,
    pub port: u32,
    pub pattern: String,
    /// The compiled `regex` for `pattern`, or None for an invalid one; a rule's fields are set before it is validated.
    /// Shared by the rule's copies (the undo history's models), so the history counts each one once (#645).
    compiled: OnceLock<Option<Arc<regex::bytes::Regex>>>,
}

// The cache is not part of a rule's identity: rules that parse to the same four fields are equal.
impl PartialEq for DeviceRule {
    fn eq(&self, other: &Self) -> bool {
        (self.kind, self.matching, self.port, &self.pattern) == (other.kind, other.matching, other.port, &other.pattern)
    }
}
impl std::fmt::Debug for DeviceRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceRule")
            .field("kind", &self.kind)
            .field("matching", &self.matching)
            .field("port", &self.port)
            .field("pattern", &self.pattern)
            .finish()
    }
}

impl Default for DeviceRule {
    fn default() -> Self {
        // all, contains
        DeviceRule { kind: 2, matching: 1, port: 0, pattern: String::new(), compiled: OnceLock::new() }
    }
}

// DEVICE_RULE_KINDS and DEVICE_MATCHES by name.
const BUILT_IN: usize = 0;
const EXTERNAL: usize = 1;
const ALL: usize = 2;
const PORT: usize = 3;
const USB: usize = 4;
const USB_NAMED: usize = 5;
const NETWORK: usize = 6;
const EQUALS: usize = 0;
const CONTAINS: usize = 1;
const REGEX: usize = 2;

#[cfg(test)]
thread_local! {
    static COMPILES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The C++'s std::regex(pattern, ECMAScript | icase) on a std::string, in the regex crate: bytes, ASCII case folding.
/// The two syntaxes agree on what device names call for (literals, `.`, `*`, `+`, `?`, `{m,n}`, `|`, groups, classes,
/// `^`, `$`, `\d`, `\w`, `\s`, `\b`). ECMAScript accepts these and the crate refuses them, so the rule is invalid here:
/// backreferences, lookarounds, control escapes (`\cA`), a backspace in a class (`[\b]`), `\0`, an empty negated class
/// (`[^]`), and a non-ASCII character in a class (`[é]`). The crate's own extensions (inline flags such as `(?i)`, `\A`,
/// `\z`, named groups) are taken where the C++ refuses them. A pattern past a compiled size of 32 KiB (nested counted
/// repeats, `(?:a{0,150}){0,150}`) is refused too, and its matching cache held to 64 KiB, which bounds the time and the
/// memory a hostile one takes (#645); a device name's pattern needs a few KiB.
fn regex(pattern: &str) -> Option<Arc<regex::bytes::Regex>> {
    #[cfg(test)]
    COMPILES.with(|c| c.set(c.get() + 1));
    regex::bytes::RegexBuilder::new(pattern).unicode(false).case_insensitive(true).size_limit(REGEX_SIZE).dfa_size_limit(REGEX_CACHE).build().ok().map(Arc::new)
}
const REGEX_SIZE: usize = 32 << 10;
const REGEX_CACHE: usize = 64 << 10;
/// The most a compiled pattern may take, its program and its matching cache: what the undo history counts for one.
pub(super) const REGEX_BYTES: usize = REGEX_SIZE + REGEX_CACHE;

impl DeviceRule {
    /// DeviceRule::valid: a usable pattern where one is needed, and none past 256 bytes.
    pub fn valid(&self) -> bool {
        if self.kind == USB_NAMED && self.pattern.is_empty() {
            return false;
        }
        // The length first, unlike the C++: the same answer, without compiling a long pattern.
        self.pattern.len() <= 256 && (self.matching != REGEX || self.compiled().is_some())
    }
    /// The C++'s named: the name against the pattern, ignoring ASCII case.
    fn named(&self, name: &str) -> bool {
        match self.matching {
            EQUALS => name.eq_ignore_ascii_case(&self.pattern),
            CONTAINS => name.to_ascii_lowercase().contains(&self.pattern.to_ascii_lowercase()),
            REGEX => self.compiled().is_some_and(|r| r.is_match(name.as_bytes())),
            _ => false,
        }
    }
    /// DeviceRule::matches.
    pub fn matches(&self, e: &MidiEndpoint) -> bool {
        match self.kind {
            BUILT_IN => e.kind == EndpointKind::BuiltIn,
            EXTERNAL => e.kind != EndpointKind::BuiltIn,
            ALL => true,
            PORT => e.kind == EndpointKind::Port && e.port == self.port,
            USB => e.kind == EndpointKind::Usb,
            USB_NAMED => e.kind == EndpointKind::Usb && self.named(&e.name),
            NETWORK => e.kind == EndpointKind::Network && (self.pattern.is_empty() || self.named(&e.name)),
            _ => false,
        }
    }
    /// The pattern's regex, compiled on the first check or match and kept; None when it does not compile.
    fn compiled(&self) -> Option<&regex::bytes::Regex> {
        self.compiled.get_or_init(|| regex(&self.pattern)).as_deref()
    }
    /// The compiled pattern, when there is one yet, as the undo history tells copies of it apart.
    pub(super) fn compiled_regex(&self) -> Option<*const regex::bytes::Regex> {
        self.compiled.get()?.as_ref().map(Arc::as_ptr)
    }
}

/// resolveDevices: the sources the rules choose, as a zone's source mask; everything for no rules.
pub fn resolve_devices(rules: &[DeviceRule], endpoints: &[MidiEndpoint]) -> u64 {
    if rules.is_empty() {
        return !0;
    }
    let mut mask = 0u64;
    for r in rules {
        if r.kind == ALL {
            return !0;
        }
        if r.kind == BUILT_IN {
            mask |= 1 << BUILT_IN_SOURCE;
        }
        for e in endpoints {
            if e.source < MAX_SOURCES && r.matches(e) {
                mask |= 1 << e.source;
            }
        }
    }
    mask
}

/// The kinds of input a part has (PartInput::Kind): notes, audio, none (its chain generates) or a bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    Notes,
    Audio,
    None,
    Bus,
}

/// parts.h's PartInput. `pedals` and `functions`: two bits a class, RECEIVE_NAMES' index, as note_zone.h's.
#[derive(Clone, Debug, PartialEq)]
pub struct PartInput {
    pub kind: InputKind,
    pub port: u32,
    pub zones: Vec<NoteZone>,
    pub devices: Vec<DeviceRule>,
    pub max_notes: u16,
    pub reserve: u16,
    pub priority: u8,
    pub functions: u16,
    pub pedals: u8,
}

impl Default for PartInput {
    fn default() -> Self {
        PartInput { kind: InputKind::Notes, port: 0, zones: Vec::new(), devices: Vec::new(), max_notes: 0, reserve: 0, priority: 0, functions: 0, pedals: 0 }
    }
}

/// pedalsFrom: the pedal classes of a `receive` object; a name that is neither a pedal's nor a controller's is refused.
pub fn pedals_from(classes: &[(String, String)]) -> Result<u8, String> {
    let mut pedals = 0u8;
    for (name, value) in classes {
        if FUNCTION_NAMES.contains(&name.as_str()) {
            continue;
        }
        let Some(p) = PEDAL_NAMES.iter().position(|n| n == name) else {
            return Err(format!(
                "a part receives sustain, sostenuto, soft, pitchBend, modulation, breath, foot, expression, portamento or aftertouch, not \"{name}\""
            ));
        };
        let Some(r) = RECEIVE_NAMES.iter().position(|n| n == value) else {
            return Err(format!("a part receives a pedal from all devices, none or its own, not \"{value}\""));
        };
        pedals = (pedals & !(3 << (2 * p))) | (r as u8) << (2 * p);
    }
    Ok(pedals)
}
/// functionsFrom: the controller classes of a `receive` object; pedals' names are pedalsFrom's.
pub fn functions_from(classes: &[(String, String)]) -> Result<u16, String> {
    let mut functions = 0u16;
    for (name, value) in classes {
        let Some(f) = FUNCTION_NAMES.iter().position(|n| n == name) else { continue };
        let Some(r) = RECEIVE_NAMES.iter().position(|n| n == value) else {
            return Err(format!("a part receives a controller from all devices, none or its own, not \"{value}\""));
        };
        functions = (functions & !(3 << (2 * f))) | (r as u16) << (2 * f);
    }
    Ok(functions)
}
/// pedalsJson: the classes not at "all", pedals then controllers.
pub fn pedals_json(pedals: u8, functions: u16) -> String {
    let pedals = PEDAL_NAMES.iter().enumerate().map(|(p, name)| (name, usize::from(pedals >> (2 * p) & 3)));
    let functions = FUNCTION_NAMES.iter().enumerate().map(|(f, name)| (name, usize::from(functions >> (2 * f) & 3)));
    // Only pedalsFrom and functionsFrom write the bits, so a class is never 3.
    let out: Vec<String> =
        pedals.chain(functions).filter(|&(_, r)| r != 0).filter_map(|(name, r)| RECEIVE_NAMES.get(r).map(|v| format!(r#""{name}":"{v}""#))).collect();
    format!("{{{}}}", out.join(","))
}

/// inputZones: the zones a part's input wire carries, each hearing only its devices, with its note limit (counted
/// across the part's lanes), reserve, priority and pedals.
pub fn input_zones(input: &PartInput, endpoints: &[MidiEndpoint], part: u32) -> Vec<NoteZone> {
    let mut zones = input.zones.clone();
    if input.devices.is_empty() && input.max_notes == 0 && input.reserve == 0 && input.priority == 0 && input.pedals == 0 && input.functions == 0 {
        return zones;
    }
    if zones.is_empty() {
        zones.push(NoteZone::default()); // a zone passing every note, to carry the devices, limit, reserve, priority and pedals
    }
    let mask = resolve_devices(&input.devices, endpoints);
    for z in &mut zones {
        (z.sources, z.max_notes, z.part, z.reserve, z.priority, z.pedals, z.functions) =
            (mask, input.max_notes, part, input.reserve, input.priority, input.pedals, input.functions);
    }
    zones
}

/// parts.h's Part: an input, the chain of nodes it reaches in order, and the graph output port it plays to.
// shortcut: no splits, buses, sends, MIDI out, key or library source yet; graph.get writes them empty until parts.addSplit,
// parts.output, parts.send, parts.midiOut and the library bring them.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: u32,
    pub name: String,
    pub input: PartInput,
    pub chain: Vec<u32>,
    pub output: u32,
    pub level: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
}

/// checkName: bounded, since every undo step keeps the model (#645).
fn check_name(name: &str) -> Result<(), String> {
    if name.len() > 128 {
        return Err("a part's name is at most 128 bytes".into());
    }
    Ok(())
}

/// checkInput.
fn check_input(input: &PartInput) -> Result<(), String> {
    if input.zones.len() > ZONE_CAPACITY || input.zones.iter().any(|z| !z.valid()) {
        return Err("invalid or too many note zones".into());
    }
    if input.devices.len() > 16 || input.devices.iter().any(|r| !r.valid()) {
        return Err("invalid or too many device rules".into());
    }
    if input.max_notes > 128 {
        return Err("a part plays at most 128 notes at once".into());
    }
    if input.reserve > 128 || (input.max_notes != 0 && input.reserve > input.max_notes) {
        return Err("a part's reserve is at most 128 notes and within its note limit".into());
    }
    if input.priority > 10 {
        return Err("a part's priority is 0 to 10".into());
    }
    Ok(())
}

/// assignSlots' give: the first free slot past the master's, now used and fresh; none past the table's end.
fn give(used: &mut BTreeSet<u8>, fresh: &mut BTreeSet<u8>) -> Option<u8> {
    let free = (FIRST_PART_SLOT..graph::LIVE_GAINS as u32).map(|n| n as u8).find(|n| !used.contains(n))?;
    used.insert(free);
    fresh.insert(free);
    Some(free)
}

/// buildPart's End: where the chain has got to, a box (or the input) whose sound and notes reach the next entry.
struct End {
    node: u32,
    audio: bool,
    notes: bool,
    port: u32,
    zones: Vec<NoteZone>,
    zoned: bool, // its zones come from the part's input, not the wire
}

impl Session {
    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    fn find_part(&self, id: u32) -> Result<&Part, String> {
        self.parts.iter().find(|p| p.id == id).ok_or_else(|| "unknown part".to_owned())
    }

    /// Session::addPart: a part playing to `output` (the first graph output when none), its chain empty.
    pub fn add_part(&mut self, name: &str, input: PartInput, output: Option<u32>) -> Result<u32, String> {
        let first = self.graph.output_ports().first().map(|p| p.id).ok_or("the graph has no audio outputs")?;
        check_name(name)?;
        if self.parts.len() >= 256 {
            return Err("a Performance has at most 256 parts".into()); // as its document holds
        }
        check_input(&input)?;
        let part = Part {
            id: self.next_part,
            name: name.to_owned(),
            input,
            chain: Vec::new(),
            output: output.unwrap_or(first),
            level: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
        };
        if channels_of(&self.graph, GRAPH_OUTPUT, part.output, true).is_none() {
            return Err("no such graph output port".into());
        }
        if part.input.kind == InputKind::Audio && channels_of(&self.graph, GRAPH_INPUT, part.input.port, false).is_none() {
            return Err("no such graph input port".into());
        }
        self.edit_wires(|s| {
            s.parts.push(part);
            s.build_parts()
        })?;
        self.next_part += 1;
        Ok(self.next_part - 1)
    }

    /// Session::removePart: the part and its own wires; its plugins stay in the graph.
    // shortcut: no controls, scenes, buses or sends yet to take the part out of; they come with their sections.
    pub fn remove_part(&mut self, id: u32) -> Result<(), String> {
        self.find_part(id)?;
        self.edit_wires(|s| {
            s.parts.retain(|p| p.id != id);
            s.wires.retain(|w| !(w.owner == WireOwner::Part && w.part == id));
            s.build_parts()
        })
    }

    /// Session::insertIntoPart: a node into the part's chain at `index` (its length appends).
    // shortcut: no splits yet, so no node is a split's and every lane is unknown (splitNode, chainAt).
    pub fn insert_into_part(&mut self, id: u32, index: u32, node: u32, split: u32) -> Result<(), String> {
        if node & SPLIT_MARK != 0 || !self.graph.contains(node) {
            return Err("unknown node".into());
        }
        let part = self.find_part(id)?;
        if split != 0 {
            return Err("unknown split".into());
        }
        let index = index as usize;
        if index > part.chain.len() {
            return Err("chain position out of range".into());
        }
        // A node belongs to one part (RFC 0011): in two, it would play twice and both would own it.
        if self.parts.iter().any(|p| p.chain.contains(&node)) {
            return Err("the node is already in a part".into());
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                p.chain.insert(index, node);
            }
            s.build_parts()
        })
    }

    /// Session::removeFromPart: a node out of the part's chains; it stays in the graph.
    pub fn remove_from_part(&mut self, id: u32, node: u32) -> Result<(), String> {
        let part = self.find_part(id)?;
        if node & SPLIT_MARK != 0 || !part.chain.contains(&node) {
            return Err("the node is not in this part".into());
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                p.chain.retain(|&n| n != node);
            }
            s.build_parts()
        })
    }

    /// Session::movePartNode: the chain's entry at `from` moved to `to`.
    // shortcut: no splits yet, so every lane is unknown (chainAt).
    pub fn move_part_node(&mut self, id: u32, from: u32, to: u32, split: u32) -> Result<(), String> {
        let size = self.find_part(id)?.chain.len();
        if split != 0 {
            return Err("unknown split".into());
        }
        let (from, to) = (from as usize, to as usize);
        if from >= size || to >= size {
            return Err("chain position out of range".into());
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                let entry = p.chain.remove(from);
                p.chain.insert(to, entry);
            }
            s.build_parts()
        })
    }

    /// Session::buildParts: every part's own wires built again.
    pub(super) fn build_parts(&mut self) -> Result<(), String> {
        for part in self.parts.clone() {
            self.build_part(&part)?;
        }
        Ok(())
    }

    /// Session::heard: not silenced by another part's solo.
    // shortcut: no buses or sends yet, so a part feeds only itself (feeds).
    fn heard(&self, part: &Part) -> bool {
        part.solo || !self.parts.iter().any(|q| q.solo)
    }

    /// Session::buildPart: the part's own wires built again, its input into the first box, box to box, and the last
    /// boxes to its output through its fader. A rebuilt wire keeps the Mix settings of the one it replaces, and a note
    /// wire its zones unless the part's input sets them.
    // shortcut: no splits, buses, sends or off plugins yet, so each box passes one end on, the one destination is the
    // part's output, and no two ways reach one place (merge); they come with their sections.
    fn build_part(&mut self, part: &Part) -> Result<(), String> {
        let mut previous = Vec::new();
        self.wires.retain(|w| {
            let own = w.owner == WireOwner::Part && w.part == part.id;
            if own {
                previous.push(w.clone());
            }
            !own
        });
        let add = |s: &mut Session, mut w: Wire, keep_zones: bool| {
            (w.owner, w.part, w.id) = (WireOwner::Part, part.id, s.next_wire);
            s.next_wire += 1;
            if let Some(p) = previous.iter().find(|p| (p.kind, p.from, p.to, p.from_port, p.to_port) == (w.kind, w.from, w.to, w.from_port, w.to_port)) {
                (w.level, w.pan, w.mute, w.solo, w.enabled, w.connected) = (p.level, p.pan, p.mute, p.solo, p.enabled, p.connected);
                if keep_zones {
                    w.zones = p.zones.clone();
                }
            }
            s.wires.push(w);
        };
        // inputFor and inputZones' endpoints. shortcut: no assignments or MIDI inputs yet; they come with controller input.
        let input = End {
            node: GRAPH_INPUT,
            audio: part.input.kind == InputKind::Audio,
            notes: part.input.kind == InputKind::Notes,
            port: part.input.port,
            zones: input_zones(&part.input, &[], part.id),
            zoned: true,
        };
        let mut ends = vec![input];
        for &node in &part.chain {
            for e in &ends {
                if e.audio && takes_audio(&self.graph, node) {
                    let to_port = main_port(&self.graph, node, true)?;
                    add(self, Wire { from: e.node, from_port: e.port, to: node, to_port, ..Wire::default() }, false);
                }
                if e.notes && takes_notes(&self.graph, node) {
                    add(self, Wire { kind: WireKind::Notes, from: e.node, to: node, zones: e.zones.clone(), ..Wire::default() }, !e.zoned);
                }
            }
            let (audio, notes) = (sends_audio(&self.graph, node), sends_notes(&self.graph, node));
            let port = if audio { main_port(&self.graph, node, false)? } else { 0 };
            ends = vec![End { node, audio, notes, port, zones: Vec::new(), zoned: false }];
        }
        let (unheard, mute) = (!self.heard(part), part.mute || !self.heard(part));
        for e in ends.iter().filter(|e| e.audio) {
            // The fader wire (audioWire, then enter with the output as the one destination, at unity).
            add(self, Wire { from: e.node, from_port: e.port, to: GRAPH_OUTPUT, to_port: part.output, ..Wire::default() }, false);
            if let Some(w) = self.wires.last_mut() {
                (w.fader, w.level, w.mute, w.fixed, w.fixed_mute, w.live, w.faders) = (true, part.level, mute, 1.0, unheard, true, vec![part.id]);
                w.pan = part.pan.clamp(-1.0, 1.0);
            }
        }
        Ok(())
    }

    /// Session::assignSlots: a live gain slot for each part's fader, then two for its pan, from the table's free ones;
    /// past its end the rest are baked.
    fn assign_slots(&mut self) {
        let parts = &self.parts;
        self.fader_slots.retain(|id, _| parts.iter().any(|p| p.id == *id));
        let faders = &self.fader_slots;
        self.pan_slots.retain(|id, _| faders.contains_key(id));
        let mut used: BTreeSet<u8> = [RETIRING_SLOT, RELEASE_SLOT].into();
        used.extend(self.fader_slots.values());
        used.extend(self.pan_slots.values().flatten());
        let mut next = FIRST_PART_SLOT;
        for p in &self.parts {
            if self.fader_slots.contains_key(&p.id) {
                continue;
            }
            while (next as usize) < graph::LIVE_GAINS && used.contains(&(next as u8)) {
                next += 1;
            }
            if next as usize == graph::LIVE_GAINS {
                break; // past 253 parts the rest are baked, and compile plans when moved
            }
            self.fader_slots.insert(p.id, next as u8);
            used.insert(next as u8);
            self.fresh_slots.insert(next as u8);
        }
        let fresh = &mut self.fresh_slots;
        // shortcut: no sends yet, so no send slots (sendSlots_).
        for p in &self.parts {
            if self.fader_slots.contains_key(&p.id) && !self.pan_slots.contains_key(&p.id) {
                if let Some(l) = give(&mut used, fresh) {
                    match give(&mut used, fresh) {
                        Some(r) => {
                            self.pan_slots.insert(p.id, [l, r]);
                        }
                        None => {
                            used.remove(&l);
                            fresh.remove(&l);
                        }
                    }
                }
            }
        }
    }

    /// Session::writeLiveGains: the master's slots, then each part's fader and pan; a slot just given starts at its value.
    fn write_live_gains(&mut self) {
        // shortcut: no master.set yet, so the master stays at unity and centered.
        self.graph.set_live_gain(MASTER_SLOTS[0], 1.0, true);
        self.graph.set_live_gain(MASTER_SLOTS[1], 1.0, true);
        for p in &self.parts {
            let ramp = |slot: &u8| !self.fresh_slots.contains(slot);
            if let Some(s) = self.fader_slots.get(&p.id) {
                self.graph.set_live_gain(u32::from(*s), if p.mute { 0.0 } else { p.level as f32 }, ramp(s));
            }
            if let Some([l, r]) = self.pan_slots.get(&p.id) {
                self.graph.set_live_gain(u32::from(*l), (1.0 - p.pan).min(1.0) as f32, ramp(l));
                self.graph.set_live_gain(u32::from(*r), (1.0 + p.pan).min(1.0) as f32, ramp(r));
            }
        }
        self.fresh_slots.clear();
    }

    /// Session::compileWires: the wires compiled into the graph's routes and note connections, changing only what
    /// differs, each wire marked connected or not; each part's fader and pan and the master as live gains.
    // shortcut: no off or rung-out plugins, nodes leaving, sends, empty buses or static faders yet (disabled_, rungOut_,
    // leaving_, sendSlots_, staticFaders_), so every note connection is live and none drains; they come with their sections.
    pub(super) fn compile_wires(&mut self) -> Result<(), String> {
        self.assign_slots();
        let outputs = self.graph.output_ports();
        let main_out = |w: &Wire| w.to == GRAPH_OUTPUT && outputs.first().is_some_and(|p| p.id == w.to_port);
        let stereo_out = outputs.first().is_some_and(|p| p.channels == 2);
        // Each route by its channels and its live gains; ways through the same ones sum.
        let mut audio: BTreeMap<RouteKey, f64> = BTreeMap::new();
        // Note connections and their zones: none when any wire on the connection passes every note.
        let mut notes: BTreeMap<(u32, u32), Vec<NoteZone>> = BTreeMap::new();
        let mut pass_all = BTreeSet::new();
        // Each input's implicit Mix: a soloed source silences the unsoloed ones.
        let soloed: BTreeSet<(u32, u32)> = self.wires.iter().filter(|w| w.kind == WireKind::Audio && w.solo).map(|w| (w.to, w.to_port)).collect();
        for w in &mut self.wires {
            if w.kind == WireKind::Notes {
                w.connected = sends_notes(&self.graph, w.from) && takes_notes(&self.graph, w.to);
                if !w.connected {
                    continue;
                }
                let zones = notes.entry((w.from, w.to)).or_default();
                if w.zones.is_empty() {
                    pass_all.insert((w.from, w.to));
                } else if zones.len() + w.zones.len() > ZONE_CAPACITY {
                    w.connected = false; // over the connection's zones
                } else {
                    zones.extend_from_slice(&w.zones);
                }
                continue;
            }
            // With live gains a wire's own faders do not silence it: their slots do; one slot is kept for the master.
            let mut slots = [0u8; 4];
            let mut used = 0;
            let mut live_wire = w.live && !w.faders.is_empty();
            if live_wire {
                for part in &w.faders {
                    match (self.fader_slots.get(part), slots.get_mut(used)) {
                        (Some(&slot), Some(at)) if used < 3 => *at = slot,
                        _ => {
                            live_wire = false;
                            break;
                        }
                    }
                    used += 1;
                }
            }
            if !live_wire {
                (slots, used) = ([0; 4], 0);
            }
            // A part's own fader wire whose pan is the part's alone takes its pan's slots; otherwise baked.
            let own = w.owner == WireOwner::Part;
            let stereo = channels_of(&self.graph, w.to, w.to_port, true) == Some(2);
            let pan_slots = if own && w.fader && w.send == 0 && stereo && live_wire && w.share == 0.0 && used + 2 <= 4 {
                self.pan_slots.get(&w.part).copied()
            } else {
                None
            };
            let structural = (soloed.contains(&(w.to, w.to_port)) && !w.solo) || !w.enabled;
            // A part's send at level 0 carries nothing: it is left out.
            let unsent_send = own && w.send != 0 && w.level == 0.0;
            let silent = structural || unsent_send || if live_wire { w.fixed_mute } else { w.mute };
            let compiled = pairs(&self.graph, w);
            let unpanned = if pan_slots.is_some() { pairs(&self.graph, &Wire { pan: 0.0, ..w.clone() }) } else { compiled.clone() };
            w.connected = compiled.is_some();
            let (Some(compiled), Some(unpanned)) = (compiled, unpanned) else { continue };
            if silent {
                continue;
            }
            // The Session always has live gains, so whatever plays into the main output takes the master's slot.
            let live_master = main_out(w);
            for (&(from, to, _), &(_, _, gain)) in compiled.iter().zip(&unpanned) {
                let (mut s, mut next) = (slots, used);
                if let (Some(pan), Some(at)) = (pan_slots, s.get_mut(next)) {
                    *at = if to != 0 { pan[1] } else { pan[0] };
                    next += 1;
                }
                if let (true, Some(at)) = (live_master, s.get_mut(next)) {
                    *at = (if stereo_out && to != 0 { MASTER_SLOTS[1] } else { MASTER_SLOTS[0] }) as u8;
                }
                let factor = if live_wire { w.fixed } else { w.level };
                *audio.entry(((w.from, w.from_port, from, w.to, w.to_port, to), s)).or_insert(0.0) += factor * gain;
            }
        }
        let mut existing = BTreeMap::new();
        for r in self.graph.audio_routes() {
            for i in 0..r.channels {
                existing.insert(((r.from.0, r.from.1, r.from.2 + i, r.to.0, r.to.1, r.to.2 + i), r.live), r.gain);
            }
        }
        let connection = |&((fnode, fport, fch, tnode, tport, tch), live): &RouteKey, gain: f64| Connection {
            from: (fnode, fport, fch),
            to: (tnode, tport, tch),
            channels: 1,
            gain,
            live,
        };
        for (k, &gain) in &existing {
            if !audio.contains_key(k) {
                self.graph.disconnect_route(&connection(k, gain)).map_err(|r| r.0.to_owned())?;
            }
        }
        for (k, &gain) in &audio {
            if existing.get(k) != Some(&gain) {
                self.graph.connect_audio(&connection(k, gain)).map_err(|r| r.0.to_owned())?;
            }
        }
        for e in &pass_all {
            if let Some(zones) = notes.get_mut(e) {
                zones.clear();
            }
        }
        let present = self.graph.note_connections();
        for &(from, to) in &present {
            if !notes.contains_key(&(from, to)) {
                self.graph.disconnect_notes(from, to);
            }
        }
        for (&(from, to), zones) in &notes {
            let zones: Vec<Zone> = zones.iter().map(NoteZone::engine).collect();
            if !present.contains(&(from, to)) || self.graph.note_zones(from, to) != zones {
                self.graph.connect_notes(from, to, &zones).map_err(|r| r.0.to_owned())?;
            }
        }
        self.write_live_gains(); // the plan playing names the same slots, so they apply at once
        self.tell_active_outputs();
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn rule(kind: usize, matching: usize, pattern: &str) -> DeviceRule {
        DeviceRule { kind, matching, port: 0, pattern: pattern.into(), compiled: std::sync::OnceLock::new() }
    }
    fn usb(name: &str) -> MidiEndpoint {
        MidiEndpoint { kind: EndpointKind::Usb, source: 3, name: name.into(), port: 0 }
    }

    // The regex syntax device names call for matches as the C++'s ECMAScript std::regex does: case ignored (ASCII),
    // searched anywhere in the name; what the two syntaxes do not share is documented at `regex`.
    #[test]
    fn device_regex_as_ecmascript() {
        let matches = |pattern: &str, name: &str| rule(USB_NAMED, REGEX, pattern).matches(&usb(name));
        assert!(matches("^key.*step$", "KeyStep"));
        assert!(matches("launch(key|pad)", "Novation LAUNCHPAD Mini"));
        assert!(matches(r"mk\d", "Arturia MiniLab mk3"));
        assert!(matches("[[:digit:]]{2}", "Port 12"));
        assert!(!matches("^key", "A KeyStep"));
        assert!(!matches("x{3}", "xx"));
        // Valid in both, refused by neither.
        for p in ["a|b", "(ab)+", "[^a-z]", r"\bkey\b", "a{2,}", ".*", ""] {
            assert!(rule(NETWORK, REGEX, p).valid(), "{p}");
        }
        // Invalid in both.
        for p in ["(", "[a", "a{2,1}", "*a", "a)"] {
            assert!(!rule(ALL, REGEX, p).valid(), "{p}");
        }
        // ECMAScript accepts these and std::regex takes them; the crate refuses them, so the rule is invalid here.
        for p in [r"(a)\1", "a(?=b)", "a(?!b)", r"\cA", r"[\b]", r"\0", r"[^]", "[é]", "a{1000}{1000}"] {
            assert!(!rule(ALL, REGEX, p).valid(), "{p}");
        }
        // The pattern's length, for every kind and match; usbNamed needs one.
        assert!(rule(ALL, EQUALS, &"a".repeat(256)).valid());
        assert!(!rule(ALL, EQUALS, &"a".repeat(257)).valid());
        assert!(!rule(USB_NAMED, CONTAINS, "").valid());
    }

    // A rule's regex is compiled on its first check or match and kept: a part meets every MIDI input, and the inputs
    // change, so compiling per match was the cost. The count is the crate's builds in this test's thread.
    #[test]
    fn a_device_rule_compiles_its_regex_once() {
        let compiles = || COMPILES.with(|c| c.get());
        let r = rule(USB_NAMED, REGEX, "^key");
        let endpoints = [usb("KeyStep"), MidiEndpoint { source: 4, ..usb("KeyStep 2") }];
        let before = compiles();
        assert!(r.valid());
        // Both inputs resolve through the same compiled pattern, as a part's inputZones does.
        assert_eq!(resolve_devices(std::slice::from_ref(&r), &endpoints), 1 << 3 | 1 << 4);
        assert!(r.matches(&usb("KeyStep")));
        assert!(!r.matches(&usb("Other")));
        assert_eq!(compiles() - before, 1, "the pattern is compiled once, not on every check and match");
        // An invalid pattern is kept as None too, not compiled again on each check.
        let bad = rule(ALL, REGEX, "(");
        let before = compiles();
        assert!(!bad.valid());
        assert!(!bad.valid());
        assert_eq!(compiles() - before, 1, "an invalid pattern is compiled once too");
    }

    // A 19-byte pattern of nested counted repeats compiles to megabytes in the crate's default limits; 16 of them in a
    // part kept about 27 MB (#645). Past the compiled size limit it is refused; a device name's pattern still compiles.
    #[test]
    fn a_pattern_that_compiles_large_is_refused() {
        assert!(!rule(USB_NAMED, REGEX, "(?:a{0,150}){0,150}").valid());
        assert!(rule(USB_NAMED, REGEX, r"^(arturia|novation) (keystep|launchkey)( mk\d)?( \d+)?$").valid());
    }

    // What edits may keep (#645), as parts.cpp and undo.cpp: a name of at most 128 bytes, at most 256 parts, and a
    // history that drops its oldest steps once the models it keeps pass their byte limit.
    #[test]
    fn parts_names_and_the_history_are_bounded() {
        let mut s = crate::session::Session::new(48000.0, 512).unwrap();
        assert_eq!(s.add_part(&"n".repeat(129), PartInput::default(), None).unwrap_err(), "a part's name is at most 128 bytes");
        let large = PartInput { devices: (0..16).map(|i| rule(USB_NAMED, CONTAINS, &((b'a' + i) as char).to_string().repeat(250))).collect(), ..PartInput::default() };
        let ids: Vec<u32> = (0..256).map(|_| s.add_part(&"p".repeat(128), large.clone(), None).unwrap()).collect();
        assert_eq!(s.add_part("one more", PartInput::default(), None).unwrap_err(), "a Performance has at most 256 parts");
        s.commit().unwrap();
        s.clear_history();
        for id in &ids[..100] {
            s.remove_part(*id).unwrap();
            s.commit().unwrap();
        }
        let mut steps = 0;
        while steps < 200 && s.undo().unwrap() {
            steps += 1;
        }
        assert!(steps > 0 && steps < 100, "the history of models of about a megabyte keeps fewer than its 100 steps: {steps}");
    }

    // The history counts each compiled device pattern its models hold (#645), once however many share it: parts of 16
    // pattern rules, removed and added again with new patterns round after round, kept every round's compiled patterns
    // while only their text was counted.
    #[test]
    fn the_history_counts_compiled_patterns() {
        let mut s = crate::session::Session::new(48000.0, 512).unwrap();
        s.commit().unwrap();
        s.clear_history();
        for round in 0..10 {
            for id in s.parts().iter().map(|p| p.id).collect::<Vec<_>>() {
                s.remove_part(id).unwrap();
            }
            for part in 0..8 {
                let devices = (0..16).map(|i| rule(USB_NAMED, REGEX, &format!("^r{round}p{part}d{i}[a-z]{{0,200}}$"))).collect();
                s.add_part("p", PartInput { devices, ..PartInput::default() }, None).unwrap();
            }
            s.commit().unwrap();
        }
        let mut steps = 0;
        while steps < 20 && s.undo().unwrap() {
            steps += 1;
        }
        assert!(steps > 0 && steps < 10, "rounds of 128 compiled patterns keep fewer than their 10 steps: {steps}");
    }

    #[test]
    fn devices_resolve_to_sources() {
        let endpoints = [usb("KeyStep"), MidiEndpoint { kind: EndpointKind::Port, source: 5, name: "DIN".into(), port: 1 }];
        assert_eq!(resolve_devices(&[], &endpoints), !0);
        assert_eq!(resolve_devices(&[rule(BUILT_IN, CONTAINS, ""), rule(ALL, CONTAINS, "")], &endpoints), !0);
        assert_eq!(resolve_devices(&[rule(BUILT_IN, CONTAINS, "")], &[]), 1);
        assert_eq!(resolve_devices(&[rule(USB_NAMED, EQUALS, "keystep")], &endpoints), 1 << 3);
        assert_eq!(resolve_devices(&[DeviceRule { port: 1, ..rule(PORT, CONTAINS, "") }, rule(EXTERNAL, CONTAINS, "")], &endpoints), 1 << 3 | 1 << 5);
        assert_eq!(resolve_devices(&[rule(NETWORK, CONTAINS, "")], &endpoints), 0);
    }

    #[test]
    fn receive_classes_round_trip() {
        let classes = |list: &[(&str, &str)]| list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
        let c = classes(&[("soft", "own"), ("aftertouch", "none"), ("sustain", "none"), ("soft", "all")]);
        let (p, f) = (pedals_from(&c).unwrap(), functions_from(&c).unwrap());
        assert_eq!(pedals_json(p, f), r#"{"sustain":"none","aftertouch":"none"}"#);
        assert!(pedals_from(&classes(&[("volume", "all")])).unwrap_err().ends_with("not \"volume\""));
        assert!(functions_from(&classes(&[("volume", "all")])).is_ok());
        assert!(pedals_from(&classes(&[("pitchBend", "x")])).is_ok());
        assert!(functions_from(&classes(&[("pitchBend", "x")])).unwrap_err().contains("a controller"));
        assert_eq!(pedals_json(0, 0), "{}");
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! Parts (RFC 0011, parts.h and parts.cpp): an input, the chain of nodes it reaches, and where it plays. The Session
//! keeps each part's own wires, built from its chain, and compiles them with the user's into the graph's routes and
//! note connections, each part's fader and pan as live gains.

use super::{channels_of, main_port, pairs, sends_audio, sends_notes, sends_only_lanes, takes_audio, takes_notes, OffMode, RouteKey, Session, Wire, WireKind, WireOwner, WireVia};
use super::{Macro, GRAPH_INPUT, GRAPH_OUTPUT, MASTER_SLOTS};
use oscairn_engine_core::graph::{self, Connection, Zone};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::OnceLock;

const FIRST_PART_SLOT: u32 = 3; // Session::firstPartSlot
pub(super) const RELEASE_SLOT: u8 = 254; // Session::releaseSlot: what a change lets go
pub(super) const RETIRING_SLOT: u8 = 255; // Session::retiringSlot: the last Performance's fade
pub(super) const ZONE_CAPACITY: usize = 8; // NoteZones::capacity
const RING_OUT_PORT: u32 = 0xFFFF_FFFE; // Graph::ringOutPort
const MAX_SOURCES: u8 = 64; // note_zone.h's maxSources
const MAX_PARTS: usize = 256; // as a Performance's document holds, and its controls
const MAX_CONTROLS: usize = 4096;
/// The most bytes of a part's or control's name: a library item's (files/info.rs), whose name a part may take.
const MAX_NAME: usize = 256;

/// Whether a Performance may have this many parts and controls.
pub(super) fn check_room(parts: usize, controls: usize) -> Result<(), String> {
    if parts > MAX_PARTS {
        return Err(format!("a Performance has at most {MAX_PARTS} parts"));
    }
    if controls > MAX_CONTROLS {
        return Err(format!("a Performance has at most {MAX_CONTROLS} controls"));
    }
    Ok(())
}

/// `what` begins the refusal: "a part".
pub(super) fn check_name(what: &str, name: &str) -> Result<(), String> {
    if name.len() > MAX_NAME {
        return Err(format!("{what}'s name is at most {MAX_NAME} bytes"));
    }
    Ok(())
}
const BUILT_IN_SOURCE: u8 = 0; // note_zone.h's builtInSource
/// A chain entry with this bit stands for one of the part's splits (parts.h's splitMark).
pub const SPLIT_MARK: u32 = 0x8000_0000;
/// Split::Kind names (parts.h's splitKinds).
pub const SPLIT_KINDS: [&str; 5] = ["copy", "leftRight", "midSide", "bands", "ports"];
pub const SPLIT_PLUGIN: &str = "org.oscairn.split";
pub const JOIN_PLUGIN: &str = "org.oscairn.join";
pub(super) const BUS_VISITS: usize = 256; // Session::busVisits
pub(super) const SPLIT_VISITS: usize = 4096; // Session::splitVisits

pub const PEDAL_NAMES: [&str; 3] = ["sustain", "sostenuto", "soft"];
pub const RECEIVE_NAMES: [&str; 3] = ["all", "none", "own"];
pub const FUNCTION_NAMES: [&str; 7] = ["pitchBend", "modulation", "breath", "foot", "expression", "portamento", "aftertouch"];
pub const DEVICE_RULE_KINDS: [&str; 8] = ["builtIn", "external", "all", "port", "usb", "usbNamed", "network", "app"];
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
    pub ports: u16, // the source's note ports heard, a bit each; 0 for every port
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
            ports: 0,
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
                .hearing(self.sources, self.pedals, self.functions)
                .from_ports(self.ports);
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
    App,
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
    compiled: OnceLock<Option<regex::bytes::Regex>>,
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
const APP: usize = 7;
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
/// `\z`, named groups) are taken where the C++ refuses them. A pattern past the crate's compiled size limit (nested
/// counted repeats, `a{1000}{1000}`) is refused too, which bounds the time a hostile one takes.
fn regex(pattern: &str) -> Option<regex::bytes::Regex> {
    #[cfg(test)]
    COMPILES.with(|c| c.set(c.get() + 1));
    regex::bytes::RegexBuilder::new(pattern).unicode(false).case_insensitive(true).build().ok()
}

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
            APP => e.kind == EndpointKind::App && (self.pattern.is_empty() || self.named(&e.name)),
            _ => false,
        }
    }
    /// The pattern's regex, compiled on the first check or match and kept; None when it does not compile.
    fn compiled(&self) -> Option<&regex::bytes::Regex> {
        self.compiled.get_or_init(|| regex(&self.pattern)).as_ref()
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
    /// The part whose plugins send it its notes (an arranger's, a sequencer's), 0 for the graph's note input.
    pub part: u32,
}

impl Default for PartInput {
    fn default() -> Self {
        PartInput { kind: InputKind::Notes, port: 0, zones: Vec::new(), devices: Vec::new(), max_notes: 0, reserve: 0, priority: 0, functions: 0, pedals: 0, part: 0 }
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
/// A last member of an object that is left out at 0, its default: `ports` of a zone, `part` of an input.
pub fn nonzero(name: &str, value: u32) -> String {
    if value == 0 { String::new() } else { format!(r#","{name}":{value}"#) }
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

/// parts.h's MusicalKey (RFC 0033): a root pitch class and a scale, the pitch classes above it it holds (bit 0: the
/// root). C major by default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MusicalKey {
    pub root: u8,
    pub scale: u16,
}
impl Default for MusicalKey {
    fn default() -> Self {
        MusicalKey { root: 0, scale: 0xAB5 }
    }
}
impl MusicalKey {
    pub fn valid(&self) -> bool {
        self.root < 12 && self.scale < 4096 && self.scale & 1 != 0
    }
}
/// padScales: named scales as semitone offsets from the root, major first.
pub const PAD_SCALES: [(&str, &[u8]); 12] = [
    ("Major", &[0, 2, 4, 5, 7, 9, 11]),
    ("Minor", &[0, 2, 3, 5, 7, 8, 10]),
    ("Dorian", &[0, 2, 3, 5, 7, 9, 10]),
    ("Phrygian", &[0, 1, 3, 5, 7, 8, 10]),
    ("Lydian", &[0, 2, 4, 6, 7, 9, 11]),
    ("Mixolydian", &[0, 2, 4, 5, 7, 9, 10]),
    ("Locrian", &[0, 1, 3, 5, 6, 8, 10]),
    ("Harmonic minor", &[0, 2, 3, 5, 7, 8, 11]),
    ("Melodic minor", &[0, 2, 3, 5, 7, 9, 11]),
    ("Major pentatonic", &[0, 2, 4, 7, 9]),
    ("Minor pentatonic", &[0, 3, 5, 7, 10]),
    ("Blues", &[0, 3, 5, 6, 7, 10]),
];
const INVALID_KEY: &str = "a key's root is 0 to 11, and its scale holds its root";
/// parts.h's Split::Kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitKind {
    Copy,
    LeftRight,
    MidSide,
    Bands,
    Ports,
}
impl SplitKind {
    pub fn named(name: &str) -> Option<Self> {
        SPLIT_KINDS.iter().position(|k| *k == name).map(|i| match i {
            0 => SplitKind::Copy,
            1 => SplitKind::LeftRight,
            2 => SplitKind::MidSide,
            3 => SplitKind::Bands,
            _ => SplitKind::Ports,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            SplitKind::Copy => "copy",
            SplitKind::LeftRight => "leftRight",
            SplitKind::MidSide => "midSide",
            SplitKind::Bands => "bands",
            SplitKind::Ports => "ports",
        }
    }
}
/// parts.h's Lane: a split's branch, its chain and Mix, and for a ports split the output port it starts at.
#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    pub chain: Vec<u32>,
    pub zones: Vec<NoteZone>,
    pub port: u32,
    pub level: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
}
impl Default for Lane {
    fn default() -> Self {
        Lane { chain: Vec::new(), zones: Vec::new(), port: 0, level: 1.0, pan: 0.0, mute: false, solo: false }
    }
}
/// parts.h's Split.
#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    pub id: u32,
    pub kind: SplitKind,
    pub splitter: u32,
    pub joiner: u32,
    pub lanes: Vec<Lane>,
}
/// parts.h's Send: a part's sound copied to a bus at a level.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Send {
    pub bus: u32,
    pub level: f64,
}
/// parts.h's PartMidiOut: the hardware outputs a part's notes select, and their channel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PartMidiOut {
    pub devices: Vec<DeviceRule>,
    pub channel: u8,
}
/// parts.h's PartSource: the library Sound and revision a part came from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartSource {
    pub sound: String,
    pub revision: String,
    pub name: String,
    pub modified: bool,
}
/// A group (RFC 0011): neighboring entries of one of the part's chains, shown as one box that opens into its contents,
/// with knobs of its own, each one of the part's controls. Layout only: every plugin in it plays, is saved and is
/// addressed as it is without the group.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    pub id: u32,
    pub name: String,
    pub entries: Vec<u32>,
    pub knobs: Vec<u32>,
}
/// parts.h's ChainPlace: where a chain edit applies, the part's own chain (split 0) or one lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChainPlace {
    pub split: u32,
    pub lane: u32,
}
/// Session::BusEntry: where sound sent to a bus enters it, and the Mix on the way.
#[derive(Clone, Debug)]
struct BusEntry {
    node: u32,
    port: u32,
    level: f64,
    pan: f64,
    mute: bool,
    split: u32,
    lane: u32,
    fader: bool,
    via: Vec<WireVia>,
    fixed: f64,
    fixed_mute: bool,
    faders: Vec<u32>,
}

/// parts.h's Part: an input, the chain of nodes it reaches in order, its splits, and where it plays.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: u32,
    pub name: String,
    pub input: PartInput,
    pub chain: Vec<u32>,
    pub splits: Vec<Split>,
    pub output: u32,
    pub level: f64,
    pub pan: f64,
    pub mute: bool,
    pub solo: bool,
    pub bus: u32,
    pub sends: Vec<Send>,
    pub from: PartSource,
    pub midi_out: PartMidiOut,
    pub key: Option<MusicalKey>, // its own key (RFC 0033); none: the Performance's
    pub groups: Vec<Group>,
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
    if input.part != 0 && input.kind != InputKind::Notes {
        return Err("only a part that plays notes takes them from another part".into());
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
#[derive(Clone)]
struct End {
    node: u32,
    audio: bool,
    notes: bool,
    port: u32,
    zones: Vec<NoteZone>,
    zoned: bool, // its zones come from the part's input or a lane, not the wire
    level: f64,
    pan: f64,
    mute: bool,
    split: u32,
    lane: u32,
}
impl Default for End {
    fn default() -> Self {
        End { node: 0, audio: false, notes: false, port: 0, zones: Vec::new(), zoned: false, level: 1.0, pan: 0.0, mute: false, split: 0, lane: 0 }
    }
}

/// parts.cpp's splitOf.
pub(super) fn split_of(p: &Part, id: u32) -> Result<&Split, String> {
    p.splits.iter().find(|s| s.id == id).ok_or_else(|| "unknown split".to_owned())
}
fn split_of_mut(p: &mut Part, id: u32) -> Result<&mut Split, String> {
    p.splits.iter_mut().find(|s| s.id == id).ok_or_else(|| "unknown split".to_owned())
}
/// parts.cpp's chainAt.
pub(super) fn chain_at(p: &mut Part, place: ChainPlace) -> Result<&mut Vec<u32>, String> {
    if place.split == 0 {
        return Ok(&mut p.chain);
    }
    let split = split_of_mut(p, place.split)?;
    split.lanes.get_mut(place.lane as usize).map(|l| &mut l.chain).ok_or_else(|| "unknown lane".to_owned())
}
/// parts.cpp's eachChain: the part's own chain and each lane's.
pub(super) fn each_chain_mut(p: &mut Part, mut f: impl FnMut(&mut Vec<u32>)) {
    f(&mut p.chain);
    for s in &mut p.splits {
        for l in &mut s.lanes {
            f(&mut l.chain);
        }
    }
}
/// parts.cpp's holds: whether any chain of the part holds the entry.
pub(super) fn holds(p: &Part, entry: u32) -> bool {
    p.chain.contains(&entry) || p.splits.iter().any(|s| s.lanes.iter().any(|l| l.chain.contains(&entry)))
}
/// Where a group's entries lie in a chain, first and last; none when it holds none of them.
pub(super) fn span(chain: &[u32], entries: &[u32]) -> Option<(usize, usize)> {
    Some((chain.iter().position(|e| entries.contains(e))?, chain.iter().rposition(|e| entries.contains(e))?))
}
/// Groups after an edit of the chains: each is again a run of one chain (a box put inside it joins it), one left with
/// nothing goes, one that would share a box with another before it goes, and a knob whose control is gone goes.
pub(super) fn fit_groups(parts: &mut [Part], controls: &[Macro]) {
    for p in parts.iter_mut().filter(|p| !p.groups.is_empty()) {
        let mut groups = std::mem::take(&mut p.groups);
        let mut taken = BTreeSet::new();
        groups.retain_mut(|g| {
            let chains = std::iter::once(&p.chain).chain(p.splits.iter().flat_map(|s| &s.lanes).map(|l| &l.chain));
            let Some(run) = chains.into_iter().find_map(|c| span(c, &g.entries).and_then(|(low, high)| c.get(low..=high))) else { return false };
            g.entries = run.to_vec();
            g.knobs.retain(|k| controls.iter().any(|m| m.id == *k && m.part == p.id));
            let free = !run.iter().any(|e| taken.contains(e));
            if free {
                taken.extend(run.iter().copied());
            }
            free
        });
        p.groups = groups;
    }
}
/// parts.cpp's forgetSplits: the splits in a chain that is leaving the part, and those inside them.
fn forget_splits(p: &mut Part, chain: &[u32]) -> Vec<Split> {
    let mut gone = Vec::new();
    for &entry in chain {
        if entry & SPLIT_MARK != 0 {
            let id = entry & !SPLIT_MARK;
            let Some(split) = p.splits.iter().find(|s| s.id == id).cloned() else { continue };
            for l in &split.lanes {
                let mut inner = forget_splits(p, &l.chain);
                gone.append(&mut inner);
            }
            p.splits.retain(|s| s.id != split.id);
            gone.push(split);
        }
    }
    gone
}
/// parts.cpp's checkLane.
fn check_lane(l: &Lane) -> Result<(), String> {
    if !l.level.is_finite() || l.level < 0.0 || !l.pan.is_finite() || !(-1.0..=1.0).contains(&l.pan) {
        return Err("invalid lane level or pan".into());
    }
    if l.zones.len() > ZONE_CAPACITY || l.zones.iter().any(|z| !z.valid()) {
        return Err("invalid or too many note zones".into());
    }
    Ok(())
}
/// parts.cpp's intersectZones: the two zone lists a note passes in turn, as one.
fn intersect_zones(first: &[NoteZone], then: &[NoteZone]) -> Vec<NoteZone> {
    let mut out = Vec::new();
    for a in first {
        for b in then {
            // b sees a's output: the key after a's transpose, the velocity after a's shaping.
            let mut z = *a;
            z.low_key = a.low_key.max((i32::from(b.low_key) - i32::from(a.transpose)).clamp(0, 127) as u8);
            z.high_key = a.high_key.min((i32::from(b.high_key) - i32::from(a.transpose)).clamp(0, 127) as u8);
            if a.fixed_velocity > 0.0 {
                if a.fixed_velocity < b.low_velocity || a.fixed_velocity > b.high_velocity {
                    continue;
                }
            } else {
                z.low_velocity = a.low_velocity.max(oscairn_engine_core::math::pow(b.low_velocity, 1.0 / a.curve));
                z.high_velocity = a.high_velocity.min(oscairn_engine_core::math::pow(b.high_velocity, 1.0 / a.curve));
            }
            z.channels = a.channels & b.channels;
            z.sources = a.sources & b.sources;
            // Both name the source's ports.
            z.ports = if a.ports == 0 || b.ports == 0 { a.ports | b.ports } else { a.ports & b.ports };
            if z.ports == 0 && a.ports != 0 {
                continue;
            }
            let transpose = i32::from(a.transpose) + i32::from(b.transpose);
            if !(-127..=127).contains(&transpose) {
                continue;
            }
            z.transpose = transpose as i8;
            if b.fixed_velocity > 0.0 {
                z.fixed_velocity = b.fixed_velocity;
            } else if a.fixed_velocity > 0.0 {
                z.fixed_velocity = oscairn_engine_core::math::pow(a.fixed_velocity, b.curve);
            } else {
                z.curve = (a.curve * b.curve).min(16.0); // the steepest one zone holds
            }
            if i32::from(a.high_key) < i32::from(b.low_key) - i32::from(a.transpose)
                || i32::from(a.low_key) > i32::from(b.high_key) - i32::from(a.transpose)
                || z.low_key > z.high_key
                || z.low_velocity > z.high_velocity
                || z.channels == 0
            {
                continue;
            }
            if z.valid() {
                out.push(z);
            }
        }
    }
    out
}
/// Session::busWays: the most ways from any bus to other buses, counted up to busVisits + 1.
pub(super) fn bus_ways(parts: &[Part]) -> usize {
    fn count(id: u32, parts: &[Part], ways: &mut BTreeMap<u32, usize>) -> usize {
        if let Some(&w) = ways.get(&id) {
            return w;
        }
        ways.insert(id, 0); // 0 while being worked out (a loop adds none)
        let mut n = 1usize;
        if let Some(p) = parts.iter().find(|p| p.id == id) {
            if p.bus != 0 {
                n = (n + count(p.bus, parts, ways)).min(BUS_VISITS + 1);
            }
            for s in &p.sends {
                n = (n + count(s.bus, parts, ways)).min(BUS_VISITS + 1);
            }
        }
        ways.insert(id, n);
        n
    }
    let mut ways = BTreeMap::new();
    let mut most = 0;
    for p in parts.iter().filter(|p| p.input.kind == InputKind::Bus) {
        most = most.max(count(p.id, parts, &mut ways));
    }
    most
}
/// Session::offMode's default for a node, from the parts and their buses (splitPaths' offModeOf).
fn off_mode_of(node: u32, parts: &[Part], off_modes: &BTreeMap<u32, OffMode>) -> OffMode {
    if let Some(&mode) = off_modes.get(&node) {
        return mode;
    }
    for part in parts {
        let lane = part.splits.iter().any(|s| s.lanes.iter().any(|l| l.chain.contains(&node)));
        if lane || part.chain.contains(&node) {
            if lane {
                return OffMode::Silent;
            }
            for other in parts {
                if other.id != part.id && (other.bus == part.id || other.sends.iter().any(|s| s.bus == part.id)) {
                    return OffMode::Silent;
                }
            }
            return OffMode::BypassTrails;
        }
    }
    OffMode::Silent // in no part: a user wire branch
}
/// Session::splitPaths: the entries one part's split walk visits, each as often as its ways reach it, counted up to
/// splitVisits + 1.
pub(super) fn split_paths(graph: &graph::Graph, parts: &[Part], disabled: &BTreeSet<u32>, off_modes: &BTreeMap<u32, OffMode>) -> usize {
    const CAP: usize = SPLIT_VISITS + 1;
    fn add(a: usize, b: usize) -> usize {
        if a >= CAP || b >= CAP || a > CAP - b { CAP } else { a + b }
    }
    fn mul(a: usize, b: usize) -> usize {
        if a != 0 && b != 0 && (a >= CAP || b >= CAP || a > CAP / b) { CAP } else { a * b }
    }
    struct Walk<'a> {
        graph: &'a graph::Graph,
        part: &'a Part,
        parts: &'a [Part],
        disabled: &'a BTreeSet<u32>,
        off_modes: &'a BTreeMap<u32, OffMode>,
        active: BTreeSet<u32>,
        aggregate: BTreeMap<u32, (usize, usize)>,
    }
    impl Walk<'_> {
        fn lanes(&mut self, id: u32) -> (usize, usize) {
            if let Some(&done) = self.aggregate.get(&id) {
                return done;
            }
            if !self.active.insert(id) {
                return (0, 0); // a loop adds none
            }
            let (mut ways, mut visits) = (0, 0);
            if let Some(split) = self.part.splits.iter().find(|s| s.id == id) {
                let chains: Vec<Vec<u32>> = split.lanes.iter().map(|l| l.chain.clone()).collect();
                for chain in &chains {
                    let (lw, lv) = self.walk(chain);
                    ways = add(ways, lw);
                    visits = add(visits, lv);
                }
            }
            self.active.remove(&id);
            self.aggregate.insert(id, (ways, visits));
            (ways, visits)
        }
        fn walk(&mut self, chain: &[u32]) -> (usize, usize) {
            let (mut ways, mut visits) = (1usize, 0usize);
            for &entry in chain {
                if entry & SPLIT_MARK == 0 {
                    visits = add(visits, ways);
                    if sends_only_lanes(self.graph, entry) {
                        continue;
                    }
                    ways = if self.disabled.contains(&entry) && off_mode_of(entry, self.parts, self.off_modes) != OffMode::Silent {
                        add(ways, 1)
                    } else {
                        1
                    };
                    continue;
                }
                let id = entry & !SPLIT_MARK;
                let Some(split) = self.part.splits.iter().find(|s| s.id == id) else { continue };
                let (kind, joiner) = (split.kind, split.joiner);
                let (lanes_ways, lane_visits) = self.lanes(id);
                let input = if kind == SplitKind::Copy { ways } else { add(ways, 1) };
                visits = add(visits, add(ways, mul(input, lane_visits)));
                ways = add(mul(input, lanes_ways), usize::from(joiner != 0));
            }
            (ways, visits)
        }
    }
    let mut most = 0;
    for part in parts {
        let mut w = Walk { graph, part, parts, disabled, off_modes, active: BTreeSet::new(), aggregate: BTreeMap::new() };
        let (ways, visits) = w.walk(&part.chain);
        most = most.max(add(visits, ways)); // the final loop over the chain's ends
        if most >= CAP {
            return CAP;
        }
    }
    most
}

impl Session {
    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    pub(super) fn find_part(&self, id: u32) -> Result<&Part, String> {
        self.parts.iter().find(|p| p.id == id).ok_or_else(|| "unknown part".to_owned())
    }



    /// Session::setPartLevel: the part's fader and mute, as live gains when its slot is live.
    pub fn set_part_level(&mut self, id: u32, level: f64, mute: bool) -> Result<(), String> {
        self.find_part(id)?;
        if !level.is_finite() || level < 0.0 {
            return Err("invalid part level".into());
        }
        let change = |s: &mut Session| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                p.level = level;
                p.mute = mute;
            }
        };
        if self.live_fader(id) {
            self.edit_faders(|s| { change(s); Ok(()) }, true)
        } else {
            self.edit_wires(|s| {
                change(s);
                s.build_parts()
            })
        }
    }

    /// Session::setPartPan: the part's pan, as live gains when its pan slots are live.
    pub fn set_part_pan(&mut self, id: u32, pan: f64) -> Result<(), String> {
        self.find_part(id)?;
        if !pan.is_finite() || !(-1.0..=1.0).contains(&pan) {
            return Err("pan is -1..1".into());
        }
        let change = |s: &mut Session| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                p.pan = pan;
            }
        };
        if self.live_pan(id) {
            self.edit_faders(|s| { change(s); Ok(()) }, true)
        } else {
            self.edit_wires(|s| {
                change(s);
                s.build_parts()
            })
        }
    }

    /// Session::setPartSolo: whether only this part and the parts around it are heard.
    pub fn set_part_solo(&mut self, id: u32, solo: bool) -> Result<(), String> {
        self.find_part(id)?;
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                p.solo = solo;
            }
            s.build_parts()
        })
    }

    /// Session::setPartName: the name shown by the part and its clients.
    pub fn set_part_name(&mut self, id: u32, name: &str) -> Result<(), String> {
        self.find_part(id)?;
        check_name("a part", name)?;
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                p.name = name.to_owned();
            }
            Ok(())
        })
    }

    /// Session::setPartInput: the part's note, audio, bus or no input.
    pub fn set_part_input(&mut self, id: u32, input: PartInput) -> Result<(), String> {
        self.find_part(id)?;
        check_input(&input)?;
        if input.kind == InputKind::Audio && channels_of(&self.graph, GRAPH_INPUT, input.port, false).is_none() {
            return Err("no such graph input port".into());
        }
        if input.part != 0 {
            self.find_part(input.part)?;
            if self.drives(id, input.part) {
                return Err("that would loop the part's notes into itself".into());
            }
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                p.input = input.clone();
            }
            s.build_parts()
        })
    }

    /// Session::setPartMidiOut: the part's MIDI output selector and channel.
    pub fn set_part_midi_out(&mut self, id: u32, midi_out: PartMidiOut) -> Result<(), String> {
        self.find_part(id)?;
        // parts.cpp:1128-1130: at most 16 valid device rules; channel 0 keeps each message's own, 1 to 16 selects one.
        if midi_out.devices.len() > 16 || midi_out.devices.iter().any(|r| !r.valid()) {
            return Err("invalid or too many device rules".into());
        }
        if midi_out.channel > 16 {
            return Err("a MIDI channel is 1 to 16, or 0 to keep each message's own".into());
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                p.midi_out = midi_out;
            }
            Ok(())
        })
    }

    /// The Performance's key (RFC 0033).
    pub fn key(&self) -> MusicalKey {
        self.key
    }
    /// Session::setKey: the parts' harmonies with it, staged.
    pub fn set_key(&mut self, key: MusicalKey) -> Result<(), String> {
        if !key.valid() {
            return Err(INVALID_KEY.to_owned());
        }
        self.key = key;
        let harmonies = self.harmonies(&self.parts, self.key);
        self.graph.set_harmonies(&harmonies).map_err(|r| r.0.to_owned())?;
        self.staged = true;
        Ok(())
    }

    /// Session::midiTaps: each part's MIDI out as graph taps: the note wires into its instruments (plugins taking notes and
    /// sending sound but no notes), or with none, the last plugin in its chain sending notes, else its input. Identical wires (layered
    /// lanes) send once.
    pub(super) fn midi_taps(&self) -> Vec<graph::MidiTap> {
        let mut taps: Vec<graph::MidiTap> = Vec::new();
        for part in self.parts.iter().filter(|p| !p.midi_out.devices.is_empty()) {
            let ports = resolve_devices(&part.midi_out.devices, &self.midi_outputs) & !1; // outputs are numbered from 1
            if ports == 0 {
                continue;
            }
            let mut chosen = DefaultHasher::new();
            part.midi_out.channel.hash(&mut chosen);
            for r in &part.midi_out.devices {
                (r.kind, r.matching, r.port, &r.pattern).hash(&mut chosen);
            }
            let destination = chosen.finish();
            let tap = |from: u32, zones: &[NoteZone]| graph::MidiTap {
                key: part.id,
                from,
                zones: zones.iter().map(NoteZone::engine).collect(),
                ports,
                channel: part.midi_out.channel,
                destination,
            };
            let first = taps.len();
            for w in self.wires.iter().filter(|w| w.owner == WireOwner::Part && w.part == part.id && w.kind == WireKind::Notes && w.connected) {
                if takes_notes(&self.graph, w.to) && !sends_notes(&self.graph, w.to) && sends_audio(&self.graph, w.to) {
                    let t = tap(w.from, &w.zones);
                    if !taps.iter().skip(first).any(|o| *o == t) {
                        taps.push(t);
                    }
                }
            }
            if taps.len() > first {
                continue;
            }
            let sends = |n: u32| n & SPLIT_MARK == 0 && n != GRAPH_INPUT && sends_notes(&self.graph, n);
            if let Some(last) = part.chain.iter().rev().copied().find(|&n| sends(n)) {
                taps.push(tap(last, &[]));
            } else if part.input.part != 0 {
                let zones = input_zones(&part.input, &self.midi_inputs, 0);
                taps.extend(self.note_senders(part.input.part).into_iter().map(|n| tap(n, &zones)));
            } else if part.input.kind == InputKind::Notes {
                taps.push(tap(GRAPH_INPUT, &input_zones(&self.input_for(part, &self.physical.assignments), &self.midi_inputs, 0)));
            }
        }
        taps
    }

    /// Session::harmonies: each part's harmony (RFC 0033), its key or the Performance's, for every plugin in its chain,
    /// with the chord held at its note input, through its zones.
    // Include every lane's plugins and a ports split's plugin, as Session::harmonies does.
    pub(super) fn harmonies(&self, parts: &[Part], key: MusicalKey) -> Vec<graph::Harmony> {
        parts
            .iter()
            .map(|part| {
                let k = part.key.unwrap_or(key);
                let input = part.input.kind == InputKind::Notes && part.input.part == 0;
                let zones = if input {
                    input_zones(&self.input_for(part, &self.physical.assignments), &self.midi_inputs, 0).iter().map(NoteZone::engine).collect()
                } else {
                    Vec::new()
                };
                let mut nodes: Vec<u32> = part.chain.iter().copied().filter(|&node| node & SPLIT_MARK == 0).collect();
                for split in &part.splits {
                    if split.kind == SplitKind::Ports && split.splitter & SPLIT_MARK == 0 {
                        nodes.push(split.splitter);
                    }
                    for lane in &split.lanes {
                        nodes.extend(lane.chain.iter().copied().filter(|&node| node & SPLIT_MARK == 0));
                    }
                }
                graph::Harmony { key: part.id, nodes, input, zones, root: k.root, scale: k.scale }
            })
            .collect()
    }
    /// Session::setPartKey: a part's own key, or none for the Performance's.
    pub fn set_part_key(&mut self, id: u32, key: Option<MusicalKey>) -> Result<(), String> {
        self.find_part(id)?;
        if key.is_some_and(|k| !k.valid()) {
            return Err(INVALID_KEY.to_owned());
        }
        self.edit_wires(|s| {
            for p in s.parts.iter_mut().filter(|p| p.id == id) {
                p.key = key;
            }
            Ok(())
        })
    }

    /// Session::addPart: a part playing to `output` (the first graph output when none), its chain empty.
    pub fn add_part(&mut self, name: &str, input: PartInput, output: Option<u32>) -> Result<u32, String> {
        let first = self.graph.output_ports().first().map(|p| p.id).ok_or("the graph has no audio outputs")?;
        check_input(&input)?;
        check_name("a part", name)?;
        check_room(self.parts.len() + 1, 0)?;
        if input.part != 0 {
            self.find_part(input.part)?;
        }
        let part = Part {
            id: self.next_part,
            name: name.to_owned(),
            input,
            chain: Vec::new(),
            splits: Vec::new(),
            output: output.unwrap_or(first),
            level: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            bus: 0,
            sends: Vec::new(),
            from: PartSource::default(),
            midi_out: PartMidiOut::default(),
            key: None,
            groups: Vec::new(),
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

    /// Session::findBus: a part that is a bus.
    pub(super) fn find_bus(&self, id: u32) -> Result<&Part, String> {
        let bus = self.find_part(id)?;
        if bus.input.kind != InputKind::Bus {
            return Err("not a bus".into());
        }
        Ok(bus)
    }

    /// Session::setPartOutput: a part plays to a graph output port, or through a bus.
    pub fn set_part_output(&mut self, id: u32, bus: u32, port: Option<u32>) -> Result<(), String> {
        self.find_part(id)?;
        if bus != 0 {
            self.find_bus(bus)?;
            if self.drives(bus, id) {
                return Err("that would loop the bus into itself".into());
            }
            let mut next = self.parts.clone();
            for p in &mut next {
                if p.id == id {
                    p.bus = bus;
                }
            }
            if bus_ways(&next) > BUS_VISITS {
                return Err("a bus would reach other buses by more than 256 ways".into());
            }
        }
        let output = port.or_else(|| self.graph.output_ports().first().map(|p| p.id)).ok_or("the graph has no audio outputs")?;
        if bus == 0 && channels_of(&self.graph, GRAPH_OUTPUT, output, true).is_none() {
            return Err("no such graph output port".into());
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                p.bus = bus;
                if bus == 0 {
                    p.output = output;
                }
            }
            s.build_parts()
        })
    }

    /// Session::setSend: a part's sound sent to a bus at a level, or the send removed when no level is given.
    pub fn set_send(&mut self, id: u32, bus: u32, level: Option<f64>) -> Result<(), String> {
        self.find_part(id)?;
        self.find_bus(bus)?;
        if let Some(level) = level {
            if !level.is_finite() || level < 0.0 {
                return Err("invalid send level".into());
            }
            if self.drives(bus, id) {
                return Err("that would loop the bus into itself".into());
            }
            let mut next = self.parts.clone();
            for p in &mut next {
                if p.id == id && !p.sends.iter().any(|s| s.bus == bus) {
                    p.sends.push(Send { bus, level });
                }
            }
            if bus_ways(&next) > BUS_VISITS {
                return Err("a bus would reach other buses by more than 256 ways".into());
            }
        }
        let existing = self.find_part(id)?.sends.iter().any(|send| send.bus == bus);
        if let Some(level) = level {
            if self.live_send(id, bus) && existing {
                // A send's level alone: its live gain, no plan; the views read the wires again for it.
                self.edit_faders(
                    |s| {
                        for p in s.parts.iter_mut().filter(|p| p.id == id) {
                            for send in p.sends.iter_mut().filter(|send| send.bus == bus) {
                                send.level = level;
                            }
                        }
                        Ok(())
                    },
                    true,
                )?;
                self.live_mute = true;
                return Ok(());
            }
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                if let Some(level) = level {
                    if let Some(send) = p.sends.iter_mut().find(|s| s.bus == bus) {
                        send.level = level;
                    } else {
                        p.sends.push(Send { bus, level });
                    }
                } else {
                    p.sends.retain(|s| s.bus != bus);
                    s.drop_send_targets();
                }
            }
            s.build_parts()
        })
    }

    /// Session::removePart: the part and its own wires; its plugins stay in the graph.
    pub fn remove_part(&mut self, id: u32) -> Result<(), String> {
        self.find_part(id)?;
        let main = self.graph.output_ports().first().map(|p| p.id).ok_or("the graph has no audio outputs")?;
        self.edit_wires(|s| {
            s.parts.retain(|p| p.id != id);
            s.wires.retain(|w| !(w.owner == WireOwner::Part && w.part == id));
            s.forget_part_controls(id); // its controls go with it, and every target on them
            s.scenes.forget_part(id);
            s.physical.assignments.retain(|o| o.part != id);
            // Parts that played through a removed bus play to the main output; their sends to it end.
            for p in &mut s.parts {
                if p.bus == id {
                    p.bus = 0;
                    p.output = main;
                }
                p.sends.retain(|send| send.bus != id);
                // One it sent its notes to plays none: the keyboard must not start to play an accompaniment's part.
                if p.input.part == id {
                    (p.input.kind, p.input.part) = (InputKind::None, 0);
                }
            }
            s.drop_send_targets(); // its own sends' and those into it
            s.build_parts()
        })?;
        self.controller.invalidate();
        Ok(())
    }

    /// Session::insertIntoPart: a node into the part's chain at `index` (its length appends).
    pub fn insert_into_part(&mut self, id: u32, index: u32, node: u32, place: ChainPlace) -> Result<(), String> {
        if node & SPLIT_MARK != 0 || !self.graph.contains(node) {
            return Err("unknown node".into());
        }
        if self.split_node(node, false) {
            return Err("the node belongs to a split".into());
        }
        let part = self.find_part(id)?;
        let size = if place.split == 0 { part.chain.len() } else { split_of(part, place.split)?.lanes.get(place.lane as usize).map(|l| l.chain.len()).ok_or("unknown lane")? };
        let index = index as usize;
        if index > size {
            return Err("chain position out of range".into());
        }
        // A node belongs to one part (RFC 0011): in two, it would play twice and both would own it.
        if self.parts.iter().any(|p| holds(p, node)) {
            return Err("the node is already in a part".into());
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                chain_at(p, place)?.insert(index, node);
            }
            s.build_parts()
        })
    }

    /// Session::removeFromPart: a node out of the part's chains; it stays in the graph.
    pub fn remove_from_part(&mut self, id: u32, node: u32) -> Result<(), String> {
        let part = self.find_part(id)?;
        if node & SPLIT_MARK != 0 || !holds(part, node) {
            return Err("the node is not in this part".into());
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                each_chain_mut(p, |c| c.retain(|&n| n != node));
            }
            s.build_parts()
        })
    }

    /// Session::movePartNode: the chain's `count` entries at `from` moved to begin at `to`. One leaving its group's
    /// place in the chain leaves the group; a group moves whole.
    pub fn move_part_node(&mut self, id: u32, from: u32, to: u32, count: u32, place: ChainPlace) -> Result<(), String> {
        let part = self.find_part(id)?;
        let size = if place.split == 0 { part.chain.len() } else { split_of(part, place.split)?.lanes.get(place.lane as usize).map(|l| l.chain.len()).ok_or("unknown lane")? };
        let (from, to, count) = (from as usize, to as usize, count as usize);
        if count == 0 || count > size || from > size - count || to > size - count {
            return Err("chain position out of range".into());
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                let c = chain_at(p, place)?;
                let was = c.clone();
                let moved: Vec<u32> = c.drain(from..from + count).collect();
                c.splice(to..to, moved.iter().copied());
                for g in &mut p.groups {
                    let Some((low, high)) = span(&was, &g.entries) else { continue };
                    if from <= low && high < from + count {
                        continue; // moved whole
                    }
                    if to < low || to + count - 1 > high {
                        g.entries.retain(|e| !moved.contains(e));
                    }
                }
                let now = chain_at(p, place)?.clone();
                let mut runs: Vec<(usize, usize)> = p.groups.iter().filter_map(|g| span(&now, &g.entries)).collect();
                runs.sort_unstable();
                if runs.iter().zip(runs.iter().skip(1)).any(|(a, b)| b.0 <= a.1) {
                    return Err("a group does not go inside another".into());
                }
            }
            s.build_parts()
        })
    }

    /// Session::splitNode: a split's Split or Join node, or a ports split's plugin; modes: only those its kind sets.
    pub(super) fn split_node(&self, node: u32, modes: bool) -> bool {
        self.parts.iter().any(|p| {
            p.splits
                .iter()
                .any(|s| node != 0 && (s.splitter == node || s.joiner == node) && !(modes && s.kind == SplitKind::Ports))
        })
    }

    /// Session::hasOutput: whether a node has the audio output port.
    fn has_output(&self, node: u32, port: u32) -> bool {
        self.graph.node(node).is_some_and(|n| n.host.ports(false, |p| p.iter().any(|p| p.id == port)))
    }

    /// Session::dropSplitNodes: a split's own Split and Join nodes leave the graph; a ports split's plugin stays.
    fn drop_split_nodes(&mut self, split: &Split) {
        if split.kind == SplitKind::Ports {
            return;
        }
        for node in [split.splitter, split.joiner] {
            if node != 0 {
                self.wires.retain(|w| w.from != node && w.to != node);
                self.drop_node(node);
            }
        }
    }

    /// Session::addSplit: a split into the part's chain at `index`.
    pub fn add_split(
        &mut self,
        id: u32,
        index: u32,
        place: ChainPlace,
        kind: SplitKind,
        splitter: u32,
        joiner: u32,
    ) -> Result<u32, String> {
        let part = self.find_part(id)?;
        let size = if place.split == 0 { part.chain.len() } else { split_of(part, place.split)?.lanes.get(place.lane as usize).map(|l| l.chain.len()).ok_or("unknown lane")? };
        if index as usize > size {
            return Err("chain position out of range".into());
        }
        let plugin_of = |node: u32| -> String {
            self.graph.node(node).map(|n| n.host.descriptor(|d| d.id.to_string_lossy().into_owned())).unwrap_or_default()
        };
        let free = |node: u32| -> bool { !self.split_node(node, false) && !self.parts.iter().any(|p| holds(p, node)) };
        let joins = matches!(kind, SplitKind::LeftRight | SplitKind::MidSide);
        let mut lanes = vec![Lane::default(), Lane::default()];
        if kind == SplitKind::Ports {
            let outputs = self
                .graph
                .node(splitter)
                .map(|n| n.host.ports(false, |p| p.iter().map(|p| p.id).collect::<Vec<_>>()))
                .unwrap_or_default();
            if splitter == 0
                || joiner != 0
                || !self.graph.contains(splitter)
                || splitter == GRAPH_INPUT
                || splitter == GRAPH_OUTPUT
                || !free(splitter)
                || outputs.len() < 2
            {
                return Err("a ports split needs a plugin in no part with several audio outputs, and no Join node".into());
            }
            lanes = outputs.into_iter().take(16).map(|port| Lane { port, ..Lane::default() }).collect();
        } else if if kind == SplitKind::Copy {
            splitter != 0 || joiner != 0
        } else {
            plugin_of(splitter) != SPLIT_PLUGIN
                || !free(splitter)
                || (if joins { plugin_of(joiner) != JOIN_PLUGIN || !free(joiner) || joiner == splitter } else { joiner != 0 })
        } {
            return Err("this kind of split needs its own Split node, and a Join node for left/right and mid/side".into());
        }
        let mut split = 1u32;
        for s in &part.splits {
            split = split.max(s.id + 1);
        }
        if split >= SPLIT_MARK {
            return Err("too many splits".into());
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                chain_at(p, place)?.insert(index as usize, SPLIT_MARK | split);
                p.splits.push(Split { id: split, kind, splitter, joiner, lanes });
            }
            s.build_parts()
        })?;
        // The nodes' modes (plugins/splitters): Split 0 left/right, 1 mid/side, 2 bands, with the band count; Join likewise, 2 a sum.
        if splitter != 0 && kind != SplitKind::Ports {
            let _ = self.apply_parameter(splitter, 1, if kind == SplitKind::LeftRight { 0.0 } else if kind == SplitKind::MidSide { 1.0 } else { 2.0 });
            let _ = self.apply_parameter(splitter, 2, 2.0);
        }
        if joiner != 0 {
            let _ = self.apply_parameter(joiner, 1, if kind == SplitKind::LeftRight { 0.0 } else { 1.0 });
        }
        Ok(split)
    }

    /// Session::removeSplit: the split's lanes join into its first lane (its plugin stays for a ports split).
    pub fn remove_split(&mut self, id: u32, split: u32) -> Result<(), String> {
        split_of(self.find_part(id)?, split)?;
        self.edit_wires(|s| {
            let mut p = s.find_part(id)?.clone();
            let removed = split_of(&p, split)?.clone();
            let lanes = removed.lanes.clone();
            for lane in lanes.iter().skip(1) {
                for gone in forget_splits(&mut p, &lane.chain) {
                    s.drop_split_nodes(&gone);
                }
            }
            s.drop_split_nodes(&removed);
            p.splits.retain(|x| x.id != split);
            let mut kept = lanes.first().map(|l| l.chain.clone()).unwrap_or_default();
            if removed.kind == SplitKind::Ports {
                kept.insert(0, removed.splitter); // its plugin stays in the part
            }
            let mark = SPLIT_MARK | split;
            each_chain_mut(&mut p, |c| {
                if let Some(at) = c.iter().position(|&x| x == mark) {
                    c.splice(at..=at, kept.iter().copied());
                }
            });
            if let Some(slot) = s.parts.iter_mut().find(|x| x.id == id) {
                *slot = p;
            }
            s.build_parts()
        })
    }

    /// Session::addLane: a lane added to a split, for a ports split the first output port without one.
    pub fn add_lane(&mut self, id: u32, split: u32) -> Result<u32, String> {
        let part = self.find_part(id)?;
        let s = split_of(part, split)?;
        if matches!(s.kind, SplitKind::LeftRight | SplitKind::MidSide) {
            return Err("left/right and mid/side splits have two lanes".into());
        }
        if s.lanes.len() >= if s.kind == SplitKind::Bands { 4 } else { 16 } {
            return Err(if s.kind == SplitKind::Bands { "at most 4 bands" } else { "at most 16 lanes" }.into());
        }
        let mut added = Lane::default();
        if s.kind == SplitKind::Ports {
            let ports = self
                .graph
                .node(s.splitter)
                .map(|n| n.host.ports(false, |p| p.iter().map(|p| p.id).collect::<Vec<_>>()))
                .unwrap_or_default();
            let free = ports.iter().find(|&&port| !s.lanes.iter().any(|l| l.port == port)).copied();
            added.port = free.ok_or("every output port has its lane")?;
        }
        let kind = s.kind;
        let splitter = s.splitter;
        let mut lane = 0u32;
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                let lanes = &mut split_of_mut(p, split)?.lanes;
                lane = lanes.len() as u32;
                lanes.push(added);
            }
            s.build_parts()
        })?;
        if kind == SplitKind::Bands {
            let _ = self.apply_parameter(splitter, 2, f64::from(lane + 1));
        }
        Ok(lane)
    }

    /// Session::removeLane: a lane removed; a copy split's last lane takes the split with it.
    pub fn remove_lane(&mut self, id: u32, split: u32, lane: u32) -> Result<(), String> {
        let part = self.find_part(id)?;
        let s = split_of(part, split)?;
        if lane as usize >= s.lanes.len() {
            return Err("unknown lane".into());
        }
        if if s.kind == SplitKind::Ports { s.lanes.len() <= 1 } else { s.kind != SplitKind::Copy && s.lanes.len() <= 2 } {
            return Err(if s.kind == SplitKind::Ports {
                "a ports split keeps a lane; remove the split instead"
            } else {
                "this split keeps at least two lanes; remove the split instead"
            }
            .into());
        }
        let (kind, splitter) = (s.kind, s.splitter);
        self.edit_wires(|s| {
            let mut p = s.find_part(id)?.clone();
            let chain = split_of(&p, split)?.lanes.get(lane as usize).ok_or_else(|| "unknown lane".to_owned())?.chain.clone();
            for gone in forget_splits(&mut p, &chain) {
                s.drop_split_nodes(&gone);
            }
            let lanes = &mut split_of_mut(&mut p, split)?.lanes;
            lanes.remove(lane as usize);
            if lanes.is_empty() {
                p.splits.retain(|x| x.id != split);
                let mark = SPLIT_MARK | split;
                each_chain_mut(&mut p, |c| c.retain(|&x| x != mark));
            }
            if let Some(slot) = s.parts.iter_mut().find(|x| x.id == id) {
                *slot = p;
            }
            s.build_parts()
        })?;
        if kind == SplitKind::Bands {
            let len = self.find_part(id).and_then(|p| split_of(p, split)).map(|s| s.lanes.len())?;
            let _ = self.apply_parameter(splitter, 2, len as f64);
        }
        Ok(())
    }

    /// Session::setLane: a lane's Mix and zones.
    pub fn set_lane(&mut self, id: u32, split: u32, lane: u32, settings: &Lane) -> Result<(), String> {
        check_lane(settings)?;
        let part = self.find_part(id)?;
        if lane as usize >= split_of(part, split)?.lanes.len() {
            return Err("unknown lane".into());
        }
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == id) {
                let l = split_of_mut(p, split)?.lanes.get_mut(lane as usize).ok_or_else(|| "unknown lane".to_owned())?;
                l.zones = settings.zones.clone();
                l.level = settings.level;
                l.pan = settings.pan;
                l.mute = settings.mute;
                l.solo = settings.solo;
            }
            s.build_parts()
        })
    }

    /// parts.lane's read of a lane, for the fields the request leaves out; none when it does not exist.
    pub fn lane_settings(&self, id: u32, split: u32, lane: u32) -> Option<Lane> {
        self.find_part(id).ok().and_then(|p| split_of(p, split).ok()).and_then(|s| s.lanes.get(lane as usize)).cloned()
    }

    /// Whether part `from`'s sound or notes can reach part `to`.
    fn drives(&self, from: u32, to: u32) -> bool {
        let mut pending = vec![from];
        let mut seen = BTreeSet::new();
        while let Some(at) = pending.pop() {
            if at == to {
                return true;
            }
            if !seen.insert(at) {
                continue;
            }
            if let Some(p) = self.parts.iter().find(|p| p.id == at) {
                pending.extend(p.sends.iter().map(|s| s.bus));
                pending.extend((p.bus != 0).then_some(p.bus));
            }
            pending.extend(self.parts.iter().filter(|p| p.input.part == at).map(|p| p.id));
        }
        false
    }

    /// The plugins that send a part's notes on to the parts that play from it: the last in its chain that sends any, in each
    /// lane of a split; past one switched off that lets things by, what comes before it too.
    fn note_senders(&self, id: u32) -> Vec<u32> {
        fn gather(s: &Session, part: &Part, chain: &[u32], out: &mut Vec<u32>) -> bool {
            for &entry in chain.iter().rev() {
                let found = if entry & SPLIT_MARK == 0 {
                    s.sends_on(entry, out)
                } else if let Ok(split) = split_of(part, entry & !SPLIT_MARK) {
                    let mut found = false;
                    for lane in &split.lanes {
                        found |= gather(s, part, &lane.chain, out);
                    }
                    found || (split.kind == SplitKind::Ports && s.sends_on(split.splitter, out))
                } else {
                    false
                };
                if found {
                    return true;
                }
            }
            false
        }
        let mut out = Vec::new();
        if let Ok(part) = self.find_part(id) {
            gather(self, part, &part.chain, &mut out);
        }
        out
    }
    /// note_senders' step: `node` added when it sends notes; whether nothing before it is heard.
    fn sends_on(&self, node: u32, out: &mut Vec<u32>) -> bool {
        if !sends_notes(&self.graph, node) {
            return false;
        }
        out.push(node);
        !self.disabled.contains(&node) || self.off_mode(node) == OffMode::Silent
    }

    /// Session::feeds: whether sound from part `from` can reach part `to` through outputs and sends.
    fn feeds(&self, from: u32, to: u32) -> bool {
        let mut pending = vec![from];
        let mut seen = BTreeSet::new();
        while let Some(at) = pending.pop() {
            if at == to {
                return true;
            }
            if !seen.insert(at) {
                continue;
            }
            let Some(p) = self.parts.iter().find(|p| p.id == at) else { return false };
            for s in p.sends.iter().rev() {
                pending.push(s.bus);
            }
            if p.bus != 0 {
                pending.push(p.bus);
            }
        }
        false
    }

    /// Session::buildParts: every part's own wires built again.
    pub(super) fn build_parts(&mut self) -> Result<(), String> {
        if split_paths(&self.graph, &self.parts, &self.disabled, &self.off_modes) > SPLIT_VISITS {
            return Err("a part's splits would make more than 4096 paths".into());
        }
        for part in self.parts.clone() {
            self.build_part(&part)?;
        }
        Ok(())
    }

    /// Session::heard: not silenced by another part's solo.
    fn heard(&self, part: &Part) -> bool {
        if !self.parts.iter().any(|q| q.solo) {
            return true;
        }
        self.parts.iter().any(|q| q.solo && (self.feeds(part.id, q.id) || self.feeds(q.id, part.id)))
    }

    /// Session::busEntries: where sound sent to a bus enters it, and the Mix on the way.
    fn bus_entries(&self, id: u32) -> Result<Vec<BusEntry>, String> {
        let mut visits = 0;
        self.bus_entries_inner(id, &mut visits)
    }
    fn bus_entries_inner(&self, id: u32, visits: &mut usize) -> Result<Vec<BusEntry>, String> {
        *visits += 1;
        if *visits > BUS_VISITS {
            return Ok(Vec::new());
        }
        let bus = self.find_part(id)?;
        let mut split_steps = 0;
        self.bus_reach(bus, &bus.chain, visits, &mut split_steps)
    }
    fn bus_reach(&self, bus: &Part, rest: &[u32], visits: &mut usize, split_steps: &mut usize) -> Result<Vec<BusEntry>, String> {
        *split_steps += 1;
        if *split_steps > SPLIT_VISITS {
            return Ok(Vec::new());
        }
        for (i, &entry) in rest.iter().enumerate() {
            if entry & SPLIT_MARK == 0 {
                // An off box does what its OffMode says (issue 477): silent, nothing enters the bus at all;
                // bypass, what reached it goes on past it to the next box.
                if self.disabled.contains(&entry) {
                    if self.off_mode(entry) == OffMode::Silent {
                        return Ok(Vec::new());
                    }
                    continue;
                }
                if takes_audio(&self.graph, entry) {
                    return Ok(vec![BusEntry {
                        node: entry,
                        port: main_port(&self.graph, entry, true)?,
                        level: 1.0,
                        pan: 0.0,
                        mute: false,
                        split: 0,
                        lane: 0,
                        fader: false,
                        via: Vec::new(),
                        fixed: 1.0,
                        fixed_mute: false,
                        faders: Vec::new(),
                    }]);
                }
                continue;
            }
            let split = split_of(bus, entry & !SPLIT_MARK)?;
            if split.kind == SplitKind::Ports {
                if takes_audio(&self.graph, split.splitter) {
                    return Ok(vec![BusEntry {
                        node: split.splitter,
                        port: main_port(&self.graph, split.splitter, true)?,
                        level: 1.0,
                        pan: 0.0,
                        mute: false,
                        split: 0,
                        lane: 0,
                        fader: false,
                        via: Vec::new(),
                        fixed: 1.0,
                        fixed_mute: false,
                        faders: Vec::new(),
                    }]);
                }
                continue;
            }
            if split.splitter != 0 {
                return Ok(vec![BusEntry {
                    node: split.splitter,
                    port: main_port(&self.graph, split.splitter, true)?,
                    level: 1.0,
                    pan: 0.0,
                    mute: false,
                    split: 0,
                    lane: 0,
                    fader: false,
                    via: Vec::new(),
                    fixed: 1.0,
                    fixed_mute: false,
                    faders: Vec::new(),
                }]);
            }
            let solo = split.lanes.iter().any(|l| l.solo);
            let mut out = Vec::new();
            for (k, lane) in split.lanes.iter().enumerate() {
                let mut sequence = lane.chain.clone();
                sequence.extend_from_slice(rest.get(i + 1..).unwrap_or(&[]));
                for mut x in self.bus_reach(bus, &sequence, visits, split_steps)? {
                    x.level *= lane.level;
                    x.pan = (x.pan + lane.pan).clamp(-1.0, 1.0);
                    x.mute = x.mute || lane.mute || (solo && !lane.solo);
                    x.fixed *= lane.level;
                    x.fixed_mute = x.fixed_mute || lane.mute || (solo && !lane.solo);
                    for v in &mut x.via {
                        v.level *= lane.level;
                        v.pan = (v.pan + lane.pan).clamp(-1.0, 1.0);
                        v.mute = v.mute || lane.mute || (solo && !lane.solo);
                        v.fixed *= lane.level;
                        v.fixed_mute = v.fixed_mute || lane.mute || (solo && !lane.solo);
                    }
                    if x.split == 0 {
                        x.split = split.id;
                        x.lane = k as u32;
                    }
                    out.push(x);
                }
            }
            return Ok(out);
        }
        // No box: the sound goes on, through the bus's own fader, pan and mute, and into the buses it sends to.
        let mut out = if bus.bus != 0 {
            self.bus_entries_inner(bus.bus, visits)?
        } else {
            vec![BusEntry {
                node: GRAPH_OUTPUT,
                port: bus.output,
                level: 1.0,
                pan: 0.0,
                mute: false,
                split: 0,
                lane: 0,
                fader: false,
                via: Vec::new(),
                fixed: 1.0,
                fixed_mute: false,
                faders: Vec::new(),
            }]
        };
        let mute = bus.mute || !self.heard(bus);
        let unheard = !self.heard(bus);
        let here = WireVia { bus: bus.id, level: bus.level, pan: bus.pan, mute, faders: 1, fixed: 1.0, unsent: 1.0, fixed_mute: unheard };
        for x in &mut out {
            x.level *= bus.level;
            x.pan = (x.pan + bus.pan).clamp(-1.0, 1.0);
            x.mute = x.mute || mute;
            x.fader = true;
            x.fixed_mute = x.fixed_mute || !self.heard(bus);
            x.faders.insert(0, bus.id); // its level and mute are its live gain's
            for v in &mut x.via {
                v.level *= bus.level;
                v.pan = (v.pan + bus.pan).clamp(-1.0, 1.0);
                v.mute = v.mute || mute;
                v.faders += 1;
                v.fixed_mute = v.fixed_mute || unheard;
            }
            x.via.insert(0, here);
        }
        for send in &bus.sends {
            for mut x in self.bus_entries_inner(send.bus, visits)? {
                x.level *= bus.level * send.level;
                x.mute = x.mute || mute;
                x.fader = true;
                x.fixed *= send.level;
                x.fixed_mute = x.fixed_mute || !self.heard(bus);
                x.faders.insert(0, bus.id);
                for v in &mut x.via {
                    v.level *= bus.level * send.level;
                    v.mute = v.mute || mute;
                    v.faders += 1;
                    v.fixed *= send.level;
                    v.fixed_mute = v.fixed_mute || unheard;
                }
                x.via.insert(0, here);
                out.push(x);
            }
        }
        Ok(out)
    }

    /// parts.cpp's add: a part's wire, keeping the Mix settings of the wire it replaces.
    fn add_wire(&mut self, previous: &[Wire], part_id: u32, mut w: Wire, keep_zones: bool) -> usize {
        (w.owner, w.part, w.id) = (WireOwner::Part, part_id, self.next_wire);
        self.next_wire += 1;
        if let Some(p) = previous.iter().find(|p| (p.kind, p.from, p.to, p.from_port, p.to_port) == (w.kind, w.from, w.to, w.from_port, w.to_port)) {
            (w.level, w.pan, w.mute, w.solo, w.enabled, w.connected) = (p.level, p.pan, p.mute, p.solo, p.enabled, p.connected);
            if keep_zones {
                w.zones = p.zones.clone();
            }
        }
        let at = self.wires.len();
        self.wires.push(w);
        at
    }
    /// parts.cpp's audioWire: an audio wire from an End, carrying its split lane's Mix when it comes from one.
    fn audio_wire(&mut self, previous: &[Wire], part_id: u32, e: &End, to: u32, to_port: u32) -> usize {
        let w = Wire { from: e.node, from_port: e.port, to, to_port, ..Wire::default() };
        let at = self.add_wire(previous, part_id, w, false);
        if e.split != 0 {
            if let Some(w) = self.wires.get_mut(at) {
                (w.level, w.pan, w.mute, w.solo, w.split, w.lane) = (e.level, e.pan, e.mute, false, e.split, e.lane);
            }
        }
        at
    }
    /// parts.cpp's merge: two ways to one place are one wire, as scenes, undo and turning a wire off know it.
    fn merge_wire(&mut self, part_id: u32) {
        let Some(last_wire) = self.wires.last() else { return };
        let w = last_wire.clone();
        let same_pos = self.wires.get(..self.wires.len() - 1).unwrap_or(&[]).iter().position(|x| {
            x.owner == WireOwner::Part
                && x.part == part_id
                && x.kind == WireKind::Audio
                && x.from == w.from
                && x.from_port == w.from_port
                && x.to == w.to
                && x.to_port == w.to_port
                && x.send == w.send
                && x.split == w.split
                && x.lane == w.lane
                && x.fader == w.fader
        });
        let Some(at) = same_pos else { return };
        let Some(same) = self.wires.get_mut(at) else { return };
        let a = if same.mute { 0.0 } else { same.level };
        let b = if w.mute { 0.0 } else { w.level };
        if a + b > 0.0 {
            same.pan = (same.pan * a + w.pan * b) / (a + b);
            same.share = (same.share * a + w.share * b) / (a + b);
        }
        same.level = if same.mute == w.mute { same.level + w.level } else { a + b };
        same.mute = same.mute && w.mute;
        if same.live && w.live && same.faders == w.faders {
            let x = if same.fixed_mute { 0.0 } else { same.fixed };
            let y = if w.fixed_mute { 0.0 } else { w.fixed };
            same.fixed = if same.fixed_mute == w.fixed_mute { same.fixed + w.fixed } else { x + y };
            same.unsent = if same.fixed_mute == w.fixed_mute {
                same.unsent + w.unsent
            } else {
                (if same.fixed_mute { 0.0 } else { same.unsent }) + (if w.fixed_mute { 0.0 } else { w.unsent })
            };
            same.fixed_mute = same.fixed_mute && w.fixed_mute;
        } else {
            // Two ways through different faders cannot share one live gain: baked, and those faders compile plans.
            same.live = false;
            for f in &w.faders {
                if !same.faders.contains(f) {
                    same.faders.push(*f);
                }
            }
        }
        same.via.extend(w.via.iter().copied());
        self.wires.pop();
    }

    /// buildPart's into: a box's incoming wires and where its sound and notes reach the next entry.
    fn enter_node(&mut self, part_id: u32, node: u32, ends: Vec<End>, previous: &[Wire]) -> Result<Vec<End>, String> {
        for e in &ends {
            if e.audio && takes_audio(&self.graph, node) {
                let to_port = main_port(&self.graph, node, true)?;
                self.audio_wire(previous, part_id, e, node, to_port);
            }
            if e.notes && takes_notes(&self.graph, node) {
                let w = Wire { kind: WireKind::Notes, from: e.node, to: node, zones: e.zones.clone(), ..Wire::default() };
                self.add_wire(previous, part_id, w, !e.zoned);
            }
        }
        if sends_only_lanes(&self.graph, node) {
            return Ok(ends);
        }
        let (audio, notes) = (sends_audio(&self.graph, node), sends_notes(&self.graph, node));
        let port = if audio { main_port(&self.graph, node, false)? } else { 0 };
        let next = End { node, audio, notes, port, ..End::default() };
        // An off plugin does what its OffMode says (issue 477): what reached it passes around it (with its tail
        // ringing out on top, or cut at once by compile), or nothing does.
        if self.disabled.contains(&node) {
            if self.off_mode(node) == OffMode::Silent {
                return Ok(vec![next]);
            }
            let mut on = ends;
            on.push(next);
            return Ok(on);
        }
        Ok(vec![next])
    }

    /// buildPart's walk: the chain's entries, through each split's lanes and joining after them.
    fn walk_part(&mut self, part: &Part, chain: &[u32], mut ends: Vec<End>, previous: &[Wire], visits: &mut usize) -> Result<Vec<End>, String> {
        for &entry in chain {
            *visits += ends.len();
            if *visits > SPLIT_VISITS {
                return Ok(Vec::new());
            }
            if entry & SPLIT_MARK == 0 {
                ends = self.enter_node(part.id, entry, ends, previous)?;
                continue;
            }
            let split = split_of(part, entry & !SPLIT_MARK)?;
            let solo = split.lanes.iter().any(|l| l.solo);
            // A ports split's plugin takes the notes and sound as a box in the chain; each lane starts at its port.
            // What passes the plugin switched off goes on in the first lane.
            let played = if split.kind == SplitKind::Ports { self.enter_node(part.id, split.splitter, ends.clone(), previous)? } else { Vec::new() };
            // Kinds with a Split node: the sound goes into it, and each lane's sound starts at one of its outputs.
            if split.splitter != 0 && split.kind != SplitKind::Ports {
                let mut sound = ends.clone();
                for e in &mut sound {
                    e.notes = false;
                }
                self.enter_node(part.id, split.splitter, sound, previous)?;
            }
            let mut joined = Vec::new();
            let outputs = self
                .graph
                .node(split.splitter)
                .map(|n| n.host.ports(false, |p| p.iter().map(|p| p.id).collect::<Vec<_>>()))
                .unwrap_or_default();
            let inputs = self
                .graph
                .node(split.joiner)
                .map(|n| n.host.ports(true, |p| p.iter().map(|p| p.id).collect::<Vec<_>>()))
                .unwrap_or_default();
            for (i, lane) in split.lanes.iter().enumerate() {
                let mut input = if split.kind == SplitKind::Ports { Vec::new() } else { ends.clone() };
                for mut e in played.clone() {
                    if e.node == split.splitter {
                        e.port = lane.port;
                        e.audio = e.audio && self.has_output(split.splitter, lane.port); // a port the plugin no longer has: silent
                    } else if i != 0 {
                        continue;
                    }
                    input.push(e);
                }
                for e in &mut input {
                    e.zoned = true;
                    if split.splitter != 0 && split.kind != SplitKind::Ports {
                        e.audio = false;
                    }
                    if e.notes && !lane.zones.is_empty() {
                        e.zones = if e.zones.is_empty() { lane.zones.clone() } else { intersect_zones(&e.zones, &lane.zones) };
                        if e.zones.is_empty() {
                            e.notes = false; // no note gets through both
                        }
                    }
                }
                if split.splitter != 0 && split.kind != SplitKind::Ports {
                    let port = *outputs.get(i).ok_or("no split output port")?;
                    input.retain(|e| e.notes);
                    input.push(End { node: split.splitter, audio: true, port, ..End::default() });
                }
                for mut out in self.walk_part(part, &lane.chain, input, previous, visits)? {
                    out.level *= lane.level;
                    out.pan = (out.pan + lane.pan).clamp(-1.0, 1.0);
                    out.mute = out.mute || lane.mute || (solo && !lane.solo);
                    if out.split == 0 {
                        out.split = split.id;
                        out.lane = i as u32;
                    }
                    if split.joiner != 0 && out.audio {
                        let port = *inputs.get(i).ok_or("no join input port")?;
                        self.audio_wire(previous, part.id, &out, split.joiner, port);
                        out.audio = false;
                    }
                    if out.audio || out.notes {
                        joined.push(out);
                    }
                    if *visits + joined.len() > SPLIT_VISITS {
                        return Ok(Vec::new());
                    }
                }
            }
            if split.joiner != 0 {
                let mut j = End { node: split.joiner, audio: sends_audio(&self.graph, split.joiner), ..End::default() };
                if j.audio {
                    j.port = main_port(&self.graph, split.joiner, false)?;
                }
                joined.push(j);
            }
            ends = joined;
        }
        Ok(ends)
    }

    /// Session::buildPart: the part's own wires built again: its input into the first box, box to box, through each
    /// split's lanes and joining after them, the last boxes to its output or bus, and its sends.
    pub(super) fn build_part(&mut self, part: &Part) -> Result<(), String> {
        let mut previous = Vec::new();
        self.wires.retain(|w| {
            let own = w.owner == WireOwner::Part && w.part == part.id;
            if own {
                previous.push(w.clone());
            }
            !own
        });
        let input = End {
            node: GRAPH_INPUT,
            audio: part.input.kind == InputKind::Audio,
            notes: part.input.kind == InputKind::Notes,
            port: part.input.port,
            zones: input_zones(&self.input_for(part, &self.physical.assignments), &self.midi_inputs, part.id),
            zoned: true,
            ..End::default()
        };
        let input = match part.input.part {
            0 => vec![input],
            from => self.note_senders(from).into_iter().map(|node| End { node, ..input.clone() }).collect(),
        };
        let mut visits = 0;
        let ends = self.walk_part(part, &part.chain, input, &previous, &mut visits)?;
        let destinations = if part.bus != 0 {
            self.bus_entries(part.bus)?
        } else {
            vec![BusEntry {
                node: GRAPH_OUTPUT,
                port: part.output,
                level: 1.0,
                pan: 0.0,
                mute: false,
                split: 0,
                lane: 0,
                fader: false,
                via: Vec::new(),
                fixed: 1.0,
                fixed_mute: false,
                faders: Vec::new(),
            }]
        };
        let (unheard, mute) = (!self.heard(part), part.mute || !self.heard(part));
        for e in ends.iter().filter(|e| e.audio) {
            for d in &destinations {
                let at = self.audio_wire(&previous, part.id, e, d.node, d.port);
                let Some(w) = self.wires.get_mut(at) else { continue };
                w.fader = true;
                w.level = part.level * e.level * d.level;
                w.mute = mute || e.mute || d.mute;
                w.fixed = e.level * d.fixed;
                w.fixed_mute = unheard || e.mute || d.fixed_mute;
                w.live = true;
                w.faders = d.faders.clone();
                w.faders.insert(0, part.id);
                if d.split != 0 || d.fader {
                    w.pan = (e.pan + d.pan).clamp(-1.0, 1.0);
                }
                if d.split != 0 && e.split == 0 {
                    (w.split, w.lane) = (d.split, d.lane);
                }
                w.via = d.via.clone();
                for v in &mut w.via {
                    v.level *= part.level * e.level;
                    v.pan = (part.pan + e.pan + v.pan).clamp(-1.0, 1.0);
                    v.mute = v.mute || mute || e.mute;
                    v.faders += 1;
                    v.fixed *= e.level;
                    v.fixed_mute = v.fixed_mute || unheard || e.mute;
                }
                w.share = e.pan + d.pan; // the part's pan, with its lane's and the bus lane's
                w.pan = (part.pan + w.share).clamp(-1.0, 1.0);
                // Through empty buses its meter is at its own fader, before theirs.
                if !w.via.is_empty() {
                    w.via.insert(
                        0,
                        WireVia {
                            bus: part.id,
                            level: part.level * e.level,
                            pan: (part.pan + e.pan).clamp(-1.0, 1.0),
                            mute: mute || e.mute,
                            faders: 1,
                            fixed: e.level,
                            unsent: e.level,
                            fixed_mute: unheard || e.mute,
                        },
                    );
                }
                self.merge_wire(part.id);
            }
            for send in &part.sends {
                for d in self.bus_entries(send.bus)? {
                    let at = self.audio_wire(&previous, part.id, e, d.node, d.port);
                    let Some(w) = self.wires.get_mut(at) else { continue };
                    w.send = send.bus;
                    w.level = send.level * part.level * e.level * d.level;
                    w.mute = mute || e.mute || d.mute;
                    w.fixed = send.level * e.level * d.fixed;
                    w.fixed_mute = unheard || e.mute || d.fixed_mute;
                    w.live = true;
                    w.faders = d.faders.clone();
                    w.faders.insert(0, part.id);
                    if d.split != 0 || d.fader {
                        w.pan = (e.pan + d.pan).clamp(-1.0, 1.0);
                    }
                    if d.split != 0 && e.split == 0 {
                        (w.split, w.lane) = (d.split, d.lane);
                    }
                    w.via = d.via.clone();
                    for v in &mut w.via {
                        v.level *= send.level * part.level * e.level;
                        v.pan = (e.pan + v.pan).clamp(-1.0, 1.0);
                        v.mute = v.mute || mute || e.mute;
                        v.faders += 1;
                        v.unsent = v.fixed * e.level;
                        v.fixed = v.unsent * send.level;
                        v.fixed_mute = v.fixed_mute || unheard || e.mute;
                    }
                    w.unsent = e.level * d.fixed;
                    self.merge_wire(part.id);
                }
            }
        }
        Ok(())
    }

    /// Session::assignSlots: a live gain slot for each part's fader, then two for its pan and one for each send;
    /// past the table's end the rest are baked.
    fn assign_slots(&mut self) {
        let parts = &self.parts;
        self.fader_slots.retain(|id, _| parts.iter().any(|p| p.id == *id));
        let faders = &self.fader_slots;
        self.pan_slots.retain(|id, _| faders.contains_key(id));
        self.send_slots.retain(|(part, bus), _| {
            parts.iter().any(|p| p.id == *part && p.sends.iter().any(|s| s.bus == *bus))
        });
        let mut used: BTreeSet<u8> = [RETIRING_SLOT, RELEASE_SLOT, graph::INPUT_IN, graph::INPUT_OUT].into();
        used.extend(self.fader_slots.values());
        used.extend(self.pan_slots.values().flatten());
        used.extend(self.send_slots.values());
        let mut next = FIRST_PART_SLOT;
        for p in &self.parts {
            if self.fader_slots.contains_key(&p.id) { continue; }
            while (next as usize) < graph::LIVE_GAINS && used.contains(&(next as u8)) { next += 1; }
            if next as usize == graph::LIVE_GAINS { break; }
            self.fader_slots.insert(p.id, next as u8);
            used.insert(next as u8);
            self.fresh_slots.insert(next as u8);
        }
        for p in &self.parts {
            if self.fader_slots.contains_key(&p.id) && !self.pan_slots.contains_key(&p.id) {
                if let Some(left) = give(&mut used, &mut self.fresh_slots) {
                    match give(&mut used, &mut self.fresh_slots) {
                        Some(right) => { self.pan_slots.insert(p.id, [left, right]); }
                        None => { used.remove(&left); self.fresh_slots.remove(&left); }
                    }
                }
            }
            for send in &p.sends {
                if !self.send_slots.contains_key(&(p.id, send.bus)) {
                    if let Some(slot) = give(&mut used, &mut self.fresh_slots) { self.send_slots.insert((p.id, send.bus), slot); }
                }
            }
        }
    }

    /// Session::liveFader, livePan and liveSend: a slot only plays live while its route did not bake the gain.
    pub(super) fn live_fader(&self, part: u32) -> bool {
        self.fader_slots.contains_key(&part) && !self.static_faders.contains(&part)
    }
    pub(super) fn live_pan(&self, part: u32) -> bool {
        self.pan_slots.contains_key(&part) && !self.static_pans.contains(&part)
    }
    pub(super) fn live_send(&self, part: u32, bus: u32) -> bool {
        self.send_slots.contains_key(&(part, bus)) && !self.static_sends.contains(&(part, bus))
    }

    /// Session::editFaders: rebuild the view's wires, restoring both on error, and optionally write the live gains.
    pub(super) fn edit_faders(&mut self, edit: impl FnOnce(&mut Session) -> Result<(), String>, live: bool) -> Result<(), String> {
        let (parts, wires) = (self.parts.clone(), self.wires.clone());
        if let Err(e) = edit(self).and_then(|()| self.build_parts()) {
            (self.parts, self.wires) = (parts, wires);
            return Err(e);
        }
        if live {
            self.write_live_gains();
        }
        self.live_edit = true;
        self.live_mute = self.live_mute || parts.iter().zip(&self.parts).any(|(a, b)| a.mute != b.mute);
        Ok(())
    }

    /// Session::writeLiveGains: the master's slots, then each part's fader, pan and sends; a slot just given starts at its value.
    pub(super) fn write_live_gains(&mut self) {
        let stereo = self.graph.output_ports().first().is_some_and(|p| p.channels == 2);
        let (level, pan) = (self.master_level, self.master_pan);
        let ramp = |slot: u32| !u8::try_from(slot).is_ok_and(|s| self.fresh_slots.contains(&s));
        self.graph.set_live_gain(MASTER_SLOTS[0], (level * if stereo { (1.0 - pan).min(1.0) } else { 1.0 }) as f32, ramp(MASTER_SLOTS[0]));
        self.graph.set_live_gain(MASTER_SLOTS[1], (level * (1.0 + pan).min(1.0)) as f32, ramp(MASTER_SLOTS[1]));
        for p in &self.parts {
            let ramp = |slot: &u8| !self.fresh_slots.contains(slot);
            if let Some(s) = self.fader_slots.get(&p.id) {
                self.graph.set_live_gain(u32::from(*s), if p.mute { -p.level as f32 } else { p.level as f32 }, ramp(s)); // muted: its level negative
            }
            if let Some([l, r]) = self.pan_slots.get(&p.id) {
                self.graph.set_live_gain(u32::from(*l), (1.0 - p.pan).min(1.0) as f32, ramp(l));
                self.graph.set_live_gain(u32::from(*r), (1.0 + p.pan).min(1.0) as f32, ramp(r));
            }
            for send in &p.sends {
                if let Some(s) = self.send_slots.get(&(p.id, send.bus)) {
                    self.graph.set_live_gain(u32::from(*s), send.level as f32, ramp(s));
                }
            }
        }
        self.fresh_slots.clear();
    }

    /// Session::compileWires: the wires compiled into the graph's routes and note connections, changing only what
    /// differs, each wire marked connected or not; each part's fader and pan and the master as live gains.
    pub(super) fn compile_wires(&mut self) -> Result<(), String> { self.compile(true) }
    /// compileWires on a graph without live gains (`live` false), as open compiles the read wires into the replacement:
    /// no slots, the master baked into the routes into the main output, no live gain written.
    pub(super) fn compile(&mut self, live: bool) -> Result<(), String> {
        if live { self.assign_slots(); }
        let outputs = self.graph.output_ports();
        let main_out = |w: &Wire| w.to == GRAPH_OUTPUT && outputs.first().is_some_and(|p| p.id == w.to_port);
        let stereo_out = outputs.first().is_some_and(|p| p.channels == 2);
        // Each route by its channels and its live gains; ways through the same ones sum.
        let mut audio: BTreeMap<RouteKey, f64> = BTreeMap::new();
        // Note connections and their zones: none when any wire on the connection passes every note. Live: a connection
        // with a wire that takes new notes; the others drain.
        let mut notes: BTreeMap<(u32, u32), Vec<NoteZone>> = BTreeMap::new();
        let (mut pass_all, mut live_notes) = (BTreeSet::new(), BTreeSet::new());
        let (mut static_faders, mut static_pans, mut static_sends, mut passed) =
            (BTreeSet::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        let lanes = if live { super::controls::lane_faders(&self.controls.list, &self.scenes.list) } else { BTreeSet::new() };
        let (off, rung_out) = (&self.disabled, &self.rung_out);
        // Whether a wire from this node is cut: it has rung out, or it is off with no trails.
        let cut = |n: u32| rung_out.contains(&n) || (off.contains(&n) && self.off_modes.get(&n) == Some(&OffMode::BypassNoTrails));
        // Each input's implicit Mix: a soloed source silences the unsoloed ones.
        let soloed: BTreeSet<(u32, u32)> = self.wires.iter().filter(|w| w.kind == WireKind::Audio && w.solo).map(|w| (w.to, w.to_port)).collect();
        for w in &mut self.wires {
            if w.kind == WireKind::Notes {
                w.connected = sends_notes(&self.graph, w.from) && takes_notes(&self.graph, w.to);
                if !w.connected {
                    continue;
                }
                let zones = notes.entry((w.from, w.to)).or_default();
                if w.enabled && !off.contains(&w.from) && !off.contains(&w.to) {
                    live_notes.insert((w.from, w.to));
                }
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
            let mut live_wire = live && w.live && !w.faders.is_empty();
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
            if live {
                for part in w.faders.iter().skip(1) {
                    passed.insert(*part);
                }
            }
            // A part's own fader wire whose pan is the part's alone takes its pan's slots; otherwise baked.
            let own = w.owner == WireOwner::Part;
            let stereo = channels_of(&self.graph, w.to, w.to_port, true) == Some(2);
            let mut pan_slots = None;
            let mut send_slot = 0;
            if live && own && w.fader && w.send == 0 && stereo {
                let at = self.pan_slots.get(&w.part).copied();
                if live_wire && w.share == 0.0 && used + 2 <= 4 && at.is_some() {
                    pan_slots = at;
                } else {
                    static_pans.insert(w.part);
                }
            }
            if live && own && w.send != 0 {
                let at = self.send_slots.get(&(w.part, w.send)).copied();
                match at {
                    Some(slot) if live_wire && used + 2 <= 4 => send_slot = slot,
                    _ => {
                        static_sends.insert((w.part, w.send));
                    }
                }
            }
            let structural = (soloed.contains(&(w.to, w.to_port)) && !w.solo) || !w.enabled || off.contains(&w.to) || cut(w.from);
            // A part's send at level 0 carries nothing: it is left out, and raising it compiles it back. One a lane may raise stays.
            let lane = live_wire && (lanes.contains(&(w.part, w.send)) || w.faders.iter().any(|&f| lanes.contains(&(f, 0))));
            let unsent_send = own && w.send != 0 && w.level == 0.0 && !lane;
            if live && unsent_send {
                static_sends.insert((w.part, w.send));
            }
            let silent = structural || unsent_send || if live_wire { w.fixed_mute } else { w.mute };
            let compiled = pairs(&self.graph, w, 1.0);
            let unpanned = if pan_slots.is_some() { pairs(&self.graph, &Wire { pan: 0.0, ..w.clone() }, 1.0) } else { compiled.clone() };
            w.connected = compiled.is_some();
            if live && compiled.is_some() && !live_wire {
                static_faders.extend(w.faders.iter().copied());
            }
            let (Some(compiled), Some(unpanned)) = (compiled, unpanned) else { continue };
            if silent {
                continue;
            }
            // With live gains whatever plays into the main output takes the master's slot; without, the master is baked.
            let live_master = live && main_out(w);
            let (level, pan) = (self.master_level, self.master_pan);
            let balance = |to: u32| {
                if !stereo_out {
                    1.0
                } else if to != 0 {
                    (1.0 + pan).min(1.0)
                } else {
                    (1.0 - pan).min(1.0)
                }
            };
            let master = |to: u32| if live_master || !main_out(w) { 1.0 } else { level * balance(to) };
            for (&(from, to, _), &(_, _, gain)) in compiled.iter().zip(&unpanned) {
                let (mut s, mut next) = (slots, used);
                if let (Some(pan), Some(at)) = (pan_slots, s.get_mut(next)) {
                    *at = if to != 0 { pan[1] } else { pan[0] };
                    next += 1;
                }
                if send_slot != 0 {
                    if let Some(at) = s.get_mut(next) {
                        *at = send_slot;
                    }
                    next += 1;
                }
                if let (true, Some(at)) = (live_master, s.get_mut(next)) {
                    *at = (if stereo_out && to != 0 { MASTER_SLOTS[1] } else { MASTER_SLOTS[0] }) as u8;
                }
                let factor = if live_wire { if send_slot != 0 { w.unsent } else { w.fixed } } else { w.level };
                *audio.entry(((w.from, w.from_port, from, w.to, w.to_port, to), s)).or_insert(0.0) += factor * gain * master(to);
            }
        }
        let mut existing = BTreeMap::new();
        // The last Performance's routes ringing out are left as they are, and so are ring-out ports' (describe's).
        let leaving = &self.performance.leaving;
        for r in self.graph.audio_routes().into_iter().filter(|r| r.from.1 != RING_OUT_PORT && !leaving.contains(&r.from.0) && !leaving.contains(&r.to.0)) {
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
            if !notes.contains_key(&(from, to)) && !self.performance.leaving.contains(&from) && !self.performance.leaving.contains(&to) {
                self.graph.disconnect_notes(from, to);
            }
        }
        let draining = self.graph.draining();
        for (&(from, to), zones) in &notes {
            let zones: Vec<Zone> = zones.iter().map(NoteZone::engine).collect();
            if !present.contains(&(from, to)) || self.graph.note_zones(from, to) != zones {
                self.graph.connect_notes(from, to, &zones).map_err(|r| r.0.to_owned())?;
            }
            if draining.contains(&(from, to)) == live_notes.contains(&(from, to)) {
                self.graph.set_draining(from, to, !live_notes.contains(&(from, to)));
            }
        }
        if !live {
            return Ok(());
        }
        static_pans.extend(passed.iter().copied());
        for bus in &passed {
            for key in self.send_slots.keys() {
                if key.0 == *bus {
                    static_sends.insert(*key);
                }
            }
        }
        self.lane_faders = lanes;
        self.static_faders = static_faders;
        self.static_pans = static_pans;
        self.static_sends = static_sends;
        self.static_master = false; // a compile gives the master its live gains (Live::staticMaster)
        self.write_live_gains(); // the plan playing names the same slots, so they apply at once
        self.tell_active_outputs()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // Zones in turn, a part's then a split lane's, name the source's ports both: a list that names none hears every port.
    #[test]
    fn zones_in_turn_hear_the_ports_both_name() {
        let zone = |ports| [NoteZone { ports, ..NoteZone::default() }];
        let ports = |a, b| intersect_zones(&zone(a), &zone(b)).iter().map(|z| z.ports).collect::<Vec<_>>();
        assert_eq!([ports(0, 0), ports(0b10, 0), ports(0, 0b10), ports(0b110, 0b011)], [[0], [0b10], [0b10], [0b10]].map(Vec::from));
        assert!(ports(0b10, 0b01).is_empty(), "no port in common: nothing passes, not every port");
    }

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

    #[test]
    fn devices_resolve_to_sources() {
        let endpoints = [usb("KeyStep"), MidiEndpoint { kind: EndpointKind::Port, source: 5, name: "DIN".into(), port: 1 }];
        assert_eq!(resolve_devices(&[], &endpoints), !0);
        assert_eq!(resolve_devices(&[rule(BUILT_IN, CONTAINS, ""), rule(ALL, CONTAINS, "")], &endpoints), !0);
        assert_eq!(resolve_devices(&[rule(BUILT_IN, CONTAINS, "")], &[]), 1);
        assert_eq!(resolve_devices(&[rule(USB_NAMED, EQUALS, "keystep")], &endpoints), 1 << 3);
        assert_eq!(resolve_devices(&[DeviceRule { port: 1, ..rule(PORT, CONTAINS, "") }, rule(EXTERNAL, CONTAINS, "")], &endpoints), 1 << 3 | 1 << 5);
        assert_eq!(resolve_devices(&[rule(NETWORK, CONTAINS, "")], &endpoints), 0);
        // An app's source (#985): every app's, or those its pattern names; USB rules never take it.
        let app = |source, name: &str| MidiEndpoint { kind: EndpointKind::App, source, name: name.into(), port: 0 };
        let endpoints = [usb("KeyStep"), app(63, "Groovebox"), app(62, "Looper")];
        assert_eq!(resolve_devices(&[rule(APP, CONTAINS, "")], &endpoints), 1 << 63 | 1 << 62);
        assert_eq!(resolve_devices(&[rule(APP, EQUALS, "groovebox")], &endpoints), 1 << 63);
        assert_eq!(resolve_devices(&[rule(USB_NAMED, CONTAINS, "Groovebox")], &endpoints), 0);
    }

    #[test]
    fn midi_out_checks_match_parts_cpp() {
        let mut session = Session::new(48000.0, 512).unwrap();
        let id = session.add_part("MIDI", PartInput::default(), None).unwrap();
        let invalid = PartMidiOut { devices: vec![rule(ALL, REGEX, "(")], channel: 0 };
        assert_eq!(session.set_part_midi_out(id, invalid).unwrap_err(), "invalid or too many device rules");
        let too_many = PartMidiOut { devices: vec![rule(ALL, CONTAINS, ""); 17], channel: 0 };
        assert_eq!(session.set_part_midi_out(id, too_many).unwrap_err(), "invalid or too many device rules");
        let bad_channel = PartMidiOut { devices: Vec::new(), channel: 17 };
        assert_eq!(session.set_part_midi_out(id, bad_channel).unwrap_err(), "a MIDI channel is 1 to 16, or 0 to keep each message's own");
        let good = PartMidiOut { devices: vec![rule(USB_NAMED, REGEX, "^Key")], channel: 16 };
        session.set_part_midi_out(id, good.clone()).unwrap();
        assert_eq!(session.find_part(id).unwrap().midi_out, good);
        assert_eq!(session.set_part_midi_out(99, PartMidiOut::default()).unwrap_err(), "unknown part");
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

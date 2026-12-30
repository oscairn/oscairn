// SPDX-License-Identifier: AGPL-3.0-or-later
//! Physical controls (RFC 0011, physical_controls.cpp): the default layers, the banks the knobs page through, and the
//! Performance's overrides (assignments.*). What every knob, fader and button plays resolves in layers, each filling
//! only what the layers above it left empty: the Performance's overrides, the selected part's Sound's own, role banks
//! from its plugins' roles, the Performance's conventions (faders play part levels, buttons part mutes) and the
//! effects bank. The device's control groups come from controllers.set (controller_input.rs).
//!
//! shortcut: no editor page (controllers.view), so the screen knobs play Play's banks; that comes with its section.

use super::controller_input::{BankKind, ControlGroup, GroupRole, KnobBank};
use super::parts::{FUNCTION_NAMES, PEDAL_NAMES};
use super::{InputKind, Macro, Part, PartInput, Session, SPLIT_MARK};
use clap_sys::ext::params::CLAP_PARAM_IS_STEPPED;
use std::collections::{BTreeMap, BTreeSet};

/// Assignment::Kind. Panic: all notes off, on every press of a button or footswitch. Bypass: a plugin switched off, on at
/// half or more as a mute is. Transport: playing, a button's or footswitch's only. RoleOffset: a bipolar relative offset
/// (0.5 center) across all unmuted parts' parameters with the role in `param`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AssignmentKind {
    #[default]
    None,
    Parameter,
    Control,
    PartLevel,
    PartMute,
    Scene,
    Panic,
    SendLevel,
    Bypass,
    Transport,
    PartPan,
    RoleOffset,
}
/// assignmentKinds, in AssignmentKind's order.
pub const ASSIGNMENT_KINDS: [&str; 12] = ["none", "parameter", "control", "partLevel", "partMute", "scene", "panic", "sendLevel", "bypass", "transport", "partPan", "roleOffset"];
const KINDS: [AssignmentKind; 12] = [
    AssignmentKind::None,
    AssignmentKind::Parameter,
    AssignmentKind::Control,
    AssignmentKind::PartLevel,
    AssignmentKind::PartMute,
    AssignmentKind::Scene,
    AssignmentKind::Panic,
    AssignmentKind::SendLevel,
    AssignmentKind::Bypass,
    AssignmentKind::Transport,
    AssignmentKind::PartPan,
    AssignmentKind::RoleOffset,
];
impl AssignmentKind {
    pub fn named(name: &str) -> Option<AssignmentKind> {
        ASSIGNMENT_KINDS.iter().position(|k| *k == name).and_then(|i| KINDS.get(i).copied())
    }
    pub fn name(self) -> &'static str {
        ASSIGNMENT_KINDS.get(self as usize).copied().unwrap_or("none")
    }
}

/// What a control plays (parts.h's Assignment): a parameter, a plugin's bypass by `node`, or a control, part or scene by
/// `id`. A send is its part by `id` and its bus by `param`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Assignment {
    pub kind: AssignmentKind,
    pub node: u32,
    pub param: u32,
    pub id: u32,
}

/// AssignmentOverride. part: a part's Sound's own; 0 the Performance's. passes: the control's own function (pitch bend,
/// CC 1...) also reaches that part's instruments, else this assignment replaces it for the part.
#[derive(Clone, Debug, PartialEq)]
pub struct AssignmentOverride {
    pub control: String,
    pub target: Assignment,
    pub part: u32,
    pub passes: bool,
}

/// pressControl: what Panic and the transport may be assigned to, and what latches or not. A control no profile describes may be a button.
pub fn press_control(control: &str) -> bool {
    switch_control(control) || cc_control(control).is_some()
}
/// What has no position: only pressed and let go.
fn switch_control(control: &str) -> bool {
    control.starts_with("button:") || control.starts_with("footswitch:")
}

/// The identity of a control on a controller no profile describes: `cc:CHANNEL:NUMBER`, the channel 1 to 16 and the
/// controller 0 to 119 (above are the channel mode messages) it sends.
pub(super) fn cc_name(channel: u8, number: u8) -> String {
    format!("cc:{channel}:{number}")
}
fn cc_control(control: &str) -> Option<(u8, u8)> {
    let (channel, number) = control.strip_prefix("cc:")?.split_once(':')?;
    let (channel, number) = (channel.parse().ok()?, number.parse().ok()?);
    // Written one way only: no sign, no leading zero.
    ((1..=16).contains(&channel) && number < 120 && cc_name(channel, number) == control).then_some((channel, number))
}

/// validPhysicalControl: a kind, a colon and 1 to 999; or a cc_name.
pub fn valid_physical_control(control: &str) -> bool {
    if cc_control(control).is_some() {
        return true;
    }
    const KINDS: [&str; 13] =
        ["knob", "fader", "button", "wheel", "strip", "jog", "pedal", "footswitch", "aftertouch", "breath", "lever", "joystick", "ribbon"];
    let Some((kind, number)) = control.split_once(':') else { return false };
    KINDS.contains(&kind) && !number.is_empty() && number.len() <= 3 && !number.starts_with('0') && number.bytes().all(|c| c.is_ascii_digit())
}

/// validSceneSelect: a physical control but no button or footswitch, or empty.
pub fn valid_scene_select(control: &str) -> bool {
    control.is_empty() || (valid_physical_control(control) && !switch_control(control))
}

/// The system-wide scene select the last engine saved (issue #15), beside the other persistent settings; a file that
/// names no such control is none.
pub(super) fn saved_scene_select() -> String {
    let text = crate::files::data_home().and_then(|h| std::fs::read_to_string(h.join("scene-select")).map_err(|e| e.to_string())).unwrap_or_default();
    text.split_ascii_whitespace().next().filter(|c| valid_scene_select(c)).unwrap_or_default().to_owned()
}

/// Control::PlayView (issue #513, the Performance's `play`): what the Play screen shows, for the UI alone. `view` is
/// mixer, controls or both, empty for the default; `labels` names controls in place of what they play; `pages` are its
/// plugins' pages Play offers too, in their order, each a node and the page's name in that plugin's layout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlayView {
    pub view: String,
    pub labels: BTreeMap<String, String>,
    pub pages: Vec<(u32, String)>,
}

impl PlayView {
    const MAX_LABELS: usize = 256;
    const MAX_LABEL: usize = 64; // bytes
    const MAX_PAGES: usize = 16;

    /// The pages in their order, each once, a name of 1 to 64 bytes with no control characters; whether each node is
    /// there is the caller's to check.
    fn check_pages(pages: &[(u32, String)]) -> Result<(), String> {
        if pages.len() > Self::MAX_PAGES {
            return Err("a Performance shows at most 16 plugin pages on Play".to_owned());
        }
        for (i, entry) in pages.iter().enumerate() {
            let page = &entry.1;
            if page.is_empty() || page.len() > Self::MAX_LABEL || page.bytes().any(|c| c < 0x20 || c == 0x7f) {
                return Err("a page's name is 1 to 64 bytes with no control characters".to_owned());
            }
            if pages.iter().take(i).any(|e| e == entry) {
                return Err("a page is shown once".to_owned());
            }
        }
        Ok(())
    }

    pub(super) fn set_pages(&mut self, pages: Vec<(u32, String)>) -> Result<(), String> {
        Self::check_pages(&pages)?;
        self.pages = pages;
        Ok(())
    }

    pub(super) fn set_view(&mut self, view: &str) -> Result<(), String> {
        if !matches!(view, "" | "mixer" | "controls" | "both") {
            return Err("a Play view is mixer, controls or both".to_owned());
        }
        view.clone_into(&mut self.view);
        Ok(())
    }

    /// An empty label gives the control its own again.
    pub(super) fn set_label(&mut self, control: &str, label: &str) -> Result<(), String> {
        if !valid_physical_control(control) {
            return Err("a label names a physical control (fader:1)".to_owned());
        }
        if label.len() > Self::MAX_LABEL || label.bytes().any(|c| c < 0x20 || c == 0x7f) {
            return Err("a label is up to 64 bytes with no control characters".to_owned());
        }
        if label.is_empty() {
            self.labels.remove(control);
            return Ok(());
        }
        if self.labels.len() >= Self::MAX_LABELS && !self.labels.contains_key(control) {
            return Err("a Performance labels at most 256 controls".to_owned());
        }
        self.labels.insert(control.to_owned(), label.to_owned());
        Ok(())
    }
}

/// AssignmentLayer: where a control's target came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layer {
    #[default]
    None,
    Override,
    Sound,
    Role,
    Convention,
    Effects,
    Editor,
    System,
}
/// layerName.
fn layer_name(l: Layer) -> &'static str {
    match l {
        Layer::Override => "override",
        Layer::Sound => "sound",
        Layer::Role => "role",
        Layer::Convention => "convention",
        Layer::Effects => "effects",
        Layer::Editor => "editor",
        Layer::System => "system",
        Layer::None => "",
    }
}

/// A parameter as resolution sees it: its role (empty: none declared) and oscairn.ui priority (1 first; 0 none, after
/// the numbered ones).
pub(super) struct AssignableParam {
    pub(super) id: u32,
    name: String,
    pub(super) role: String,
    priority: u32,
    stepped: bool,
}
/// effect: audio in and out; instrument: audio out only.
pub(super) struct AssignableNode {
    pub(super) node: u32,
    name: String,
    pub(super) effect: bool,
    instrument: bool,
    pub(super) params: Vec<AssignableParam>,
}
#[cfg(test)]
impl AssignableNode {
    pub(super) fn test(node: u32, name: &str, instrument: bool, params: Vec<AssignableParam>) -> Self {
        Self { node, name: name.into(), effect: !instrument, instrument, params }
    }
}
#[cfg(test)]
impl AssignableParam {
    pub(super) fn test(id: u32, role: &str) -> Self {
        Self { id, name: role.into(), role: role.into(), priority: 0, stepped: false }
    }
}

/// ScreenPage: a generated editor's page on screen, its parameters by priority, and for a range's low end the high
/// end's parameter id (0: none), by the same place.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScreenPage {
    pub name: String,
    pub params: Vec<Assignment>,
    pub highs: Vec<u32>,
}

/// AssignmentSource: what resolution reads.
#[derive(Default)]
pub struct AssignmentSource {
    pub(super) parts: Vec<Part>,
    pub(super) controls: Vec<Macro>,
    pub(super) scenes: Vec<(u32, String)>,
    pub(super) nodes: BTreeMap<u32, AssignableNode>,
    overrides: Vec<AssignmentOverride>,
    /// The controls no profile describes that something is assigned to, by channel and number.
    ccs: BTreeSet<(u8, u8)>,
    pub(super) momentary: Vec<String>,
    /// The control selecting scenes by value in every Performance; empty: none.
    pub(super) scene_select: String,
    pub(super) screen: ScreenPage,
    /// The panel's knob bank mode (panLevel / ctrl / assign) and whether zone9to16 shifts to parts 9-16.
    pub(super) knob_bank: KnobBank,
    pub(super) zone_offset: bool,
}

/// The role banks, the same on every instrument (roleBanks).
const ROLE_BANKS: [(BankKind, &str, [&str; 8]); 4] = [
    (BankKind::Filter, "Filter", ["cutoff", "resonance", "filterEnvelope", "keyTracking", "filterAttack", "filterDecay", "filterSustain", "filterRelease"]),
    (BankKind::AmpEG, "Amp EG", ["attack", "decay", "sustain", "release", "hold", "velocity", "ampKeyTracking", "level"]),
    (BankKind::EQ, "EQ", ["lowGain", "midGain", "highGain", "midFrequency", "lowFrequency", "highFrequency", "midQ", "eqOutput"]),
    (BankKind::Levels, "Levels", ["level1", "level2", "level3", "level4", "level5", "level6", "level7", "level8"]),
];
const MIX_ROLE: &str = "mix";
/// Switches are button:1 up on every device; the other buttons count on from here.
const FIRST_CONVENTION_BUTTON: u32 = 101;

#[derive(Clone)]
struct Bank {
    name: String,
    kind: BankKind,
    layer: Layer,
    slots: Vec<Item>, // as many as the group is wide, each what it plays and its name; None: blank
}
impl Bank {
    fn set(&mut self, k: usize, item: Item) {
        if let Some(slot) = self.slots.get_mut(k) {
            *slot = item;
        }
    }
    fn kind_at(&self, k: usize) -> AssignmentKind {
        self.slots.get(k).map_or(AssignmentKind::None, |s| s.0.kind)
    }
}

/// ResolvedControl: a control of the device with what it plays now, and which group's control it is (NO_GROUP: a cc_name).
#[derive(Clone, Debug, Default)]
pub struct ResolvedControl {
    pub control: String,
    pub group: usize,
    pub index: u32,
    pub target: Assignment,
    pub layer: Layer,
    pub label: String,
    pub bank: String,
    pub function: String,
    pub passes: bool,
    pub momentary: bool,
    pub parts: Vec<(u32, Assignment)>,
    pub also: Vec<Assignment>,
    pub follows: String,
    pub rest: f64,
}

const NO_GROUP: usize = usize::MAX;

/// oscairn.ui's roles by number (control.h's roleName).
pub fn role_name(role: u32) -> &'static str {
    const NAMES: [&str; 36] = [
        "",
        "cutoff",
        "resonance",
        "filterEnvelope",
        "keyTracking",
        "filterAttack",
        "filterDecay",
        "filterSustain",
        "filterRelease",
        "attack",
        "decay",
        "sustain",
        "release",
        "hold",
        "velocity",
        "ampKeyTracking",
        "level",
        "lowGain",
        "midGain",
        "highGain",
        "midFrequency",
        "lowFrequency",
        "highFrequency",
        "midQ",
        "eqOutput",
        "level1",
        "level2",
        "level3",
        "level4",
        "level5",
        "level6",
        "level7",
        "level8",
        "mix",
        "pan",
        "outputBus",
    ];
    NAMES.get(role as usize).copied().unwrap_or("")
}

/// A parameter's name in the words the names of roles are written in: spellings such as `Filt Freq` and `VCF Env Attack`
/// read as `filter frequency` and `filter attack`.
fn plain_name(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    let mut words: Vec<&str> = name
        .split_whitespace()
        .map(|w| match w {
            "freq" => "frequency",
            "vol" => "volume",
            "filt" | "vcf" => "filter",
            "vca" => "amp",
            w => w,
        })
        .collect();
    if matches!(words.last(), Some(&("attack" | "decay" | "sustain" | "release" | "hold"))) {
        words.retain(|w| !matches!(*w, "env" | "envelope" | "eg"));
    }
    words.join(" ")
}

/// The role of one sound source's own level: `osc 2 level`, `op3 volume`.
fn source_level(key: &str) -> Option<&'static str> {
    const LEVELS: [&str; 8] = ["level1", "level2", "level3", "level4", "level5", "level6", "level7", "level8"];
    let source = key.strip_suffix(" level").or_else(|| key.strip_suffix(" volume"))?;
    let (kind, number) = source.split_at_checked(source.find(|c: char| c.is_ascii_digit())?)?;
    matches!(kind.trim_end(), "osc" | "oscillator" | "op" | "operator" | "partial" | "element" | "layer" | "voice").then_some(())?;
    LEVELS.get(number.parse::<usize>().ok()?.checked_sub(1)?).copied()
}

/// roleFromName: the role a parameter's name suggests, for plugins that declare none.
// shortcut: the names and spellings known here, and a filter's envelope only by its module; the rest fall to priority until
// plugins declare roles.
fn role_from_name(name: &str, module: &str) -> String {
    const NAMES: [(&str, &str); 42] = [
        ("cutoff", "cutoff"),
        ("filter cutoff", "cutoff"),
        ("cutoff frequency", "cutoff"),
        ("filter frequency", "cutoff"),
        ("resonance", "resonance"),
        ("filter resonance", "resonance"),
        ("reso", "resonance"),
        ("filter envelope", "filterEnvelope"),
        ("filter env", "filterEnvelope"),
        ("filter env amount", "filterEnvelope"),
        ("env amount", "filterEnvelope"),
        ("envelope amount", "filterEnvelope"),
        ("key tracking", "keyTracking"),
        ("filter key tracking", "keyTracking"),
        ("key track", "keyTracking"),
        ("filter attack", "filterAttack"),
        ("filter decay", "filterDecay"),
        ("filter sustain", "filterSustain"),
        ("filter release", "filterRelease"),
        ("attack", "attack"),
        ("decay", "decay"),
        ("sustain", "sustain"),
        ("release", "release"),
        ("hold", "hold"),
        ("amp attack", "attack"),
        ("amp decay", "decay"),
        ("amp sustain", "sustain"),
        ("amp release", "release"),
        ("velocity", "velocity"),
        ("level", "level"),
        ("volume", "level"),
        ("low gain", "lowGain"),
        ("mid gain", "midGain"),
        ("high gain", "highGain"),
        ("low frequency", "lowFrequency"),
        ("mid frequency", "midFrequency"),
        ("high frequency", "highFrequency"),
        ("mid q", "midQ"),
        ("mix", "mix"),
        ("dry/wet", "mix"),
        ("wet", "mix"),
        ("pan", "pan"),
    ];
    let mut key = plain_name(name);
    if let Some(level) = source_level(&key) {
        return level.to_owned();
    }
    let last = module.rsplit_once('/').map_or(module, |(_, m)| m);
    if last.to_ascii_lowercase().contains("filter") && ["attack", "decay", "sustain", "release"].contains(&key.as_str()) {
        key = format!("filter {key}");
    }
    NAMES.iter().find(|(n, _)| *n == key).map_or(String::new(), |(_, r)| (*r).to_owned())
}

fn part_of(s: &AssignmentSource, id: u32) -> Option<&Part> {
    s.parts.iter().find(|p| p.id == id)
}

fn role_offset_label(role: u32) -> String {
    match role_name(role) {
        "attack" => "Attack",
        "release" => "Release",
        "cutoff" => "Cutoff",
        "resonance" => "Resonance",
        "lowGain" => "Low Gain",
        "midGain" => "Mid Gain",
        "highGain" => "High Gain",
        other if !other.is_empty() => return other.to_owned(),
        _ => return String::new(),
    }
    .to_owned()
}

fn role_offset(role: u32) -> Item {
    let label = role_offset_label(role);
    (Assignment { kind: AssignmentKind::RoleOffset, param: role, ..Assignment::default() }, label)
}

fn role_id(name: &str) -> Option<u32> {
    (0..36).find(|&i| role_name(i) == name)
}

fn has_role(s: &AssignmentSource, order: &[&Part], role: u32) -> bool {
    let name = role_name(role);
    order.iter().filter(|p| !p.mute && p.input.kind != InputKind::Bus).any(|p| {
        nodes_of(s, p).iter().any(|n| n.params.iter().any(|param| param.role == name))
    })
}
/// A chain's nodes in order, each split's lanes one after another.
pub(super) fn flatten(p: &Part) -> Vec<u32> {
    fn add(p: &Part, chain: &[u32], out: &mut Vec<u32>) {
        for &entry in chain {
            if entry & SPLIT_MARK == 0 {
                out.push(entry);
                continue;
            }
            let id = entry & !SPLIT_MARK;
            for split in &p.splits {
                if split.id == id {
                    for lane in &split.lanes {
                        add(p, &lane.chain, out);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    add(p, &p.chain, &mut out);
    out
}
fn nodes_of<'a>(s: &'a AssignmentSource, p: &Part) -> Vec<&'a AssignableNode> {
    flatten(p).iter().filter_map(|id| s.nodes.get(id)).collect()
}
/// The order knobs take a node's parameters in: by oscairn.ui priority, then the plugin's order.
fn by_priority(n: &AssignableNode) -> Vec<&AssignableParam> {
    let mut out: Vec<&AssignableParam> = n.params.iter().collect();
    out.sort_by_key(|p| if p.priority != 0 { p.priority } else { u32::MAX }); // stable
    out
}
type Item = (Assignment, String);
fn numbered(name: &str, from: usize, to: usize) -> String {
    format!("{name} {from}\u{2013}{to}")
}
fn blank(name: &str, kind: BankKind, width: u32) -> Bank {
    Bank { name: name.to_owned(), kind, layer: Layer::None, slots: vec![(Assignment::default(), String::new()); width as usize] }
}
/// Items in banks as wide as the group: "Assign 1–6", "Assign 7–12".
fn chunk(banks: &mut Vec<Bank>, name: &str, kind: BankKind, layer: Layer, items: &[Item], width: u32) {
    for (i, row) in items.chunks(width as usize).enumerate() {
        let from = i * width as usize;
        let mut b = blank(&numbered(name, from + 1, from + width as usize), kind, width);
        b.layer = layer;
        for (k, item) in row.iter().enumerate() {
            b.set(k, item.clone());
        }
        banks.push(b);
    }
}
fn parameter(n: &AssignableNode, p: &AssignableParam) -> Item {
    (Assignment { kind: AssignmentKind::Parameter, node: n.node, param: p.id, id: 0 }, format!("{}: {}", n.name, p.name))
}
fn of(kind: AssignmentKind, id: u32, label: String) -> Item {
    (Assignment { kind, id, ..Assignment::default() }, label)
}
/// Parts first, then buses: what faders and buttons take in turn.
pub(super) fn fader_order(parts: &[Part]) -> Vec<&Part> {
    [false, true].iter().flat_map(|&bus| parts.iter().filter(move |p| (p.input.kind == InputKind::Bus) == bus)).collect()
}

/// A part's banks by kind, `width` wide.
#[derive(Default)]
struct PartBanks {
    assign: Vec<Bank>,
    roles: Vec<Bank>,
    effects: Vec<Bank>,
}
fn banks_of(s: &AssignmentSource, part_id: u32, width: u32) -> PartBanks {
    let mut out = PartBanks::default();
    let width = width.max(1);
    let Some(part) = part_of(s, part_id) else {
        // No part selected: the Performance's own controls (Super Knobs and the others).
        let items: Vec<Item> = s.controls.iter().filter(|m| m.part == 0).map(|m| of(AssignmentKind::Control, m.id, m.name.clone())).collect();
        chunk(&mut out.assign, "Controls", BankKind::Assign, Layer::Convention, &items, width);
        return out;
    };
    let nodes = nodes_of(s, part);
    // 2. The sound's own assignments: its controls.
    let own: Vec<Item> = s.controls.iter().filter(|m| m.part == part_id).map(|m| of(AssignmentKind::Control, m.id, m.name.clone())).collect();
    chunk(&mut out.assign, "Assign", BankKind::Assign, Layer::Sound, &own, width);
    // 3. The role banks, from its instruments' roles, each taking as many roles as the group is wide; a role none has
    // is blank, and a bank with none of its roles left out.
    for (kind, name, roles) in &ROLE_BANKS {
        let mut b = blank(name, *kind, width);
        b.layer = Layer::Role;
        let mut any = false;
        for (k, role) in roles.iter().enumerate().take(width as usize) {
            for n in &nodes {
                if n.effect || b.kind_at(k) != AssignmentKind::None {
                    continue;
                }
                if let Some(p) = n.params.iter().find(|p| p.role == *role) {
                    b.set(k, parameter(n, p));
                    any = true;
                }
            }
        }
        if any {
            out.roles.push(b);
        }
    }
    if out.roles.is_empty() && own.is_empty() {
        // No role bank filled (none declared, or none within the width) and nothing assigned: two Assign banks from
        // its instrument's first parameters.
        let first = nodes
            .iter()
            .find(|n| n.instrument && !n.params.is_empty())
            .or_else(|| nodes.iter().find(|n| !n.effect && !n.params.is_empty()))
            .or_else(|| nodes.iter().find(|n| !n.params.is_empty()));
        let items: Vec<Item> = first.map_or(Vec::new(), |f| by_priority(f).into_iter().take(2 * width as usize).map(|p| parameter(f, p)).collect());
        chunk(&mut out.assign, "Assign", BankKind::Assign, Layer::Role, &items, width);
    }
    // 5. The effects bank: each effect's main control, in chain order: its mix role, else its first continuous
    // parameter by priority (not a stepped one such as an EQ's Mode), else its first.
    let mut effects = Vec::new();
    for n in nodes.iter().filter(|n| n.effect && !n.params.is_empty()) {
        let ordered = by_priority(n);
        let main = n.params.iter().find(|p| p.role == MIX_ROLE).or_else(|| ordered.iter().find(|p| !p.stepped).copied()).or(ordered.first().copied());
        if let Some(main) = main {
            effects.push(parameter(n, main));
        }
    }
    chunk(&mut out.effects, "Effects", BankKind::Effects, Layer::Effects, &effects, width);
    out
}
/// A group's controls' identity: "knob" for knobs and encoders, and so on; empty for notes.
fn identity(kind: &str) -> &'static str {
    match kind {
        "knobs" | "encoders" => "knob",
        "faders" => "fader",
        "buttons" => "button",
        "wheels" => "wheel",
        "touchstrip" => "strip",
        "jog" => "jog",
        "pedal" | "expression" => "pedal",
        "footswitches" => "footswitch",
        "aftertouch" => "aftertouch",
        "breath" => "breath",
        "lever" => "lever",
        "joystick" => "joystick",
        "ribbon" => "ribbon",
        _ => "",
    }
}
fn bank_name(kind: BankKind) -> &'static str {
    ROLE_BANKS.iter().find(|r| r.0 == kind).map_or(if kind == BankKind::Effects { "Effects" } else { "Assign" }, |r| r.1)
}

/// assignmentName: a target's name as the views show it ("Piano level", "Basic Synth: Cutoff"); empty when it is gone.
fn assignment_name(s: &AssignmentSource, a: &Assignment) -> String {
    match a.kind {
        AssignmentKind::None => String::new(),
        AssignmentKind::Parameter => {
            s.nodes.get(&a.node).and_then(|n| n.params.iter().find(|p| p.id == a.param).map(|p| format!("{}: {}", n.name, p.name))).unwrap_or_default()
        }
        AssignmentKind::Control => s.controls.iter().find(|m| m.id == a.id).map_or(String::new(), |m| m.name.clone()),
        AssignmentKind::PartLevel => part_of(s, a.id).map_or(String::new(), |p| format!("{} level", p.name)),
        AssignmentKind::PartMute => part_of(s, a.id).map_or(String::new(), |p| format!("{} mute", p.name)),
        AssignmentKind::Scene if a.id == 0 => "Scene by value".to_owned(),
        AssignmentKind::Scene => s.scenes.iter().find(|(id, _)| *id == a.id).map_or(String::new(), |(_, n)| n.clone()),
        AssignmentKind::Panic => "Panic".to_owned(),
        AssignmentKind::SendLevel => match (part_of(s, a.id), part_of(s, a.param)) {
            (Some(p), Some(bus)) if p.sends.iter().any(|x| x.bus == a.param) => format!("{} to {}", p.name, bus.name),
            _ => String::new(),
        },
        AssignmentKind::Bypass => s.nodes.get(&a.node).map_or(String::new(), |n| format!("{} bypass", n.name)),
        AssignmentKind::Transport => "Play / Stop".to_owned(),
        AssignmentKind::PartPan => part_of(s, a.id).map_or(String::new(), |p| format!("{} pan", p.name)),
        AssignmentKind::RoleOffset => role_offset_label(a.param),
    }
}

/// knobBanks: the banks a group `width` wide pages through.
fn knob_banks(s: &AssignmentSource, part: u32, width: u32) -> Vec<Bank> {
    let b = banks_of(s, part, width);
    b.assign.into_iter().chain(b.roles).chain(b.effects).collect()
}
/// bankOf: the bank of one kind (the `index`th Assign or Effects bank), blank and named for its kind when there is none.
fn bank_of(s: &AssignmentSource, part: u32, width: u32, kind: BankKind, index: u32) -> Bank {
    let b = banks_of(s, part, width);
    let list = match kind {
        BankKind::Assign => b.assign,
        BankKind::Effects => b.effects,
        _ => b.roles,
    };
    if let Some(bank) = list.into_iter().filter(|bank| bank.kind == kind).nth(index as usize) {
        return bank;
    }
    // No part selected and a role bank requested: fill with performance-wide role offsets.
    if part_of(s, part).is_none() && index == 0 {
        if let Some((_, name, roles)) = ROLE_BANKS.iter().find(|r| r.0 == kind) {
            let order = fader_order(&s.parts);
            let mut b = blank(name, kind, width.max(1));
            b.layer = Layer::Convention;
            let mut any = false;
            for (k, role) in roles.iter().enumerate().take(width.max(1) as usize) {
                if let Some(id) = role_id(role) {
                    if has_role(s, &order, id) {
                        b.set(k, role_offset(id));
                        any = true;
                    }
                }
            }
            if any {
                return b;
            }
        }
    }
    blank(bank_name(kind), kind, width.max(1))
}

/// The bank for PanLevel or Ctrl mode, overriding the paged knob_banks.
fn knob_bank_override(s: &AssignmentSource, part: u32, width: u32, order: &[&Part]) -> Bank {
    let width = width.max(1);
    match s.knob_bank {
        KnobBank::PanLevel => {
            let mut b = blank("Pan", BankKind::Assign, width);
            b.layer = Layer::Convention;
            let skip = if s.zone_offset { 8 } else { 0 };
            for (i, p) in order.iter().skip(skip).enumerate().take(width as usize) {
                b.set(i, of(AssignmentKind::PartPan, p.id, format!("{} pan", p.name)));
            }
            b
        }
        KnobBank::Ctrl => {
            let mut b = blank("Ctrl", BankKind::Assign, width);
            let Some(p) = part_of(s, part) else {
                // No part selected: performance-wide relative offsets and bus levels.
                b.layer = Layer::Convention;
                // Attack, Release offsets at 0-1.
                for (slot, role) in [(0, 9_u32), (1, 12)] {
                    if slot >= width as usize { break; }
                    if has_role(s, order, role) { b.set(slot, role_offset(role)); }
                }
                // Bus levels at 2-3.
                let buses: Vec<&Part> = order.iter().copied().filter(|p| p.input.kind == InputKind::Bus).take(2).collect();
                for (i, bus) in buses.iter().enumerate() {
                    let slot = 2 + i;
                    if slot >= width as usize { break; }
                    b.set(slot, of(AssignmentKind::PartLevel, bus.id, format!("{} level", bus.name)));
                }
                // Low Gain, Mid Gain, High Gain: direct Master EQ if a bus has one, else RoleOffset.
                let master_eq = order.iter().copied()
                    .filter(|p| p.input.kind == InputKind::Bus)
                    .flat_map(|p| nodes_of(s, p))
                    .find(|n| n.effect && n.params.iter().any(|p| matches!(p.role.as_str(), "lowGain" | "midGain" | "highGain")));
                if let Some(eq) = master_eq {
                    for (slot, role) in [(4, "lowGain"), (5, "midGain"), (6, "highGain")] {
                        if slot >= width as usize { break; }
                        if let Some(param) = eq.params.iter().find(|p| p.role == role) {
                            b.set(slot, parameter(eq, param));
                        }
                    }
                    if 7 < width as usize {
                        b.set(7, (Assignment { kind: AssignmentKind::Bypass, node: eq.node, param: 0, id: 0 }, format!("{} bypass", eq.name)));
                    }
                } else {
                    for (slot, role) in [(4, 17_u32), (5, 18), (6, 19)] {
                        if slot >= width as usize { break; }
                        if has_role(s, order, role) { b.set(slot, role_offset(role)); }
                    }
                }
                return b;
            };
            b.layer = Layer::Role;
            let nodes = nodes_of(s, p);
            // Attack, Release from instruments' roles.
            for (slot, role) in [(0, "attack"), (1, "release")] {
                if slot >= width as usize {
                    break;
                }
                for n in nodes.iter().filter(|n| !n.effect) {
                    if let Some(param) = n.params.iter().find(|p| p.role == role) {
                        b.set(slot, parameter(n, param));
                        break;
                    }
                }
            }
            // Reverb (send 0) and Chorus (send 1): the first two bus-type parts' sends.
            let buses: Vec<&Part> = order.iter().copied().filter(|p| p.input.kind == InputKind::Bus).take(2).collect();
            for (i, bus) in buses.iter().enumerate() {
                let slot = 2 + i;
                if slot >= width as usize {
                    break;
                }
                if p.sends.iter().any(|x| x.bus == bus.id) {
                    b.set(slot, of(AssignmentKind::SendLevel, p.id, format!("{} to {}", p.name, bus.name)));
                    if let Some(s) = b.slots.get_mut(slot) { s.0.param = bus.id; }
                }
            }
            // Low Gain, Mid Gain, High Gain from EQ roles (any node, including effects).
            let mut eq_node_id = None;
            for (i, role) in [(4, "lowGain"), (5, "midGain"), (6, "highGain")] {
                if i >= width as usize {
                    break;
                }
                for n in &nodes {
                    if let Some(param) = n.params.iter().find(|p| p.role == role) {
                        b.set(i, parameter(n, param));
                        if eq_node_id.is_none() {
                            eq_node_id = Some(n.node);
                        }
                        break;
                    }
                }
            }
            // EQ On: bypass the EQ node. Prefer an effect with EQ gain params; otherwise
            // the first effect (the EQ may be built into the instrument).
            if 7 < width as usize {
                let eq_effect = nodes.iter()
                    .find(|n| n.effect && n.params.iter().any(|p| matches!(p.role.as_str(), "lowGain" | "midGain" | "highGain")))
                    .or_else(|| eq_node_id.and_then(|id| nodes.iter().find(|n| n.node == id)).filter(|n| n.effect))
                    .or_else(|| nodes.iter().find(|n| n.effect));
                if let Some(n) = eq_effect {
                    b.set(7, (Assignment { kind: AssignmentKind::Bypass, node: n.node, param: 0, id: 0 }, format!("{} bypass", n.name)));
                }
            }
            b
        }
        #[allow(clippy::unreachable)]
        KnobBank::Assign => unreachable!(),
    }
}

/// resolveControls: every assignable control of the device (screen and assign groups) with what it plays now.
pub fn resolve_controls(s: &AssignmentSource, groups: &[ControlGroup], part: u32, positions: &[u32]) -> Vec<ResolvedControl> {
    let mut out = Vec::new();
    // 1. Overrides, where what they name is still there; 2. the selected part's Sound's own, or for a control with a
    // function, each part's.
    let overridden = |r: &mut ResolvedControl| {
        for layer in [Layer::Override, Layer::Sound] {
            // Between them the system-wide scene select, which with no scene to choose leaves the control to the layers below.
            if layer == Layer::Sound && r.layer != Layer::Override && r.control == s.scene_select && !s.scenes.is_empty() {
                r.target = Assignment { kind: AssignmentKind::Scene, node: 0, param: 0, id: 0 };
                (r.layer, r.label) = (Layer::System, assignment_name(s, &r.target));
                r.bank.clear();
                return;
            }
            for o in &s.overrides {
                if layer == Layer::Sound && r.layer == Layer::Override {
                    return; // the Performance's replaces the Sounds'
                }
                if o.control != r.control || (layer == Layer::Override) != (o.part == 0) || (o.part != 0 && part_of(s, o.part).is_none()) {
                    continue;
                }
                let name = assignment_name(s, &o.target);
                if name.is_empty() {
                    continue;
                }
                if layer == Layer::Override && r.layer == Layer::Override {
                    r.also.push(o.target); // stacked
                    continue;
                }
                if layer == Layer::Sound && !r.function.is_empty() {
                    r.parts.push((o.part, o.target));
                    continue;
                }
                if layer == Layer::Sound && o.part != part {
                    continue;
                }
                (r.target, r.layer, r.label, r.passes) = (o.target, layer, name, o.passes && layer == Layer::Override);
                r.bank.clear();
                if layer == Layer::Sound {
                    return;
                }
            }
        }
    };
    let mut numbers: BTreeMap<&str, u32> = BTreeMap::new(); // per identity, across groups
    let order = fader_order(&s.parts);
    for (g, group) in groups.iter().enumerate() {
        let screen = group.role == GroupRole::Screen;
        let name = if screen { "screen" } else { identity(&group.kind) };
        if (!screen && group.role != GroupRole::Assign) || name.is_empty() {
            continue;
        }
        let at = positions.get(g).copied().unwrap_or(0);
        // What the group plays now, a slot per control.
        let mut b = blank("", BankKind::Assign, group.count.max(1));
        let levels = |b: &mut Bank, parts: &[&Part], kind: AssignmentKind, suffix: &str| {
            for (i, p) in parts.iter().enumerate().take(group.count as usize) {
                b.set(i, of(kind, p.id, format!("{}{suffix}", p.name)));
            }
            b.layer = Layer::Convention;
        };
        let kind = group.kind.as_str();
        let mut apply_overrides = true;
        if screen && !s.screen.params.is_empty() {
            // An editor page shown: its top parameters by priority.
            for (i, a) in s.screen.params.iter().enumerate().take(group.count as usize) {
                b.set(i, (*a, assignment_name(s, a)));
            }
            b.name.clone_from(&s.screen.name);
            b.layer = Layer::Editor;
        } else if kind == "faders" {
            // 4. Faders by their mode: part levels, the part's Levels bank, or the audio parts' levels.
            // zone9to16 in PanLevel mode shifts to parts 9-16.
            let mode = group.modes.get(at as usize % group.modes.len().max(1)).map_or("part", String::as_str).to_owned();
            let skip = if s.zone_offset && s.knob_bank == KnobBank::PanLevel { 8 } else { 0 };
            if mode == "element" {
                b = bank_of(s, part, group.count, BankKind::Levels, 0);
            } else if mode == "audio" {
                let audio: Vec<&Part> = order.iter().copied().filter(|p| p.input.kind == InputKind::Audio).collect();
                levels(&mut b, &audio, AssignmentKind::PartLevel, " level");
            } else {
                let shifted: Vec<&Part> = order.iter().copied().skip(skip).collect();
                levels(&mut b, &shifted, AssignmentKind::PartLevel, " level");
            }
            b.name = mode;
        } else if kind == "buttons" && group.scenes {
            for (i, (id, n)) in s.scenes.iter().enumerate().take(group.count as usize) {
                b.set(i, of(AssignmentKind::Scene, *id, n.clone()));
            }
            b.layer = Layer::Convention;
        } else if kind == "buttons" && group.switches {
            // assignable switches: nothing until assigned
        } else if kind == "buttons" && group.panic {
            for i in 0..group.count as usize {
                b.set(i, of(AssignmentKind::Panic, 0, "Panic".to_owned()));
            }
            b.layer = Layer::Convention;
        } else if kind == "buttons" {
            let skip = if s.zone_offset { 8 } else { 0 };
            let shifted: Vec<&Part> = order.iter().copied().skip(skip).collect();
            levels(&mut b, &shifted, AssignmentKind::PartMute, " mute");
        } else if !group.functions.is_empty() || (group.rows.is_empty() && !group.paged && kind != "knobs" && kind != "encoders") {
            // passed through, or nothing until assigned
        } else if let Some(row) = group.rows.get(at as usize % group.rows.len().max(1)) {
            // A hardware row: its bank, the Nth of its kind for the Nth row naming that kind.
            let place = at as usize % group.rows.len();
            let index = group.rows.iter().take(place).filter(|r| r.bank == row.bank).count() as u32;
            b = bank_of(s, part, group.count, row.bank, index);
            b.name.clone_from(&row.name);
            if kind == "knobs" || kind == "encoders" {
                apply_overrides = row.bank == BankKind::Assign && index == 0;
            }
        } else if s.knob_bank != KnobBank::Assign && group.paged {
            b = knob_bank_override(s, part, group.count, &order);
            if kind == "knobs" || kind == "encoders" {
                apply_overrides = false;
            }
        } else {
            let banks = knob_banks(s, part, group.count);
            let idx = at as usize % banks.len().max(1);
            if let Some(bank) = banks.get(idx) {
                b = bank.clone();
                if kind == "knobs" || kind == "encoders" {
                    apply_overrides = idx == 0;
                }
            }
        }
        for i in 0..group.count {
            // Switches are button:1 up on every device; the other buttons count on from 101, so a switch's number never
            // depends on them.
            let convention = name == "button" && !group.switches;
            let number = if convention {
                let n = numbers.entry("button>").or_default();
                *n += 1;
                FIRST_CONVENTION_BUTTON - 1 + *n
            } else {
                let n = numbers.entry(name).or_default();
                *n += 1;
                *n
            };
            let at = i as usize;
            let mut r = ResolvedControl {
                control: format!("{name}:{number}"),
                group: g,
                index: i,
                target: b.slots.get(at).map_or(Assignment::default(), |s| s.0),
                layer: Layer::None,
                label: b.slots.get(at).map_or(String::new(), |s| s.1.clone()),
                bank: b.name.clone(),
                function: String::new(),
                passes: false,
                momentary: false,
                parts: Vec::new(),
                also: Vec::new(),
                follows: String::new(),
                rest: f64::NAN,
            };
            if let Some(f) = group.functions.get(at) {
                (r.label, r.function) = (f.clone(), f.clone());
            }
            if let Some(f) = group.follows.get(at) {
                r.follows.clone_from(f);
            }
            r.momentary = s.momentary.binary_search(&r.control).is_ok();
            if let Some(&rest) = group.rest.get(at) {
                r.rest = rest;
            }
            if r.target.kind != AssignmentKind::None {
                r.layer = b.layer;
            }
            if !screen && apply_overrides {
                overridden(&mut r); // screen knobs play what the screen shows; Bank 2+ / non-Assign rows keep their bank (#999)
            }
            out.push(r);
        }
    }
    // After the device's own, the assigned controls no profile describes: nothing by default.
    for &(channel, number) in &s.ccs {
        let control = cc_name(channel, number);
        let momentary = s.momentary.binary_search(&control).is_ok();
        let mut r = ResolvedControl { control, group: NO_GROUP, momentary, rest: f64::NAN, ..ResolvedControl::default() };
        overridden(&mut r);
        out.push(r);
    }
    out
}

/// Control::ControlState: what assignments.controls shows of a control.
pub struct ControlState {
    pub control: String,
    pub function: String,
    pub follows: String,
    pub status: &'static str,
    pub default_target: Assignment,
    pub default_label: String,
    pub default_layer: &'static str,
    pub target: Assignment,
    pub label: String,
    pub layer: &'static str,
    pub also: Vec<Assignment>,
    pub parts: Vec<(u32, Assignment)>,
    pub passes: bool,
    pub unlinked: bool,
    pub momentary: bool,
}

/// The Session's physical controls: the Performance's overrides, the extra inputs it has unlinked from the controls
/// they follow (sorted), its switches set not to latch (sorted), and what the Play screen shows of them.
#[derive(Default)]
pub(super) struct Physical {
    pub(super) assignments: Vec<AssignmentOverride>,
    pub(super) unlinked: Vec<String>,
    pub(super) momentary: Vec<String>,
    pub(super) play: PlayView,
}

const NOT_A_CONTROL: &str =
    "a physical control is knob:N, fader:N, button:N, wheel:N, strip:N, jog:N, pedal:N, footswitch:N, aftertouch:N, breath:N, lever:N, joystick:N, ribbon:N or cc:CHANNEL:NUMBER";

impl Session {
    /// assignmentSource, from the graph state as it is now (Session::graphState) and the overrides given.
    pub(super) fn assignment_source(&self, overrides: Vec<AssignmentOverride>) -> AssignmentSource {
        let mut s = AssignmentSource {
            parts: self.parts.clone(),
            controls: self.controls.list.clone(),
            scenes: self.scenes.list.iter().map(|x| (x.id, x.name.clone())).collect(),
            overrides,
            // The Performance's whatever `overrides` leaves out, so a control has a place among the defaults too.
            ccs: self.physical.assignments.iter().map(|o| o.control.as_str()).chain([self.scene_select.as_str()]).filter_map(cc_control).collect(),
            ..AssignmentSource::default()
        };
        for p in &self.parts {
            for id in flatten(p) {
                if s.nodes.contains_key(&id) {
                    continue;
                }
                let mut n = AssignableNode {
                    node: id,
                    name: self.nodes.get(&id).cloned().unwrap_or_else(|| "Plugin".to_owned()),
                    effect: false,
                    instrument: false,
                    params: Vec::new(),
                };
                // An effect takes audio in and gives audio out; an instrument only gives it.
                if let Some(node) = self.graph.node(id) {
                    let channels = |input| node.host.ports(input, |ps| ps.iter().map(|p| p.channels).sum::<u32>());
                    let (inputs, outputs) = (channels(true), channels(false));
                    (n.effect, n.instrument) = (inputs != 0 && outputs != 0, outputs != 0 && inputs == 0);
                }
                // Declared roles; a plugin declaring none, the roles its names suggest.
                let params = self.parameters(id).unwrap_or_default();
                let declared = params.iter().any(|p| p.role != 0);
                for p in &params {
                    let (name, module) = (p.name.to_string_lossy(), p.module.to_string_lossy());
                    let role = if declared { role_name(p.role).to_owned() } else { role_from_name(&name, &module) };
                    n.params.push(AssignableParam {
                        id: p.id,
                        name: name.into_owned(),
                        role,
                        priority: p.priority,
                        stepped: p.flags & CLAP_PARAM_IS_STEPPED != 0,
                    });
                }
                s.nodes.insert(id, n);
            }
        }
        s
    }

    /// ControllerInput::resolved: what the controls resolve to for `part` at the groups' positions; defaults: with only
    /// the Sounds' own assignments, not the Performance's, and no editor page.
    fn resolved(&self, part: u32, defaults: bool) -> Vec<ResolvedControl> {
        let mut overrides = self.physical.assignments.clone();
        if defaults {
            overrides.retain(|o| o.part != 0);
        }
        let mut source = self.assignment_source(overrides);
        if !defaults {
            source.screen.clone_from(&self.controller.screen);
        }
        source.momentary.clone_from(&self.physical.momentary);
        source.scene_select.clone_from(&self.scene_select);
        resolve_controls(&source, &self.controller.groups, part, &self.controller.positions)
    }

    /// Session::controllerSurface: the device's groups, the part their banks play and each group's position.
    pub fn controller_surface(&self) -> (&[ControlGroup], u32, &[u32]) {
        (&self.controller.groups, self.controller.part, &self.controller.positions)
    }
    /// What each control plays for `part` now: its group, its place in it and its target (a control surface's feedback).
    pub fn resolved_controls(&self, part: u32) -> Vec<(usize, u32, Assignment)> {
        self.resolved(part, false).into_iter().map(|r| (r.group, r.index, r.target)).collect()
    }
    /// knobBanks: the banks a group `width` wide pages through for `part`, what each slot plays.
    pub fn knob_banks(&self, part: u32, width: u32) -> Vec<Vec<Assignment>> {
        let source = self.assignment_source(self.physical.assignments.clone());
        knob_banks(&source, part, width).into_iter().map(|b| b.slots.into_iter().map(|slot| slot.0).collect()).collect()
    }

    /// ControllerInput::functions: each control with a function and the function's name ("modulation").
    fn functions(&self) -> BTreeMap<String, String> {
        resolve_controls(&AssignmentSource::default(), &self.controller.groups, 0, &[])
            .into_iter()
            .filter(|r| !r.function.is_empty())
            .map(|r| (r.control, r.function))
            .collect()
    }

    pub fn assignments(&self) -> &[AssignmentOverride] {
        &self.physical.assignments
    }
    pub fn unlinked(&self) -> &[String] {
        &self.physical.unlinked
    }
    pub fn momentary(&self) -> &[String] {
        &self.physical.momentary
    }

    /// Session::link: an extra input follows the control it drives by default, or not.
    pub fn link(&mut self, control: &str, linked: bool) -> Result<(), String> {
        if !valid_physical_control(control) {
            return Err(NOT_A_CONTROL.to_owned());
        }
        let at = self.physical.unlinked.iter().position(|c| c == control);
        match at {
            Some(i) if linked => {
                self.physical.unlinked.remove(i);
            }
            None if !linked => {
                self.physical.unlinked.push(control.to_owned());
                self.physical.unlinked.sort();
            }
            _ => return Ok(()),
        }
        self.controller.set_unlinked(&self.physical.unlinked);
        Ok(())
    }

    /// Session::latch: a button or footswitch toggles (latches), or is on only while held.
    pub fn latch(&mut self, control: &str, latch: bool) -> Result<(), String> {
        if !valid_physical_control(control) || !press_control(control) {
            return Err("only a button:N, footswitch:N or cc:CHANNEL:NUMBER latches or not".to_owned());
        }
        let m = &mut self.physical.momentary;
        match (m.binary_search_by(|c| c.as_str().cmp(control)), latch) {
            (Ok(i), true) => {
                m.remove(i);
            }
            (Err(i), false) => m.insert(i, control.to_owned()),
            _ => return Ok(()),
        }
        self.controller.invalidate();
        Ok(())
    }

    /// Session::playView: what the Play screen shows for the Performance.
    pub fn play_view(&self) -> &PlayView {
        &self.physical.play
    }
    pub fn set_play_view(&mut self, view: &str) -> Result<(), String> {
        self.physical.play.set_view(view)
    }
    pub fn set_play_label(&mut self, control: &str, label: &str) -> Result<(), String> {
        self.physical.play.set_label(control, label)
    }
    /// Whether `set_play_pages` would take these: each of a plugin in the Performance.
    pub fn check_play_pages(&self, pages: &[(u32, String)]) -> Result<(), String> {
        if pages.iter().any(|(n, _)| !self.nodes.contains_key(n)) {
            return Err("a page is of a plugin in the Performance".to_owned());
        }
        PlayView::check_pages(pages)
    }
    pub fn set_play_pages(&mut self, pages: Vec<(u32, String)>) -> Result<(), String> {
        self.check_play_pages(&pages)?;
        self.physical.play.set_pages(pages)
    }

    /// Session::inputFor: a part's input with the controllers a Sound's own assignment replaces turned off.
    pub(super) fn input_for(&self, part: &Part, assignments: &[AssignmentOverride]) -> PartInput {
        let mut input = part.input.clone();
        // Notes from another part's plugins bring that plugin's controllers, not the panel's.
        if input.part != 0 || !assignments.iter().any(|o| o.part == part.id && !o.passes) {
            return input;
        }
        let functions = self.functions();
        for o in assignments.iter().filter(|o| o.part == part.id && !o.passes) {
            let Some(f) = functions.get(&o.control) else { continue };
            // A class's two bits set to 1: receive none (PedalReceive::None).
            if let Some(k) = FUNCTION_NAMES.iter().position(|n| n == f) {
                input.functions = (input.functions & !(3 << (2 * k))) | 1 << (2 * k);
            } else if let Some(k) = PEDAL_NAMES.iter().position(|n| n == f) {
                input.pedals = (input.pedals & !(3 << (2 * k))) | 1 << (2 * k);
            }
        }
        input
    }

    /// Session::assign: what a control plays, the Performance's (part 0) or a part's Sound's own.
    pub fn assign(&mut self, control: &str, target: Assignment, part: u32, passes: bool) -> Result<(), String> {
        self.assign_to(control, target, part, passes, false)
    }
    /// Session::addAssignment: one more target stacked on the Performance's assignment of a control.
    pub fn add_assignment(&mut self, control: &str, target: Assignment) -> Result<(), String> {
        self.assign_to(control, target, 0, false, target.kind != AssignmentKind::None)
    }

    fn assign_to(&mut self, control: &str, target: Assignment, part: u32, passes: bool, stack: bool) -> Result<(), String> {
        if !valid_physical_control(control) {
            return Err(NOT_A_CONTROL.to_owned());
        }
        if part != 0 {
            // A Sound's own assignment plays only its own plugins and controls.
            let own_nodes = self.nodes_of(part)?;
            let own = match target.kind {
                AssignmentKind::None => true,
                AssignmentKind::Parameter => own_nodes.contains(&target.node),
                AssignmentKind::Control => self.controls.list.iter().any(|m| m.id == target.id && m.part == part),
                _ => false,
            };
            if !own {
                return Err("a Sound's assignment plays its own plugins and controls".to_owned());
            }
        }
        match target.kind {
            AssignmentKind::None => {}
            AssignmentKind::Parameter => {
                if !self.nodes.contains_key(&target.node) {
                    return Err("unknown node".to_owned());
                }
                if !self.has_parameter(target.node, target.param) {
                    return Err("unknown parameter".to_owned());
                }
            }
            AssignmentKind::Control => {
                self.controls.list.iter().find(|m| m.id == target.id).ok_or("unknown control")?;
            }
            AssignmentKind::PartLevel | AssignmentKind::PartMute | AssignmentKind::PartPan => {
                self.find_part(target.id)?;
            }
            AssignmentKind::Scene => {
                if target.id != 0 && !self.scenes.list.iter().any(|s| s.id == target.id) {
                    return Err("unknown scene".to_owned());
                }
            }
            AssignmentKind::Panic => {
                if !press_control(control) {
                    return Err("panic is a button's, a footswitch's or a cc's".to_owned());
                }
            }
            AssignmentKind::SendLevel => {
                if !self.find_part(target.id)?.sends.iter().any(|x| x.bus == target.param) {
                    return Err("no such send".to_owned());
                }
            }
            AssignmentKind::Bypass => {
                if !self.nodes.contains_key(&target.node) {
                    return Err("unknown node".to_owned());
                }
            }
            AssignmentKind::Transport => {
                if !press_control(control) {
                    return Err("the transport is a button's, a footswitch's or a cc's".to_owned());
                }
            }
            AssignmentKind::RoleOffset => return Err("a role offset is not assignable".to_owned()),
        }
        let before = if part != 0 { Some(self.input_for(self.find_part(part)?, &self.physical.assignments)) } else { None };
        self.physical.assignments.retain(|o| !(o.control == control && o.part == part && (!stack || o.target == target)));
        if target.kind != AssignmentKind::None {
            self.physical.assignments.push(AssignmentOverride { control: control.to_owned(), target, part, passes });
        }
        self.controller.invalidate();
        if let Some(before) = before {
            // The part's zones follow which controllers a Sound's assignment replaces.
            if self.input_for(self.find_part(part)?, &self.physical.assignments) != before {
                self.build_parts()?;
                self.sync_wires()?;
            }
        }
        Ok(())
    }

    /// Session::setSceneSelect: the control that selects scenes by value in every Performance with scenes; empty: none.
    /// System-wide, kept in the engine's data folder beside keep-tempo: not the Performance's, so no undo step.
    /// `control` is a valid_scene_select.
    pub fn set_scene_select(&mut self, control: &str) -> Result<(), String> {
        crate::files::write_atomically(&crate::files::data_home()?.join("scene-select"), &format!("{control}\n"))?;
        control.clone_into(&mut self.scene_select);
        self.controller.invalidate();
        Ok(())
    }
    pub fn scene_select(&self) -> &str {
        &self.scene_select
    }

    /// Session::resetControl: a control back to its defaults: no overrides, linked, latching.
    pub fn reset_control(&mut self, control: &str) -> Result<(), String> {
        if !valid_physical_control(control) {
            return Err("not a physical control".to_owned());
        }
        let mut before = Vec::new();
        for o in self.physical.assignments.iter().filter(|o| o.control == control && o.part != 0 && !o.passes) {
            before.push((o.part, self.input_for(self.find_part(o.part)?, &self.physical.assignments)));
        }
        self.physical.assignments.retain(|o| o.control != control);
        if let Some(at) = self.physical.unlinked.iter().position(|c| c == control) {
            self.physical.unlinked.remove(at);
            self.controller.set_unlinked(&self.physical.unlinked);
        }
        if press_control(control) {
            self.latch(control, true)?;
        }
        self.controller.invalidate();
        let mut changed = false;
        for (part, input) in &before {
            changed = changed || self.input_for(self.find_part(*part)?, &self.physical.assignments) != *input;
        }
        if changed {
            // the part's zones follow which controllers a Sound's assignment replaces, as in assign()
            self.build_parts()?;
            self.sync_wires()?;
        }
        Ok(())
    }

    /// Session::controlStates: each control with its default and what it plays now.
    pub fn control_states(&self, part: u32) -> Vec<ControlState> {
        let (now, built) = (self.resolved(part, false), self.resolved(part, true));
        let unlinked: BTreeSet<&str> = self.physical.unlinked.iter().map(String::as_str).collect();
        now.into_iter()
            .zip(built)
            .map(|(r, d)| ControlState {
                unlinked: unlinked.contains(r.control.as_str()),
                status: if r.layer != Layer::Override {
                    "default"
                } else if d.target.kind == AssignmentKind::None {
                    "custom"
                } else {
                    "replaced"
                },
                control: r.control,
                function: r.function,
                follows: r.follows,
                default_target: d.target,
                default_label: d.label,
                default_layer: layer_name(d.layer),
                target: r.target,
                label: r.label,
                layer: layer_name(r.layer),
                also: r.also,
                parts: r.parts,
                passes: r.passes,
                momentary: r.momentary,
            })
            .collect()
    }

    /// Session::takeUp: what a part's plugins' parameters are by default, made the Performance's own (stacked)
    /// assignments; the number added. With `node`, that plugin's parameters only.
    pub fn take_up(&mut self, part: u32, node: Option<u32>) -> Result<u32, String> {
        let mut own = self.nodes_of(part)?;
        if let Some(node) = node {
            if !own.contains(&node) {
                return Err("the node is not in this part".to_owned());
            }
            own = BTreeSet::from([node]);
        }
        let mut added = 0;
        for r in self.resolved(part, true) {
            if r.control.starts_with("screen:") || !r.function.is_empty() || r.target.kind != AssignmentKind::Parameter || !own.contains(&r.target.node) {
                continue;
            }
            if self.physical.assignments.iter().any(|o| o.control == r.control && o.part == 0 && o.target == r.target) {
                continue;
            }
            self.assign_to(&r.control, r.target, 0, false, true)?;
            added += 1;
        }
        Ok(added)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_controls_are_named_strictly() {
        for good in ["knob:1", "button:999", "ribbon:10", "cc:1:0", "cc:16:119"] {
            assert!(valid_physical_control(good), "{good}");
        }
        for bad in ["knob:0", "knob:01", "knob:1000", "knob:", "slider:1", "knob1", "knob:-1", "knob:1:2", "knob:\u{661}", "cc:1", "cc:0:7", "cc:17:7", "cc:1:120", "cc:1:07", "cc:+1:7", "cc:1:7:7", "cc:1:"] {
            assert!(!valid_physical_control(bad), "{bad}");
        }
    }

    /// The saved system-wide scene select (issue #15): read by a new Session, and a damaged file is none.
    #[test]
    fn the_scene_select_is_saved_and_a_damaged_one_is_none() -> Result<(), String> {
        let home = std::env::temp_dir().join(format!("oscairn-scene-select-{}", std::process::id()));
        crate::files::TEST_DATA_HOME.set(Some(home.clone()));
        let mut session = Session::new(48000.0, 64)?;
        assert_eq!(session.scene_select(), "");
        session.set_scene_select("fader:8")?;
        assert_eq!(Session::new(48000.0, 64)?.scene_select(), "fader:8");
        for damaged in [&b"button:1\n"[..], b"../../x\n", b"", b"\xff\xfe fader:8\n"] {
            std::fs::write(home.join("scene-select"), damaged).map_err(|e| e.to_string())?;
            assert_eq!(Session::new(48000.0, 64)?.scene_select(), "", "{damaged:?}");
        }
        crate::files::TEST_DATA_HOME.set(None);
        std::fs::remove_dir_all(home).map_err(|e| e.to_string())
    }

    // The banks' and rows' names each control resolves with (#667 item 10), as physical_controls.cpp checks them: no
    // answer shows them, so they are held here. A part playing an instrument of two parameters and an effect.
    #[test]
    fn controls_resolve_with_their_banks_names() {
        use super::super::controller_input::GroupRow;
        let param = |id: u32, name: &str, role: &str| AssignableParam { id, name: name.to_owned(), role: role.to_owned(), priority: 0, stepped: false };
        let node = |node: u32, name: &str, effect: bool, params: Vec<AssignableParam>| AssignableNode {
            node,
            name: name.to_owned(),
            effect,
            instrument: !effect,
            params,
        };
        let part = |id: u32, name: &str, kind: InputKind, chain: Vec<u32>| Part {
            id,
            name: name.to_owned(),
            input: PartInput { kind, ..PartInput::default() },
            chain,
            splits: Vec::new(),
            output: 0,
            bus: 0,
            level: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            sends: Vec::new(),
            from: Default::default(),
            midi_out: Default::default(),
            key: None,
            groups: Vec::new(),
        };
        let source = |roles: bool| AssignmentSource {
            parts: vec![part(1, "Keys", InputKind::Notes, vec![1, 2]), part(2, "Mic", InputKind::Audio, Vec::new())],
            nodes: [
                (
                    1,
                    node(
                        1,
                        "synth",
                        false,
                        vec![param(7, "Gain", if roles { "resonance" } else { "" }), param(99, "Velocity", if roles { "level1" } else { "" })],
                    ),
                ),
                (2, node(2, "fx", true, vec![param(1, "Wet", "")])),
            ]
            .into(),
            ..AssignmentSource::default()
        };
        let group = |role: GroupRole, kind: &str, count: u32| ControlGroup { role, kind: kind.to_owned(), count, ..ControlGroup::default() };
        let bank = |all: &[ResolvedControl], control: &str| all.iter().find(|r| r.control == control).map(|r| r.bank.clone()).unwrap_or_default();
        // The KICK: four assignable knobs, paged.
        let kick = [group(GroupRole::Assign, "knobs", 4), group(GroupRole::Fixed, "knobs", 3)];
        assert_eq!(bank(&resolve_controls(&source(false), &kick, 1, &[0]), "knob:1"), "Assign 1\u{2013}4");
        // The MODX M: six screen knobs, four knobs in six rows, eight faders in three modes.
        let row = |name: &str, bank: BankKind| GroupRow { name: name.to_owned(), bank };
        let mut knobs = group(GroupRole::Assign, "knobs", 4);
        knobs.rows = vec![
            row("Assign 1", BankKind::Assign),
            row("Assign 2", BankKind::Assign),
            row("Tone", BankKind::Filter),
            row("EG", BankKind::AmpEG),
            row("EQ", BankKind::EQ),
            row("Effects", BankKind::Effects),
        ];
        let mut faders = group(GroupRole::Assign, "faders", 8);
        faders.modes = vec!["part".into(), "element".into(), "audio".into()];
        let modx = [group(GroupRole::Screen, "knobs", 6), knobs, faders];
        let all = resolve_controls(&source(false), &modx, 1, &[0, 0, 0]);
        assert_eq!((bank(&all, "screen:1"), bank(&all, "knob:1"), bank(&all, "fader:1")), ("Assign 1\u{2013}6".into(), "Assign 1".into(), "part".into()));
        assert_eq!(bank(&resolve_controls(&source(false), &modx, 1, &[0, 1, 0]), "knob:1"), "Assign 2");
        assert_eq!(bank(&resolve_controls(&source(true), &modx, 1, &[0, 2, 0]), "knob:1"), "Tone");
        assert_eq!(bank(&resolve_controls(&source(false), &modx, 1, &[0, 5, 0]), "knob:1"), "Effects");
        assert_eq!(bank(&resolve_controls(&source(true), &modx, 1, &[0, 0, 1]), "fader:1"), "element");
        // An eight-knob device: banks eight wide.
        let eight = [group(GroupRole::Assign, "encoders", 8), group(GroupRole::Assign, "buttons", 4)];
        assert_eq!(bank(&resolve_controls(&source(false), &eight, 1, &[0, 0]), "knob:1"), "Assign 1\u{2013}8");
    }

    /// A part of a note-playing synth and an effect, and what the layers below make of them (physical_controls.cpp's layers and roles).
    fn synth_and_effect(synth: Vec<(u32, &str, &str)>, fx: Vec<(u32, &str, &str, bool)>) -> AssignmentSource {
        let param = |id: u32, name: &str, role: &str, stepped: bool| AssignableParam { id, name: name.to_owned(), role: role.to_owned(), priority: 0, stepped };
        let node = |node: u32, name: &str, effect: bool, params: Vec<AssignableParam>| AssignableNode {
            node,
            name: name.to_owned(),
            effect,
            instrument: !effect,
            params,
        };
        let part = |id: u32, name: &str, chain: Vec<u32>| Part {
            id,
            name: name.to_owned(),
            input: PartInput::default(),
            chain,
            splits: Vec::new(),
            output: 0,
            bus: 0,
            level: 1.0,
            pan: 0.0,
            mute: false,
            solo: false,
            sends: Vec::new(),
            from: Default::default(),
            midi_out: Default::default(),
            key: None,
            groups: Vec::new(),
        };
        AssignmentSource {
            parts: vec![part(1, "Keys", vec![1, 2]), part(2, "Lead", Vec::new())],
            nodes: [
                (1, node(1, "synth", false, synth.into_iter().map(|(id, n, r)| param(id, n, r, false)).collect())),
                (2, node(2, "fx", true, fx.into_iter().map(|(id, n, r, st)| param(id, n, r, st)).collect())),
            ]
            .into(),
            ..AssignmentSource::default()
        }
    }
    fn parameter_of(node: u32, param: u32) -> Assignment {
        Assignment { kind: AssignmentKind::Parameter, node, param, id: 0 }
    }

    // The role banks as wide as the group (physical_controls.cpp's layers): a bank takes as many roles as the group is wide, a role the
    // plugin lacks is blank and a bank with none of its roles is left out; the effects bank skips a stepped first parameter.
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn role_banks_are_as_wide_as_the_group_and_leave_a_missing_role_blank() {
        let roles = || synth_and_effect(vec![(7, "Gain", "resonance"), (99, "Velocity", "velocity")], vec![(1, "Wet", "", false)]);
        let banks = knob_banks(&roles(), 1, 4);
        let names: Vec<&str> = banks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["Filter", "Effects 1\u{2013}4"], "four wide: Filter, and Amp EG left out, its velocity past the fourth role");
        assert!(
            banks[0].slots[1].0 == parameter_of(1, 7) && banks[0].slots[0].0.kind == AssignmentKind::None && banks[0].layer == Layer::Role,
            "resonance in the second slot"
        );
        assert_eq!(banks[1].layer, Layer::Effects);
        let banks = knob_banks(&roles(), 1, 6);
        let names: Vec<&str> = banks.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["Filter", "Amp EG", "Effects 1\u{2013}6"], "six wide: Amp EG joins");
        assert!(
            banks[1].slots.len() == 6 && banks[1].slots[5].0 == parameter_of(1, 99) && banks[1].slots[0].0.kind == AssignmentKind::None,
            "Amp EG takes its sixth role, velocity"
        );
        // Nothing declared: Assign from the first parameters, then the effects bank with the first continuous parameter of a stepped-first effect.
        let plain = synth_and_effect(vec![(7, "Gain", ""), (99, "Velocity", "")], vec![(1, "Mode", "", true), (2, "Depth", "", false)]);
        let banks = knob_banks(&plain, 1, 4);
        assert!(banks.len() == 2 && banks[0].name == "Assign 1\u{2013}4" && banks[0].layer == Layer::Role, "Assign from the sound's first parameters");
        assert!(banks[0].slots[0].0 == parameter_of(1, 7) && banks[0].slots[0].1 == "synth: Gain" && banks[0].slots[1].0 == parameter_of(1, 99), "their names");
        assert!(banks[0].slots[2].0.kind == AssignmentKind::None, "the rest blank");
        assert!(
            banks[1].layer == Layer::Effects && banks[1].slots[0].0 == parameter_of(2, 2),
            "the effects bank skips a stepped first parameter for the first continuous one"
        );
    }

    // The Basic Synth's declared roles through the banks, four and eight wide (physical_controls.cpp's roles): Filter with its cutoff and
    // blanks, Amp EG's four stages (its level, the eighth, left out at four wide), the Delay's Wet in Effects.
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn the_basic_synth_fills_the_filter_and_amp_eg_banks() {
        let source = synth_and_effect(
            vec![
                (1, "Brightness", "cutoff"),
                (2, "Level", "level"),
                (3, "Detune", ""),
                (4, "Attack", "attack"),
                (5, "Decay", "decay"),
                (6, "Sustain", "sustain"),
                (7, "Release", "release"),
            ],
            vec![(1, "Wet", "mix", false)],
        );
        let banks = knob_banks(&source, 1, 4);
        let stages = |b: &Bank| b.name == "Amp EG" && (0..4).all(|k| b.slots[k].0 == parameter_of(1, 4 + k as u32));
        assert!(
            banks.len() == 3
                && banks[0].name == "Filter"
                && banks[0].layer == Layer::Role
                && banks[0].slots[0].0 == parameter_of(1, 1)
                && banks[0].slots[0].1 == "synth: Brightness",
            "Filter, its cutoff first: {}",
            banks[0].name
        );
        assert!(
            banks[0].slots[1].0.kind == AssignmentKind::None && banks[0].slots[3].0.kind == AssignmentKind::None,
            "no resonance, envelope or key tracking: blank"
        );
        assert!(stages(&banks[1]) && banks[2].layer == Layer::Effects && banks[2].slots[0].0 == parameter_of(2, 1), "Amp EG's stages, and the Delay's Wet");
        let banks = knob_banks(&source, 1, 8);
        assert!(
            banks.len() == 3 && stages(&banks[1]) && banks[1].slots[7].0 == parameter_of(1, 2) && banks[1].slots[4].0.kind == AssignmentKind::None,
            "eight wide: the level, hold to key tracking blank"
        );
    }

    // Aftertouch (channel pressure) and breath (CC 2) are sources like the wheels: passed through, or assigned by identity. Assignable
    // switches are button:1 up whatever other buttons a device has; its scene and mute buttons count on from 101.
    #[test]
    fn aftertouch_breath_and_switches_are_numbered_and_resolve() {
        let group = |kind: &str, count: u32| ControlGroup { kind: kind.to_owned(), count, ..ControlGroup::default() };
        let (mut scenes, mut touch, mut breath, mut switches) = (group("buttons", 2), group("aftertouch", 1), group("breath", 1), group("buttons", 2));
        scenes.scenes = true;
        touch.functions = vec!["aftertouch".into()];
        breath.functions = vec!["breath".into()];
        switches.switches = true;
        let mut source = synth_and_effect(vec![(7, "Gain", "")], Vec::new());
        source.scenes = vec![(5, "Verse".to_owned())];
        let expressive = [scenes.clone(), touch, breath, switches];
        let find = |all: &[ResolvedControl], control: &str| all.iter().find(|r| r.control == control).cloned();
        let r = resolve_controls(&source, &expressive, 1, &[]);
        let (touch, breath) = (find(&r, "aftertouch:1"), find(&r, "breath:1"));
        assert!(
            touch.as_ref().is_some_and(|t| t.function == "aftertouch" && t.target.kind == AssignmentKind::None)
                && breath.is_some_and(|b| b.function == "breath"),
            "aftertouch and breath pass through with nothing assigned"
        );
        let (one, two) = (find(&r, "button:1"), find(&r, "button:2"));
        let scene = Assignment { kind: AssignmentKind::Scene, id: 5, ..Assignment::default() };
        assert!(
            one.is_some_and(|b| b.group == 3 && b.target.kind == AssignmentKind::None)
                && two.is_some_and(|b| b.index == 1)
                && find(&r, "button:101").is_some_and(|b| b.target == scene),
            "switches are button:1 and button:2, nothing until assigned; scene buttons count from 101"
        );
        let fewer = resolve_controls(&source, std::slice::from_ref(&scenes), 1, &[]);
        assert!(
            find(&fewer, "button:1").is_none() && find(&fewer, "button:101").is_some_and(|b| b.label == "Verse"),
            "a device without switches has no button:1; its scene buttons keep their numbers"
        );
        let mute = Assignment { kind: AssignmentKind::PartMute, id: 2, ..Assignment::default() };
        source.overrides = ["aftertouch:1", "breath:1", "button:1"]
            .map(|control| AssignmentOverride { control: control.to_owned(), target: mute, part: 0, passes: false })
            .to_vec();
        let fewer = resolve_controls(&source, std::slice::from_ref(&scenes), 1, &[]);
        assert!(find(&fewer, "button:101").is_some_and(|b| b.target == scene), "a switch override on a device without switches plays nothing else");
    }

    #[test]
    fn a_filter_module_s_envelope_takes_the_filter_roles() {
        assert_eq!(role_from_name("Attack", "Voice/Filter Env"), "filterAttack");
        assert_eq!(role_from_name("Attack", "Amp"), "attack");
        assert_eq!(role_from_name("CUTOFF", ""), "cutoff");
        assert_eq!(role_from_name("", ""), "");
        // Other spellings, and each source's own level; the UI (ui/src/knobs.rs) and the engine (session/assignments.rs) agree.
        for (name, module, role) in [
            ("Filt Freq", "", "cutoff"),
            ("VCF  Cutoff", "", "cutoff"),
            ("Filter Env Attack", "", "filterAttack"),
            ("Env Decay", "Filter", "filterDecay"),
            ("Amp Envelope Release", "", "release"),
            ("VCA Sustain", "", "sustain"),
            ("Filter Env", "", "filterEnvelope"),
            ("Pitch Env Attack", "", ""),
            ("Master Vol", "", ""),
            ("Vol", "", "level"),
            ("Osc 1 Level", "", "level1"),
            ("OP8 Volume", "", "level8"),
            ("Oscillator 2 Vol", "", "level2"),
            ("Osc 9 Level", "", ""),
            ("Osc 0 Level", "", ""),
            ("Osc 1é Level", "", ""),
            ("Osc 99999999999999999999999 Level", "", ""),
            ("Send 1 Level", "", ""),
            ("1 Level", "", ""),
        ] {
            assert_eq!(role_from_name(name, module), role, "{name}");
        }
        assert_eq!(role_from_name("Attack", "Filter envelope"), "filterAttack");
        assert_eq!(role_from_name("RESONANCE", ""), "resonance");
        assert_eq!(role_from_name("Wet", ""), "mix");
        assert_eq!(role_from_name("Gain", ""), "", "a name that is no role's");
        assert_eq!(role_from_name("Cutoff 2", ""), "", "a second cutoff is none");
    }

    /// PanLevel bank: knobs 1-8 play PartPan for parts in order; zone9to16 shifts to parts 9-16.
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn pan_level_bank_plays_part_pan_and_shifts_with_zone_offset() {
        let make_part = |id: u32, name: &str| Part {
            id, name: name.to_owned(), input: PartInput::default(), chain: Vec::new(), splits: Vec::new(),
            output: 0, bus: 0, level: 1.0, pan: 0.0, mute: false, solo: false, sends: Vec::new(),
            from: Default::default(), midi_out: Default::default(), key: None, groups: Vec::new(),
        };
        let parts: Vec<Part> = (1..=10).map(|i| make_part(i, &format!("P{i}"))).collect();
        let group = |paged| ControlGroup { role: GroupRole::Assign, kind: "knobs".to_owned(), count: 8, paged, ..ControlGroup::default() };
        // PanLevel: each knob plays the part's pan.
        let mut s = AssignmentSource { parts, knob_bank: KnobBank::PanLevel, ..Default::default() };
        let r = resolve_controls(&s, &[group(true)], 1, &[0]);
        assert_eq!(r[0].target, Assignment { kind: AssignmentKind::PartPan, id: 1, ..Assignment::default() });
        assert_eq!(r[0].label, "P1 pan");
        assert_eq!(r[7].target, Assignment { kind: AssignmentKind::PartPan, id: 8, ..Assignment::default() });
        // zone9to16 shifts to parts 9-16.
        s.zone_offset = true;
        let r = resolve_controls(&s, &[group(true)], 1, &[0]);
        assert_eq!(r[0].target, Assignment { kind: AssignmentKind::PartPan, id: 9, ..Assignment::default() });
        assert_eq!(r[1].target, Assignment { kind: AssignmentKind::PartPan, id: 10, ..Assignment::default() });
        // Beyond the last part: blank.
        assert_eq!(r[2].target.kind, AssignmentKind::None);
    }

    /// Ctrl bank: Attack, Release, sends, EQ gains, EQ bypass in the FANTOM-0 order.
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn ctrl_bank_resolves_the_fantom_0_silkscreened_order() {
        let param = |id: u32, name: &str, role: &str| AssignableParam { id, name: name.to_owned(), role: role.to_owned(), priority: 0, stepped: false };
        let make_part = |id: u32, name: &str, kind: InputKind, chain: Vec<u32>| Part {
            id, name: name.to_owned(), input: PartInput { kind, ..PartInput::default() }, chain, splits: Vec::new(),
            output: 0, bus: 0, level: 1.0, pan: 0.0, mute: false, solo: false,
            sends: if id == 1 { vec![super::super::Send { bus: 3, level: 0.5 }, super::super::Send { bus: 4, level: 0.3 }] } else { Vec::new() },
            from: Default::default(), midi_out: Default::default(), key: None, groups: Vec::new(),
        };
        let synth = AssignableNode {
            node: 1, name: "Synth".to_owned(), effect: false, instrument: true,
            params: vec![
                param(10, "Attack", "attack"), param(11, "Release", "release"),
                param(12, "Low Gain", "lowGain"), param(13, "Mid Gain", "midGain"), param(14, "High Gain", "highGain"),
            ],
        };
        let fx = AssignableNode { node: 2, name: "EQ".to_owned(), effect: true, instrument: false, params: vec![param(20, "Mode", "")] };
        let nodes: BTreeMap<u32, AssignableNode> = [(1, synth), (2, fx)].into();
        let parts = vec![
            make_part(1, "Keys", InputKind::Notes, vec![1, 2]),
            make_part(2, "Lead", InputKind::Notes, Vec::new()),
            make_part(3, "Reverb", InputKind::Bus, Vec::new()),
            make_part(4, "Chorus", InputKind::Bus, Vec::new()),
        ];
        let group = || ControlGroup { role: GroupRole::Assign, kind: "knobs".to_owned(), count: 8, paged: true, ..ControlGroup::default() };
        let s = AssignmentSource { parts, nodes, knob_bank: KnobBank::Ctrl, ..Default::default() };
        let r = resolve_controls(&s, &[group()], 1, &[0]);
        assert_eq!(r[0].target, Assignment { kind: AssignmentKind::Parameter, node: 1, param: 10, id: 0 }, "Attack");
        assert_eq!(r[1].target, Assignment { kind: AssignmentKind::Parameter, node: 1, param: 11, id: 0 }, "Release");
        assert_eq!(r[2].target, Assignment { kind: AssignmentKind::SendLevel, node: 0, param: 3, id: 1 }, "Reverb send");
        assert_eq!(r[3].target, Assignment { kind: AssignmentKind::SendLevel, node: 0, param: 4, id: 1 }, "Chorus send");
        assert_eq!(r[4].target, Assignment { kind: AssignmentKind::Parameter, node: 1, param: 12, id: 0 }, "Low Gain");
        assert_eq!(r[5].target, Assignment { kind: AssignmentKind::Parameter, node: 1, param: 13, id: 0 }, "Mid Gain");
        assert_eq!(r[6].target, Assignment { kind: AssignmentKind::Parameter, node: 1, param: 14, id: 0 }, "High Gain");
        assert_eq!(r[7].target, Assignment { kind: AssignmentKind::Bypass, node: 2, param: 0, id: 0 }, "EQ bypass");
        // No part selected: Attack/Release offsets at 0-1, Reverb/Chorus bus levels at 2-3, EQ offsets at 4-6.
        let r = resolve_controls(&s, &[group()], 0, &[0]);
        assert_eq!(r[0].target, Assignment { kind: AssignmentKind::RoleOffset, param: 9, ..Assignment::default() }, "Attack offset");
        assert_eq!(r[1].target, Assignment { kind: AssignmentKind::RoleOffset, param: 12, ..Assignment::default() }, "Release offset");
        assert_eq!(r[2].target, Assignment { kind: AssignmentKind::PartLevel, id: 3, ..Assignment::default() }, "Reverb bus level");
        assert_eq!(r[3].target, Assignment { kind: AssignmentKind::PartLevel, id: 4, ..Assignment::default() }, "Chorus bus level");
        assert_eq!(r[4].target, Assignment { kind: AssignmentKind::RoleOffset, param: 17, ..Assignment::default() }, "Low Gain offset");
        assert_eq!(r[5].target, Assignment { kind: AssignmentKind::RoleOffset, param: 18, ..Assignment::default() }, "Mid Gain offset");
        assert_eq!(r[6].target, Assignment { kind: AssignmentKind::RoleOffset, param: 19, ..Assignment::default() }, "High Gain offset");
        assert_eq!(r[7].target.kind, AssignmentKind::None, "slot 7 blank");
    }

    /// An EQ effect after a delay gets its own params in the Ctrl bank, and the bypass targets it (#979).
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn ctrl_bank_eq_on_effect_node() {
        let param = |id: u32, name: &str, role: &str| AssignableParam { id, name: name.to_owned(), role: role.to_owned(), priority: 0, stepped: false };
        let make_part = |id: u32, name: &str, chain: Vec<u32>| Part {
            id, name: name.to_owned(), input: PartInput::default(), chain, splits: Vec::new(),
            output: 0, bus: 0, level: 1.0, pan: 0.0, mute: false, solo: false, sends: Vec::new(),
            from: Default::default(), midi_out: Default::default(), key: None, groups: Vec::new(),
        };
        let synth = AssignableNode {
            node: 1, name: "Synth".to_owned(), effect: false, instrument: true,
            params: vec![param(10, "Attack", "attack"), param(11, "Release", "release")],
        };
        let delay = AssignableNode { node: 2, name: "Delay".to_owned(), effect: true, instrument: false, params: vec![param(20, "Time", "mix")] };
        let eq = AssignableNode {
            node: 3, name: "EQ".to_owned(), effect: true, instrument: false,
            params: vec![param(30, "Low Gain", "lowGain"), param(31, "Mid Gain", "midGain"), param(32, "High Gain", "highGain")],
        };
        let nodes: BTreeMap<u32, AssignableNode> = [(1, synth), (2, delay), (3, eq)].into();
        let parts = vec![make_part(1, "Keys", vec![1, 2, 3])];
        let group = || ControlGroup { role: GroupRole::Assign, kind: "knobs".to_owned(), count: 8, paged: true, ..ControlGroup::default() };
        let s = AssignmentSource { parts, nodes, knob_bank: KnobBank::Ctrl, ..Default::default() };
        let r = resolve_controls(&s, &[group()], 1, &[0]);
        // EQ params found on the effect node.
        assert_eq!(r[4].target, Assignment { kind: AssignmentKind::Parameter, node: 3, param: 30, id: 0 }, "Low Gain from EQ effect");
        assert_eq!(r[5].target, Assignment { kind: AssignmentKind::Parameter, node: 3, param: 31, id: 0 }, "Mid Gain from EQ effect");
        assert_eq!(r[6].target, Assignment { kind: AssignmentKind::Parameter, node: 3, param: 32, id: 0 }, "High Gain from EQ effect");
        // Bypass targets the EQ effect, not the Delay (which came first).
        assert_eq!(r[7].target, Assignment { kind: AssignmentKind::Bypass, node: 3, param: 0, id: 0 }, "EQ bypass targets EQ, not Delay");
    }

    /// zone9to16 shifts mute buttons to parts 9-16 (#979).
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn mute_buttons_shift_with_zone_offset() {
        let make_part = |id: u32, name: &str| Part {
            id, name: name.to_owned(), input: PartInput::default(), chain: Vec::new(), splits: Vec::new(),
            output: 0, bus: 0, level: 1.0, pan: 0.0, mute: false, solo: false, sends: Vec::new(),
            from: Default::default(), midi_out: Default::default(), key: None, groups: Vec::new(),
        };
        let parts: Vec<Part> = (1..=16).map(|i| make_part(i, &format!("P{i}"))).collect();
        let buttons = ControlGroup { role: GroupRole::Assign, kind: "buttons".to_owned(), count: 8, ..ControlGroup::default() };
        let mut s = AssignmentSource { parts, zone_offset: true, ..Default::default() };
        let r = resolve_controls(&s, std::slice::from_ref(&buttons), 1, &[0]);
        assert_eq!(r[0].target, Assignment { kind: AssignmentKind::PartMute, id: 9, ..Assignment::default() }, "first button mutes part 9");
        assert_eq!(r[7].target, Assignment { kind: AssignmentKind::PartMute, id: 16, ..Assignment::default() }, "eighth button mutes part 16");
        // Without zone offset, buttons target parts 1-8.
        s.zone_offset = false;
        let r = resolve_controls(&s, std::slice::from_ref(&buttons), 1, &[0]);
        assert_eq!(r[0].target, Assignment { kind: AssignmentKind::PartMute, id: 1, ..Assignment::default() });
    }

    /// Faders shift to parts 9-16 in PanLevel mode with zone9to16.
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn faders_shift_with_zone_offset_in_pan_level_mode() {
        let make_part = |id: u32, name: &str| Part {
            id, name: name.to_owned(), input: PartInput::default(), chain: Vec::new(), splits: Vec::new(),
            output: 0, bus: 0, level: 1.0, pan: 0.0, mute: false, solo: false, sends: Vec::new(),
            from: Default::default(), midi_out: Default::default(), key: None, groups: Vec::new(),
        };
        let parts: Vec<Part> = (1..=16).map(|i| make_part(i, &format!("P{i}"))).collect();
        let faders = ControlGroup { role: GroupRole::Assign, kind: "faders".to_owned(), count: 8, modes: vec!["part".into()], ..ControlGroup::default() };
        let mut s = AssignmentSource { parts, knob_bank: KnobBank::PanLevel, zone_offset: true, ..Default::default() };
        let r = resolve_controls(&s, std::slice::from_ref(&faders), 1, &[0]);
        assert_eq!(r[0].target, Assignment { kind: AssignmentKind::PartLevel, id: 9, ..Assignment::default() }, "first fader is part 9");
        assert_eq!(r[7].target, Assignment { kind: AssignmentKind::PartLevel, id: 16, ..Assignment::default() }, "eighth fader is part 16");
        // Without zone offset, faders start at part 1.
        s.zone_offset = false;
        let r = resolve_controls(&s, std::slice::from_ref(&faders), 1, &[0]);
        assert_eq!(r[0].target, Assignment { kind: AssignmentKind::PartLevel, id: 1, ..Assignment::default() });
    }

    /// A hardware row requesting Filter with no part selected fills with RoleOffset(cutoff/resonance) (#979).
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn filter_row_with_no_part_gives_role_offsets() {
        let param = |id: u32, name: &str, role: &str| AssignableParam { id, name: name.to_owned(), role: role.to_owned(), priority: 0, stepped: false };
        let make_part = |id: u32, name: &str, chain: Vec<u32>| Part {
            id, name: name.to_owned(), input: PartInput::default(), chain, splits: Vec::new(),
            output: 0, bus: 0, level: 1.0, pan: 0.0, mute: false, solo: false, sends: Vec::new(),
            from: Default::default(), midi_out: Default::default(), key: None, groups: Vec::new(),
        };
        let synth = AssignableNode {
            node: 1, name: "Synth".to_owned(), effect: false, instrument: true,
            params: vec![param(10, "Cutoff", "cutoff"), param(11, "Resonance", "resonance")],
        };
        let nodes: BTreeMap<u32, AssignableNode> = [(1, synth)].into();
        let parts = vec![make_part(1, "Keys", vec![1])];
        let filter_row = crate::session::GroupRow { name: "Synth control".to_owned(), bank: BankKind::Filter };
        let group = ControlGroup {
            role: GroupRole::Assign, kind: "knobs".to_owned(), count: 2,
            rows: vec![filter_row], ..ControlGroup::default()
        };
        let s = AssignmentSource { parts, nodes, ..Default::default() };
        // With a part: direct parameter targets.
        let r = resolve_controls(&s, std::slice::from_ref(&group), 1, &[0]);
        assert_eq!(r[0].target, Assignment { kind: AssignmentKind::Parameter, node: 1, param: 10, id: 0 }, "Cutoff direct");
        assert_eq!(r[1].target, Assignment { kind: AssignmentKind::Parameter, node: 1, param: 11, id: 0 }, "Resonance direct");
        // No part: RoleOffset.
        let r = resolve_controls(&s, std::slice::from_ref(&group), 0, &[0]);
        assert_eq!(r[0].target, Assignment { kind: AssignmentKind::RoleOffset, param: 1, ..Assignment::default() }, "Cutoff offset");
        assert_eq!(r[1].target, Assignment { kind: AssignmentKind::RoleOffset, param: 2, ..Assignment::default() }, "Resonance offset");
    }

    /// A muted part's roles are excluded from has_role, so a muted-only role gets no RoleOffset slot (#979).
    #[test]
    #[allow(clippy::indexing_slicing)]
    fn muted_parts_excluded_from_role_offsets() {
        let param = |id: u32, name: &str, role: &str| AssignableParam { id, name: name.to_owned(), role: role.to_owned(), priority: 0, stepped: false };
        let synth = AssignableNode {
            node: 1, name: "Synth".to_owned(), effect: false, instrument: true,
            params: vec![param(10, "Attack", "attack")],
        };
        let nodes: BTreeMap<u32, AssignableNode> = [(1, synth)].into();
        let parts = vec![Part {
            id: 1, name: "Keys".to_owned(), input: PartInput::default(), chain: vec![1], splits: Vec::new(),
            output: 0, bus: 0, level: 1.0, pan: 0.0, mute: true, solo: false, sends: Vec::new(),
            from: Default::default(), midi_out: Default::default(), key: None, groups: Vec::new(),
        }];
        let group = || ControlGroup { role: GroupRole::Assign, kind: "knobs".to_owned(), count: 8, paged: true, ..ControlGroup::default() };
        let s = AssignmentSource { parts, nodes, knob_bank: KnobBank::Ctrl, ..Default::default() };
        let r = resolve_controls(&s, &[group()], 0, &[0]);
        assert_eq!(r[0].target.kind, AssignmentKind::None, "Attack offset absent when only part is muted");
    }
}

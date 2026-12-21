// SPDX-License-Identifier: AGPL-3.0-or-later
//! Opening a Performance, and the switch from the one playing (performance.cpp's loadPerformance, reloadPerformance,
//! openPerformance, readTaking, read, open, holding, unfed, busyNodes, freeInstances, keepWarm, letGo, retireSounds;
//! parts.cpp's ringOut), ported function by function.
//!
//! What the Rust Session holds so far is read: nodes with an instance of their own (and their off modes), wires, parts with plain chains, pads
//! and the transport. shortcut: the budget only refuses an incoming Performance over the CPU budget (budget.cpp's
//! admission); memory admission is not ported, so every change is seamless and nothing is let go or faded for it; no instance sharing (sound contexts, effect contexts, groups formed on their own), no workers, no
//! prepared Performances and no auditions. A plugin that is not here, or refuses its saved state, stands in its place
//! silent (RFC 0006, #331). Read too, as performance.cpp's read reads them: the key, the master, node roles, a part's
//! key, the parameter mappings, scenes and the parameters they leave alone, the scene selected, controls, assignments,
//! unlinked and momentary controls, and the input settings. A document using what the Rust Session cannot hold yet
//! (shared engines, a part's MIDI out) is refused, never opened with it lost. Each comes with its section. Sound assets
//! are checked before any plugin loads (a required one missing refuses the open, an optional one is a notice), and a
//! part keeps the Sound it came from.

use super::super::assignments::{press_control, valid_physical_control};
use super::super::{functions_from, pedals_from, DeviceRule, InputKind, Lane, NoteZone, PartInput, Send, Split, SplitKind, DEVICE_MATCHES, DEVICE_RULE_KINDS};
use super::super::{
    Assignment, AssignmentKind, AssignmentOverride, ChangeKind, Curve, LaneState, Launch, Macro, MacroTarget, MusicalKey, OffMode, Part, PartSource, PartState, Scene,
    SceneCurve, Session, TargetKind, Wire, WireKind, WireMix, WireOwner, WireRef, GRAPH_INPUT, GRAPH_OUTPUT, SCENE_CURVES, SCENE_KINDS, SCENE_LAUNCHES,
};
use super::super::parts::{bus_ways, split_paths, BUS_VISITS, SPLIT_VISITS};
use super::{bad, check_item_dependencies, check_info, item_dependency, item_load_notices, lv2_path, saved_item_dependencies, validate_tree, LockEntry, PerformanceInfo};
use crate::json::{self, Value};
use crate::rpc;
use crate::transport::ClockSource;
use crate::transport::TempoCurve;
use oscairn_clap_host::state::{self, fs_error};
use oscairn_clap_host::{Descriptor, Instance, Parameter, Port, StandInPlugin};
use oscairn_engine_core::graph::{Graph, Host};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::{Acquire, SeqCst};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant, SystemTime};

const MAX_DOCUMENT: u64 = 4 * 1024 * 1024;
pub(super) const MAX_AUDIO_CONNECTIONS: usize = 4096; // Graph::maxAudioConnections
pub(super) const MAX_AUDIO_CHANNELS: usize = 256; // Graph::maxAudioChannels
const WARM_LIMIT: usize = 32; // Session::warmLimit, without memory classes

/// Where an instance's state came from (Session::Loaded): its build's digest and the saved state it opened from.
#[derive(Clone, Default, Debug, PartialEq)]
pub(in crate::session) struct Loaded {
    pub build: String,
    pub source: String,
}

/// An instance another Performance may take over (Session::Free): kept warm (node 0), or the playing one's.
pub(in crate::session) struct Free {
    node: u32,
    pub(in crate::session) host: Option<Arc<Host>>,
    loaded: Loaded,
    keep: bool,
    pub(in crate::session) idle: Instant, // session.h Free::idle: when this instance was kept warm
}

/// Outgoing sounds of an instance taken over with sounds beside (Session::Retiring), going once idle.
pub(in crate::session) struct Retiring {
    host: Weak<Host>,
    ids: Vec<u32>,
    node: u32,
    older: bool,
}

/// An instance of the open Performance with the incoming node's sounds prepared beside its own (Session::Beside).
struct Beside {
    was: u32,
    now: u32,
    host: Arc<Host>,
    old: Vec<u32>,
    fresh: Vec<u32>,
    selected: [u32; 16],
    chokes: bool,
}
impl Drop for Beside {
    fn drop(&mut self) {
        // Prepared and never selected: nothing pins them, so they go at once.
        for &id in &self.fresh {
            let _ = self.host.discard_sound(id, false);
        }
    }
}

/// A playing instance's own state, saved before it is given another (read's Saved).
struct Saved {
    node: u32,
    host: Arc<Host>,
    folder: TemporaryDirectory,
}

/// The read's engine.timing counters and stopwatch cells (performance.cpp:1589, 1696, 1785-1830, 2201-2203).
/// Control-thread only: the audio thread never touches these cells.
#[derive(Default)]
struct ReadStats {
    reused: Cell<u64>,
    kept: Cell<u64>,
    loaded: Cell<u64>,
    load: Cell<f64>,
    restore: Cell<f64>,
    reset: Cell<f64>,
    save: Cell<f64>,
    beside: Cell<f64>,
}

impl ReadStats {
    fn time(cell: &Cell<f64>, began: Instant) {
        cell.set(cell.get() + began.elapsed().as_secs_f64() * 1000.0);
    }
    fn add_reused(&self) {
        self.reused.set(self.reused.get() + 1);
    }
    fn add_kept(&self) {
        self.kept.set(self.kept.get() + 1);
    }
    fn add_loaded(&self) {
        self.loaded.set(self.loaded.get() + 1);
    }
    fn reload_taken(&self) {
        self.reused.set(self.reused.get().saturating_sub(1));
    }
}

/// A Performance read, ready to publish (Session::Prepared).
pub(in crate::session) struct Prepared {
    pub(super) root: PathBuf,
    pub(super) stamp: Option<u128>,
    pub(in crate::session) estimated_memory: u64,
    pub(super) next: Graph,
    pads: super::super::PadMap,
    pub(super) info: PerformanceInfo,
    pub(super) lock: Vec<LockEntry>,
    tempo: f64,
    clock: ClockSource,
    pub(super) names: BTreeMap<u32, String>,
    pub(super) wires: Vec<Wire>,
    pub(super) parts: Vec<Part>,
    next_part: u32,
    next_wire: u32,
    taken: Vec<u32>,
    pub(super) origins: BTreeMap<u32, Loaded>,
    beside: Vec<Beside>,
    held: Vec<(u32, u32)>,
    pub(super) off_modes: BTreeMap<u32, OffMode>,
    pub(super) disabled: BTreeSet<u32>,
    key: MusicalKey,
    master: (f64, f64),
    pub(super) roles: BTreeMap<u32, String>,
    pub(super) item_choices: BTreeMap<u32, Vec<super::super::item_choice::StoredChoice>>, // RFC 0052
    pub(super) sections: Sections,
    pub(super) notices: Vec<String>, // said once it opens: plugins whose worker had stopped, loaded afresh
    stats: super::super::timing::Open, // engine.timing's open: its counts and the read's times
}


/// What read reads after the wires: scenes, controls, the physical controls' overrides and settings (Session::Prepared's).
#[derive(Default)]
pub(super) struct Sections {
    pub(super) scenes: Vec<Scene>,
    pub(super) untouched: Vec<(u32, u32)>,
    pub(super) next_scene: u32,
    pub(super) selected: u32,
    pub(super) mapping_scene: u32,
    pub(super) macros: Vec<Macro>,
    pub(super) next_macro: u32,
    pub(super) assignments: Vec<AssignmentOverride>,
    pub(super) unlinked: Vec<String>,
    pub(super) momentary: Vec<String>,
    pub(super) poly_aftertouch: bool,
    pub(super) controls: bool,
}

/// state_files::TemporaryDirectory: a folder of its own, removed with everything in it when dropped.
struct TemporaryDirectory {
    path: PathBuf,
}
impl TemporaryDirectory {
    fn new() -> Result<Self, String> {
        let path = std::env::temp_dir().join(format!("oscairn-{}", super::fresh()));
        std::fs::create_dir(&path).map_err(|e| fs_error("create_directory", &e, &[&path]).message)?;
        Ok(TemporaryDirectory { path })
    }
}
impl Drop for TemporaryDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

// The document's readers (performance.cpp's text, field, fields, array, number, integer, boolean), as their errors say.
pub(super) fn text(v: Option<&Value>) -> Result<&str, String> {
    let Some(Value::String(s)) = v else { return Err(bad("expected string")) };
    if s.len() > 4096 || s.contains('\0') {
        return Err(bad("invalid string"));
    }
    Ok(s)
}
pub(super) fn field<'a>(v: &'a Value, key: &str) -> Result<&'a Value, String> {
    if !matches!(v, Value::Object(_)) {
        return Err(bad("expected object"));
    }
    v.member(key).ok_or_else(|| bad(format!("missing field {key}")))
}
pub(super) fn fields(v: &Value, allowed: &[&str]) -> Result<(), String> {
    let Value::Object(members) = v else { return Err(bad("expected object")) };
    for (i, (name, _)) in members.iter().enumerate() {
        if members.iter().take(i).any(|(seen, _)| seen == name) || !allowed.contains(&name.as_str()) {
            return Err(bad("unknown or duplicate field"));
        }
    }
    Ok(())
}
pub(super) fn array(v: &Value, limit: usize) -> Result<&[Value], String> {
    let Value::Array(items) = v else { return Err(bad("expected array")) };
    if items.len() > limit {
        return Err(bad("too many entries"));
    }
    Ok(items)
}
pub(super) fn number(v: &Value) -> Result<f64, String> {
    let Value::Number(n) = v else { return Err(bad("expected number")) };
    n.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| bad("invalid number"))
}
pub(super) fn boolean(v: &Value) -> Result<bool, String> {
    match v {
        Value::Bool(b) => Ok(*b),
        _ => Err(bad("expected boolean")),
    }
}
pub(super) fn integer(v: &Value, max: u32) -> Result<u32, String> {
    let n = number(v)?;
    if n < 0.0 || n > f64::from(max) || n != n.floor() {
        return Err(bad("invalid integer"));
    }
    Ok(n as u32)
}
/// A section the Rust Session does not hold yet: refused unless it is empty (or what the C++ writes for none).
pub(super) fn unheld(what: &str) -> String {
    bad(format!("{what}: not in the Rust control layer yet"))
}
/// zonesFrom: RFC 0011 note zones as the document writes them, every field there.
pub(super) fn zones_from(v: &Value) -> Result<Vec<NoteZone>, String> {
    let mut zones = Vec::new();
    for z in array(v, 8)? {
        // NoteZones::capacity
        fields(z, &["keys", "velocities", "channels", "transpose", "curve", "fixedVelocity"])?;
        let (keys, velocities) = (array(field(z, "keys")?, 2)?, array(field(z, "velocities")?, 2)?);
        let ([low_key, high_key], [low_velocity, high_velocity]) = (keys, velocities) else { return Err(bad("invalid zone range")) };
        let mut zone = NoteZone::default();
        (zone.low_key, zone.high_key) = (integer(low_key, 127)? as u8, integer(high_key, 127)? as u8);
        (zone.low_velocity, zone.high_velocity) = (number(low_velocity)?, number(high_velocity)?);
        zone.channels = integer(field(z, "channels")?, 0xFFFF)? as u16;
        let t = number(field(z, "transpose")?)?;
        if !(-127.0..=127.0).contains(&t) || t != t.floor() {
            return Err(bad("invalid zone transpose"));
        }
        zone.transpose = t as i8;
        (zone.curve, zone.fixed_velocity) = (number(field(z, "curve")?)?, number(field(z, "fixedVelocity")?)?);
        if !zone.valid() {
            return Err(bad("invalid zone"));
        }
        zones.push(zone);
    }
    Ok(zones)
}
/// devicesFrom: RFC 0012 device selectors on a part's input, every field there.
pub(super) fn devices_from(v: &Value) -> Result<Vec<DeviceRule>, String> {
    let named = |names: &[&str], v: &Value, error: &str| -> Result<usize, String> {
        let name = text(Some(v))?;
        names.iter().position(|n| *n == name).ok_or_else(|| bad(error))
    };
    let mut rules = Vec::new();
    for r in array(v, 16)? {
        fields(r, &["kind", "port", "pattern", "match"])?;
        let mut rule = DeviceRule::default();
        rule.kind = named(&DEVICE_RULE_KINDS, field(r, "kind")?, "invalid device rule kind")?;
        rule.port = integer(field(r, "port")?, u32::MAX)?;
        rule.pattern = text(Some(field(r, "pattern")?))?.to_owned();
        rule.matching = named(&DEVICE_MATCHES, field(r, "match")?, "invalid device rule match")?;
        if !rule.valid() {
            return Err(bad("invalid device rule"));
        }
        rules.push(rule);
    }
    Ok(rules)
}
/// midiOutFrom (performance.cpp's midiOutFrom): hardware-output selectors and a channel from 0 to 16.
pub(super) fn midi_out_from(v: &Value) -> Result<super::super::PartMidiOut, String> {
    fields(v, &["devices", "channel"])?;
    Ok(super::super::PartMidiOut {
        devices: devices_from(field(v, "devices")?)?,
        channel: integer(field(v, "channel")?, 16)? as u8,
    })
}
/// A part's Sound provenance, as importPerformance reads it.
pub(super) fn part_source_from(v: &Value) -> Result<super::super::PartSource, String> {
    fields(v, &["sound", "revision", "name", "modified"])?;
    let sound = text(Some(field(v, "sound")?))?.to_owned();
    let revision = text(Some(field(v, "revision")?))?.to_owned();
    let name = text(Some(field(v, "name")?))?.to_owned();
    let modified = boolean(field(v, "modified")?)?;
    Ok(super::super::PartSource { sound, revision, name, modified })
}
/// A part's input as read reads it: every field there but `receive` (pedalsIn, functionsIn: absent, every device's).
pub(super) fn input_from(v: &Value) -> Result<PartInput, String> {
    fields(v, &["kind", "port", "zones", "devices", "maxNotes", "reserve", "priority", "receive"])?;
    let kind = match text(Some(field(v, "kind")?))? {
        "notes" => InputKind::Notes,
        "audio" => InputKind::Audio,
        "none" => InputKind::None,
        "bus" => InputKind::Bus,
        _ => return Err(bad("invalid part input")),
    };
    let mut input = PartInput { kind, ..PartInput::default() };
    input.port = integer(field(v, "port")?, u32::MAX)?;
    input.zones = zones_from(field(v, "zones")?)?;
    input.devices = devices_from(field(v, "devices")?)?;
    input.max_notes = integer(field(v, "maxNotes")?, 128)? as u16;
    input.reserve = integer(field(v, "reserve")?, 128)? as u16;
    input.priority = integer(field(v, "priority")?, 10)? as u8;
    if let Some(receive) = v.member("receive") {
        let Value::Object(members) = receive else { return Err(bad("a part's receive is an object")) };
        let mut classes = Vec::with_capacity(members.len());
        for (name, value) in members {
            classes.push((name.clone(), text(Some(value))?.to_owned()));
        }
        // pedalsIn reads the classes once for the pedals, functionsIn once more for the functions.
        input.pedals = pedals_from(&classes).map_err(bad)?;
        input.functions = functions_from(&classes).map_err(bad)?;
    }
    Ok(input)
}

/// read's chain: node keys and {"split":id} entries, every node and split once in the part.
fn read_chain(
    list: &Value,
    node_of: &impl Fn(&Value) -> Result<u32, String>,
    part_nodes: &mut BTreeSet<u32>,
    seen: &mut BTreeSet<u32>,
) -> Result<Vec<u32>, String> {
    let mut out = Vec::new();
    for n in array(list, 256)? {
        let id = if matches!(n, Value::Object(_)) {
            fields(n, &["split"])?;
            let s = integer(field(n, "split")?, u32::MAX)?;
            if s == 0 || s >= crate::session::SPLIT_MARK {
                return Err(bad("invalid split entry"));
            }
            crate::session::SPLIT_MARK | s
        } else {
            let id = node_of(n)?;
            if id == GRAPH_INPUT || id == GRAPH_OUTPUT {
                return Err(bad("invalid part chain"));
            }
            if !part_nodes.insert(id) {
                return Err(bad("a node appears in two parts"));
            }
            id
        };
        if !seen.insert(id) {
            return Err(bad("a node or split appears twice in a part"));
        }
        out.push(id);
    }
    Ok(out)
}
/// read's own: a split's Split and Join nodes, by key, for the kinds that have them.
#[allow(clippy::too_many_arguments)]
fn read_split_node(
    sp: &Value,
    name: &str,
    plugin: Option<&str>,
    needed: bool,
    next: &Graph,
    node_of: &impl Fn(&Value) -> Result<u32, String>,
    seen: &mut BTreeSet<u32>,
    part_nodes: &mut BTreeSet<u32>,
) -> Result<u32, String> {
    let v = field(sp, name)?;
    if matches!(v, Value::Null) {
        if needed {
            return Err(bad("a split is missing its nodes"));
        }
        return Ok(0);
    }
    let id = node_of(v)?;
    let wrong = !needed
        || id == GRAPH_INPUT
        || id == GRAPH_OUTPUT
        || !seen.insert(id)
        || !part_nodes.insert(id)
        || match plugin {
            Some(p) => next.node(id).is_none_or(|n| n.host.descriptor(|d| d.id.to_string_lossy().into_owned()) != p),
            None => next.node(id).is_none_or(|n| n.host.ports(false, |ports| ports.len()) < 2),
        };
    if wrong {
        return Err(bad("invalid split node"));
    }
    Ok(id)
}
/// checkPorts: a ports split's lanes each name a different audio output port of its plugin.
fn check_ports_split(splitter: u32, lanes: &[Lane], next: &Graph) -> Result<(), String> {
    let outputs = next.node(splitter).map(|n| n.host.ports(false, |p| p.iter().map(|p| p.id).collect::<Vec<_>>())).unwrap_or_default();
    let mut used = BTreeSet::new();
    for l in lanes {
        if !used.insert(l.port) || !outputs.contains(&l.port) {
            return Err(bad("a ports split's lane on an unknown or repeated port"));
        }
    }
    Ok(())
}
/// read's reach: each split is reached once from the part's own chain.
fn reach_splits(chain: &[u32], splits: &[Split], reached: &mut BTreeSet<u32>) -> Result<(), String> {
    for &e in chain {
        if e & crate::session::SPLIT_MARK != 0 {
            let Some(split) = splits.iter().find(|s| s.id == (e & !crate::session::SPLIT_MARK)) else {
                return Err(bad("unknown or repeated split entry"));
            };
            if !reached.insert(split.id) {
                return Err(bad("unknown or repeated split entry"));
            }
            for l in &split.lanes {
                reach_splits(&l.chain, splits, reached)?;
            }
        }
    }
    Ok(())
}
/// busOf: a part that is a bus of this Performance.
fn bus_of(parts: &[Part], id: u32) -> Result<&Part, String> {
    parts.iter().find(|p| p.id == id && p.input.kind == InputKind::Bus).ok_or_else(|| bad("unknown bus"))
}
/// read's checks of the controls' targets, linear in them: a loop ("controls loop"), else a lane's control with a table
/// curve at or below it.
fn control_graph(macros: &[Macro]) -> Option<&'static str> {
    let at: BTreeMap<u32, usize> = macros.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
    let below: Vec<Vec<usize>> =
        macros.iter().map(|m| m.targets.iter().filter(|t| t.kind == TargetKind::Macro).filter_map(|t| at.get(&t.macro_id).copied()).collect()).collect();
    let mut tabled: Vec<bool> = macros.iter().map(|m| m.targets.iter().any(|t| t.curve == Curve::Table)).collect();
    let mut state = vec![0u8; macros.len()]; // 0 not reached, 1 on the walk's path, 2 done
    let mut path: Vec<(usize, usize)> = Vec::new();
    for root in 0..macros.len() {
        if state.get(root) != Some(&0) {
            continue;
        }
        if let Some(s) = state.get_mut(root) {
            *s = 1;
        }
        path.push((root, 0));
        while let Some(&mut (i, ref mut k)) = path.last_mut() {
            if let Some(&j) = below.get(i).and_then(|b| b.get(*k)) {
                *k += 1;
                match state.get(j) {
                    Some(1) => return Some("controls loop"),
                    Some(0) => {
                        if let Some(s) = state.get_mut(j) {
                            *s = 1;
                        }
                        path.push((j, 0));
                    }
                    _ => {}
                }
                continue;
            }
            // Every control below is done: no loop through it.
            let any = below.get(i).is_some_and(|b| b.iter().any(|&j| tabled.get(j) == Some(&true)));
            if let Some(t) = tabled.get_mut(i) {
                *t |= any;
            }
            if let Some(s) = state.get_mut(i) {
                *s = 2;
            }
            path.pop();
        }
    }
    if macros.iter().zip(&tabled).any(|(m, &t)| m.source_node != 0 && t) {
        return Some("a control a plugin's lane drives has a table curve below it");
    }
    (super::super::controls::control_paths(macros) > super::super::controls::CONTROL_VISITS).then_some("a control reaches other controls by more than 4096 paths")
}
/// newId: a part, scene or control ID; the next one is the largest plus one.
fn new_id(v: &Value) -> Result<u32, String> {
    let n = integer(v, u32::MAX)?;
    if n == u32::MAX {
        return Err(bad("an ID with no ID after it"));
    }
    Ok(n)
}
/// keyFrom: a key, its root and its scale's pitch classes above the root, ascending from 0 (RFC 0033).
pub(super) fn key_from(v: &Value) -> Result<MusicalKey, String> {
    fields(v, &["root", "scale"])?;
    let mut k = MusicalKey { root: integer(field(v, "root")?, 11)? as u8, scale: 0 };
    let mut last = -1i32;
    for s in array(field(v, "scale")?, 12)? {
        let i = integer(s, 11)? as i32;
        if i <= last {
            return Err(bad("a scale's pitch classes ascend"));
        }
        last = i;
        k.scale |= 1 << i;
    }
    if !k.valid() {
        return Err(bad("a scale starts at its root, 0"));
    }
    Ok(k)
}
/// masterFrom: the Performance's level and pan on its main output, top-level and in each scene.
pub(super) fn master_from(v: &Value) -> Result<(f64, f64), String> {
    fields(v, &["level", "pan"])?;
    let (level, pan) = (number(field(v, "level")?)?, number(field(v, "pan")?)?);
    if !(0.0..=2.0).contains(&level) || !(-1.0..=1.0).contains(&pan) {
        return Err(bad("invalid master level or pan"));
    }
    Ok((level, pan))
}
/// sceneScope: the names of the kinds a scene applies.
pub(super) fn scene_scope(v: &Value) -> Result<u32, String> {
    let mut scope = 0;
    for k in array(v, SCENE_KINDS.len())? {
        let name = text(Some(k))?;
        let at = SCENE_KINDS.iter().position(|n| *n == name).ok_or_else(|| bad(format!("unknown scene kind {name}")))?;
        scope |= 1 << at;
    }
    Ok(scope)
}
/// A scene's `key`, by its place in `names`.
fn pick(s: &Value, key: &str, names: &[&str]) -> Result<usize, String> {
    let name = text(Some(field(s, key)?))?;
    names.iter().position(|n| *n == name).ok_or_else(|| bad(format!("invalid scene {key}")))
}
/// sceneTransition: how a scene moves there, its glide (at most a minute), curve and launch.
pub(super) fn scene_moves(s: &Value, scene: &mut Scene) -> Result<(), String> {
    scene.glide = integer(field(s, "glide")?, u32::MAX)?;
    if scene.glide > 60000 {
        return Err(bad("a scene's glide is at most a minute"));
    }
    let curve = pick(s, "curve", &SCENE_CURVES)?;
    scene.curve = [SceneCurve::Linear, SceneCurve::Ease, SceneCurve::EqualPower].get(curve).copied().unwrap_or_default();
    let launch = pick(s, "launch", &SCENE_LAUNCHES)?;
    scene.launch = [Launch::Now, Launch::Beat, Launch::Bar].get(launch).copied().unwrap_or_default();
    Ok(())
}
/// sceneTempo: the tempo a scene sets, if any (issue #471), and for a ramp its length (seconds, or negative for beats) and
/// curve.
pub(super) fn scene_tempo(s: &Value, scene: &mut Scene) -> Result<(), String> {
    if s.member("tempo").is_some() {
        let tempo = number(field(s, "tempo")?)?;
        if !(1.0..=1000.0).contains(&tempo) {
            return Err(bad("invalid scene tempo"));
        }
        scene.tempo = Some(tempo);
        if s.member("tempoLength").is_some() {
            scene.tempo_length = number(field(s, "tempoLength")?)?;
        }
        if scene.tempo_length != 0.0 {
            let name = text(Some(field(s, "tempoCurve")?))?;
            scene.tempo_curve = match name {
                "linear" => TempoCurve::Linear,
                "exponential" => TempoCurve::Exponential,
                "s-curve" => TempoCurve::SCurve,
                _ => return Err(bad("invalid scene tempo curve")),
            };
        }
    } else if s.member("tempoLength").is_some() || s.member("tempoCurve").is_some() {
        return Err(bad("a scene tempo change needs a tempo"));
    }
    Ok(())
}
/// wireRef: a wire as a scene names it, its ends through `node` (a key to a node).
pub(super) fn wire_ref(r: &Value, node: &dyn Fn(&Value) -> Result<u32, String>) -> Result<WireRef, String> {
    let kind = text(Some(field(r, "kind")?))?;
    if kind != "audio" && kind != "notes" {
        return Err(bad("invalid scene wire kind"));
    }
    Ok(WireRef {
        kind: if kind == "audio" { WireKind::Audio } else { WireKind::Notes },
        part: integer(field(r, "part")?, u32::MAX)?,
        from: node(field(r, "from")?)?,
        to: node(field(r, "to")?)?,
        from_port: integer(field(r, "fromPort")?, u32::MAX)?,
        to_port: integer(field(r, "toPort")?, u32::MAX)?,
        send: integer(field(r, "send")?, u32::MAX)?,
        split: integer(field(r, "split")?, u32::MAX)?,
        lane: integer(field(r, "lane")?, u32::MAX)?,
        fader: boolean(field(r, "fader")?)?,
    })
}
/// strtoul's reading of a number as the document writes it, cast to 32 bits: its leading digits (a minus negates,
/// wrapping; past the range, the largest).
fn strtoul(n: &str) -> u32 {
    let (negative, digits) = match n.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, n.strip_prefix('+').unwrap_or(n)),
    };
    let mut v: u64 = 0;
    for c in digits.bytes().take_while(u8::is_ascii_digit) {
        match v.checked_mul(10).and_then(|x| x.checked_add(u64::from(c - b'0'))) {
            Some(x) => v = x,
            None => return u32::MAX,
        }
    }
    (if negative { v.wrapping_neg() } else { v }) as u32
}
/// parameterRefs: each node's parameters the document names (mappings, controls, scenes, assignments), by node key:
/// what a stand-in for a plugin that is not here must answer to.
pub(super) fn parameter_refs(d: &Value) -> Result<BTreeMap<String, BTreeSet<u32>>, String> {
    let mut refs: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    let mut each = |list: Option<&Value>, node: &str, param: &str| -> Result<(), String> {
        let Some(Value::Array(list)) = list else { return Ok(()) };
        for e in list {
            if let (Some(n @ Value::String(_)), Some(Value::Number(p))) = (e.member(node), e.member(param)) {
                refs.entry(text(Some(n))?.to_owned()).or_default().insert(strtoul(p));
            }
        }
        Ok(())
    };
    each(d.member("mappings"), "to", "param")?;
    each(d.member("sceneUntouched"), "node", "param")?;
    if let Some(Value::Array(scenes)) = d.member("scenes") {
        for s in scenes {
            each(s.member("values"), "node", "param")?;
        }
    }
    if let Some(Value::Array(controls)) = d.member("controls") {
        for c in controls {
            each(c.member("targets"), "node", "param")?;
        }
    }
    each(d.member("assignments"), "node", "param")?;
    Ok(refs)
}
/// Whether the node in `graph` has parameter `param`.
pub(super) fn has_param(graph: &Graph, node: u32, param: u32) -> bool {
    graph.node(node).is_some_and(|n| n.host.parameters(|ps| ps.iter().any(|p| p.id == param)))
}
/// A port list as the document has it: each port's ID, channels and flags (checkPorts).
fn check_ports(list: &Value, expected: &[(u32, u32, u32)]) -> Result<(), String> {
    let entries = array(list, MAX_AUDIO_CHANNELS)?;
    if entries.len() != expected.len() {
        return Err(bad("audio port layout changed"));
    }
    for (e, &(id, channels, flags)) in entries.iter().zip(expected) {
        fields(e, &["id", "channels", "flags"])?;
        if integer(field(e, "id")?, u32::MAX)? != id || integer(field(e, "channels")?, u32::MAX)? != channels || integer(field(e, "flags")?, u32::MAX)? != flags
        {
            return Err(bad("audio port layout changed"));
        }
    }
    Ok(())
}
pub(super) fn check_host_ports(node: &Value, h: &Host) -> Result<(), String> {
    let list = |input| h.ports(input, |p| p.iter().map(|p| (p.id, p.channels, p.flags)).collect::<Vec<_>>());
    check_ports(field(node, "inputs")?, &list(true))?;
    check_ports(field(node, "outputs")?, &list(false))
}
pub(super) fn check_note_ports(node: &Value, h: &Host) -> Result<bool, String> {
    Ok(integer(field(node, "noteInputs")?, 16)? == h.note_input_ports() && integer(field(node, "noteOutputs")?, 16)? == h.note_output_ports())
}
/// A document's lock (readLock).
pub(super) fn read_lock(d: &Value) -> Result<Vec<LockEntry>, String> {
    let lock = field(d, "lock")?;
    fields(lock, &["plugins"])?;
    let mut out = Vec::new();
    for e in array(field(lock, "plugins")?, 4096)? {
        fields(e, &["format", "id", "version", "platform", "sha256"])?;
        let l = LockEntry {
            format: text(e.member("format"))?.into(),
            id: text(e.member("id"))?.into(),
            version: text(e.member("version"))?.into(),
            platform: text(e.member("platform"))?.into(),
            sha256: text(e.member("sha256"))?.into(),
        };
        if (l.format != "clap" && l.format != "lv2") || l.id.is_empty() || l.platform.is_empty() || l.sha256.len() != 64 {
            return Err(bad("invalid lock entry"));
        }
        out.push(l);
    }
    Ok(out)
}
/// library.cpp's readInfo over the document already parsed.
pub(super) fn read_info(d: &Value) -> Result<PerformanceInfo, String> {
    let info = d.member("info").filter(|i| matches!(i, Value::Object(_))).ok_or("no info block")?;
    let s = |v: Option<&Value>| if let Some(Value::String(s)) = v { s.clone() } else { String::new() };
    let mut out = PerformanceInfo {
        id: s(info.member("id")),
        name: s(info.member("name")),
        description: s(info.member("description")),
        color: s(info.member("color")),
        revision: s(info.member("revision")),
        parent: s(info.member("parent")),
        hash: s(info.member("hash")),
        ..Default::default()
    };
    if let Some(Value::Array(tags)) = info.member("tags") {
        out.tags = tags.iter().map(|t| s(Some(t))).collect();
    }
    if let Some(o) = info.member("origin").filter(|o| !matches!(o, Value::Null)) {
        out.origin = super::Origin { library: s(o.member("library")), item: s(o.member("item")), hash: s(o.member("hash")) };
    }
    if out.id.len() > 64 || check_info(&out).is_err() {
        return Err("invalid info".into());
    }
    Ok(out)
}
/// performanceRoot: the folder, made canonical.
pub(super) fn performance_root(directory: &str) -> Result<PathBuf, String> {
    if directory.is_empty() || directory.contains('\0') {
        return Err(bad("invalid directory"));
    }
    let at = Path::new(directory);
    std::fs::canonicalize(at).map_err(|e| state::std_fs_error("canonical", &e, &[at, Path::new("")]).message)
}
/// What a Performance was read from (stamp): performance.json's last write, as a number.
pub(super) fn stamp(root: &Path) -> Option<u128> {
    let when = std::fs::metadata(root.join("performance.json")).and_then(|m| m.modified()).ok()?;
    Some(when.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos()))
}
/// sameTree: two folders hold the same files, byte for byte.
fn same_tree(a: &Path, b: &Path) -> bool {
    let (Ok(left), Ok(right)) = (super::files_under(a), super::files_under(b)) else { return false };
    let relative = |root: &Path, files: &[PathBuf]| -> Vec<PathBuf> { files.iter().filter_map(|f| f.strip_prefix(root).ok().map(Path::to_path_buf)).collect() };
    let (mut l, mut r) = (relative(a, &left), relative(b, &right));
    l.sort();
    r.sort();
    l == r && l.iter().all(|f| matches!((std::fs::read(a.join(f)), std::fs::read(b.join(f))), (Ok(x), Ok(y)) if x == y))
}
/// stateRefusal and stateFileMissing: what a stand-in would take the place of (#331).
/// Reads and parses `root/performance.json` with the same bounds and preflight depth as `performance.cpp`'s `document`.
pub(super) fn read_document(root: &Path) -> Result<Value, String> {
    let file = root.join("performance.json");
    // A missing document in the C++'s own words (its file_size, MSVC's on Windows); state::read says the rest.
    std::fs::metadata(&file).map_err(|e| state::std_fs_error("file_size", &e, &[&file]).message)?;
    let bytes = state::read(&file, MAX_DOCUMENT).map_err(|f| f.message)?;
    if let Some(error) = json::preflight(&bytes, 32) {
        return Err(bad(error));
    }
    json::parse(&bytes).ok_or_else(|| bad("invalid JSON"))
}

pub(super) fn state_refusal(e: &str) -> bool {
    e.contains("CLAP state restore failed") || (e.contains("No such file") && e.contains("filesystem error"))
}
/// documentPlacement: RFC 0045's plugin groups, the group each node of a document is placed in, decided from its audio
/// wires before any plugin loads (a part's instrument alone, its inserts together, each bus and the master their own);
/// each load of a document its own groups.
pub(super) fn document_placement(nodes: &[Value], wires: &[Value]) -> Result<BTreeMap<String, oscairn_engine_core::PlacementGroup>, String> {
    static LOADS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let keys = nodes.iter().map(|n| text(n.member("key")).map(str::to_owned)).collect::<Result<Vec<_>, _>>()?;
    let mut audio = Vec::new();
    for w in wires {
        if text(w.member("kind"))? == "audio" {
            audio.push((text(w.member("from"))?.to_owned(), text(w.member("to"))?.to_owned()));
        }
    }
    let load = LOADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    Ok(oscairn_engine_core::placement_groups(&keys, &audio, &format!("load-{load}/")))
}
/// standIn: a node's plugin that is not here, or refused its state, standing in its place (unavailable_plugin.h): its
/// saved identity, ports, and the parameters the document (`refs`) and its saved snapshot name.
pub(super) fn stand_in_with_path(node: &Value, snapshot: &Path, refs: &BTreeSet<u32>, reason: &str, refused: bool, path: String) -> Result<Host, String> {
    let plugin = field(node, "plugin")?;
    let c = |s: &str| CString::new(s).unwrap_or_default();
    let (id, version) = (text(plugin.member("id"))?, text(plugin.member("version"))?);
    let descriptor =
        Descriptor { path: c(&path), id: c(id), version: c(version), name: c(text(node.member("name"))?), ..Default::default() };
    let ports = |list: &Value| -> Result<Vec<Port>, String> {
        array(list, MAX_AUDIO_CHANNELS)?
            .iter()
            .map(|e| {
                Ok(Port {
                    id: integer(field(e, "id")?, u32::MAX)?,
                    name: CString::default(),
                    channels: integer(field(e, "channels")?, u32::MAX)?,
                    flags: integer(field(e, "flags")?, u32::MAX)?,
                })
            })
            .collect()
    };
    let (inputs, outputs) = (ports(field(node, "inputs")?)?, ports(field(node, "outputs")?)?);
    let (note_inputs, note_outputs) = (integer(field(node, "noteInputs")?, 16)?, integer(field(node, "noteOutputs")?, 16)?);
    let mut ids = refs.clone();
    if let Ok(bytes) = state::read(&snapshot.join("snapshot"), 2 * 1024 * 1024) {
        let text = String::from_utf8_lossy(&bytes);
        let mut words = text.split_ascii_whitespace();
        if words.next() == Some("parameters") && words.next().is_some_and(|v| v.parse::<u32>().is_ok()) {
            // As an istream reads them: pairs until one does not read.
            while let (Some(Ok(id)), Some(Ok(value))) = (words.next().map(str::parse::<u32>), words.next().map(str::parse::<f64>)) {
                if !value.is_finite() {
                    break;
                }
                ids.insert(id);
            }
        }
    }
    let parameters = ids
        .into_iter()
        .map(|id| Parameter {
            id,
            name: c(&format!("Parameter {id}")),
            module: CString::default(),
            minimum: -1e9,
            maximum: 1e9,
            default_value: 0.0,
            flags: 0,
            widget: 0,
            priority: 0,
            range_high: u32::MAX,
            group: 0,
            role: 0,
            view: 0,
            field: 0,
            index: 0,
            algorithms: Vec::new(),
            seconds: Vec::new(),
        })
        .collect();
    let how = if refused { " refused its saved state (" } else { " is not here (" };
    let reason = format!("{id} {version}{how}{reason}); its place and saved state are kept");
    Ok(Host::direct(Instance::stand_in(StandInPlugin { descriptor, inputs, outputs, note_inputs, note_outputs, parameters, reason })))
}
/// The existing load stand-in keeps the document's path; import supplies its own C++ path rule.
pub(super) fn stand_in(node: &Value, snapshot: &Path, refs: &BTreeSet<u32>, reason: &str, refused: bool) -> Result<Host, String> {
    let hint = text(Some(field(field(node, "plugin")?, "pathHint")?))?;
    stand_in_with_path(node, snapshot, refs, reason, refused, hint.to_owned())
}
/// within: `at` is inside `root` (both canonical).
fn within(at: &Path, root: &Path) -> bool {
    std::fs::canonicalize(root).is_ok_and(|r| at.strip_prefix(&r).is_ok_and(|rel| rel.components().next().is_some()))
}

impl Session {
    /// Session::addedBuild: a build add() was given in this process, by canonical path.
    pub(in crate::session) fn added_build(&mut self, path: &str) {
        if let Ok(at) = std::fs::canonicalize(path) {
            self.performance.added.insert(at);
        }
    }
    /// Session::savedBuild: native code is never loaded from a path a document names (RFC 0006); only from a build
    /// this process was given, or the plugin store. shortcut: no bundled folder or plugin search paths yet.
    pub(in crate::session) fn saved_build(&self, hint: &str) -> Option<PathBuf> {
        let at = std::fs::canonicalize(hint).ok().filter(|_| !hint.is_empty())?;
        if self.performance.added.contains(&at) {
            return Some(at);
        }
        let data = crate::files::data_home().ok()?;
        if within(&at, &data.join("Plugins")) {
            return Some(at);
        }
        self.hosts.bundled_plugins.iter().any(|root| within(&at, root)).then_some(at)
    }
    /// storedPlugin: this platform's build of the plugin in the store.
    pub(in crate::session) fn stored_plugin(format: &str, id: &str, version: &str) -> Option<PathBuf> {
        let folder = crate::files::data_home().ok()?.join("Plugins").join(format).join(oscairn_package::rules::plugin_folder_name(id, version));
        let here = folder.join(oscairn_package::rules::platform());
        let extension = if format == "lv2" { "lv2" } else { "clap" };
        std::fs::read_dir(&here).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == extension))
    }

    /// Session::loadPerformance: the Performance in `directory` opened in place of the open one; `fresh` reads every
    /// plugin afresh, keeping and taking over none.
    pub fn load_performance(&mut self, directory: &str, fresh: bool) -> Result<(), String> {
        self.performance.fresh = fresh;
        let result = self.open_performance(directory);
        self.performance.fresh = false;
        if let Err(e) = &result {
            self.performance.refused_loads += 1;
            self.performance.refusal = e.clone();
        }
        result
    }

    /// Session::reloadPerformance: the open Performance's saved files opened afresh.
    pub fn reload_performance(&mut self) -> Result<(), String> {
        let Some(root) = self.performance.open_root.clone() else {
            return Err("the open Performance has never been saved, so there is nothing to reload".into());
        };
        self.load_performance(&root, true)
    }

    /// Session::openPerformance: refuse an over-budget incoming Performance before reading it.
    fn open_performance(&mut self, directory: &str) -> Result<(), String> {
        let began = Instant::now();
        let _open_phase = self.shared.timing.begin_open(); // session.cpp:682-695; the guard stops a failed read at phase 1
        let root = performance_root(directory)?;
        // Opening a Performance keeps what an audition tried; auditionStart sets its own after (performance.cpp:1139).
        self.audition = None;
        if !self.staged {
            self.record(); // an edit not yet a step (a control moved) is one before holding asks whether any was made
        }
        if self.budget().cpu > 0.0 {
            let estimate = self.estimate(&root.to_string_lossy())?;
            if !estimate.fits {
                return Err(bad(format!("this Performance {}", self.too_much(&estimate))));
            }
        }
        let fresh = self.performance.fresh;
        let keep = self.performance.keep_instances;
        let mut prepared = None;
        if let Some(p) = self.performance.prepared.take() {
            self.performance.prepared_opportunistic = false;
            if !fresh && !keep && p.root == root && p.stamp == stamp(&root) {
                prepared = Some(*p);
            }
        } else {
            self.performance.prepared_opportunistic = false;
        }
        if prepared.is_none() && !fresh && !keep {
            let now = stamp(&root);
            if let Some(pos) = self.performance.prepared_more.iter().position(|p| p.root == root && p.stamp == now) {
                prepared = Some(self.performance.prepared_more.swap_remove(pos));
            }
        }
        let mut prepared = match prepared {
            Some(p) => p,
            None => self.read_taking(&root, !fresh && !keep, !fresh && !keep)?,
        };
        let mut stats = std::mem::take(&mut prepared.stats);
        let publish_began = Instant::now();
        self.shared.timing.open_publishing();
        self.open(&mut prepared)?;
        self.shared.timing.open_published();
        stats.publish = publish_began.elapsed().as_secs_f64() * 1000.0;
        self.shared.timing.callback.warm_up();
        self.shared.timing.lateness.warm_up();
        if !keep {
            self.remember(&root);
            self.performance.open_root = Some(root.to_string_lossy().into_owned());
        }
        stats.total = began.elapsed().as_secs_f64() * 1000.0;
        self.performance.last_open = stats; // performance.cpp:1232
        Ok(())
    }

    /// Session::readTaking: read with the instances it may take over: those kept warm, and the playing ones free.
    pub(super) fn read_taking(&mut self, root: &Path, take_warm: bool, take_playing: bool) -> Result<Prepared, String> {
        // A worker that died a moment ago, not yet seen by its supervisor, reads as failed now: no instance of it is taken
        // over (it is loaded afresh, as for one known to have failed), and its supervisor restarts it.
        oscairn_engine_core::check_workers();
        // A worker that stopped is told by its failure, which its supervisor clears when it restarts it, within the open
        // (issue 350): so a restart since counts too.
        let restarts: BTreeMap<u32, u64> = self.nodes.keys().filter_map(|&n| self.graph.node(n).map(|x| (n, x.host.statistics().restarts))).collect();
        let mut stopped: Vec<u32> = Vec::new();
        let stopped_now = |s: &Session, stopped: &mut Vec<u32>| {
            for (&n, &was) in &restarts {
                let Some(h) = s.graph.node(n).map(|x| &x.host) else { continue };
                if (!h.failure().is_empty() || h.statistics().restarts > was) && !stopped.contains(&n) {
                    stopped.push(n);
                }
            }
        };
        stopped_now(self, &mut stopped);
        let mut free: Vec<Free> = if take_warm { std::mem::take(&mut self.performance.warm) } else { Vec::new() };
        if take_playing {
            let mut more = self.free_instances(&BTreeSet::new());
            // The middle rule (RFC 0021): a playing instance is kept warm instead of taken over while that fits the warm limit.
            for (count, f) in more.iter_mut().enumerate() {
                f.keep = count < WARM_LIMIT;
            }
            free.extend(more);
        }
        // A worker still dying when the check ran, or dying or hanging during the read, fails the request into an instance
        // of it; the check then fails it as its supervisor would, and the read starts again: its instances are skipped as
        // any failed one's, its nodes loaded afresh with the document's state. A pass is tried again only when a worker
        // failed during it, at most once for each instance offered. One stopped or still dying fails within half a second
        // of making no progress, not the reply timeout's 30 s each.
        let bound = oscairn_engine_core::ReplyBound::new(std::time::Duration::from_millis(500));
        let mut pass = 0;
        let mut result;
        loop {
            let failures = oscairn_engine_core::worker_failures();
            result = self.read(root, &mut free, take_playing);
            if result.is_ok() {
                break;
            }
            // Instances kept warm it gave a state to before it failed hold that state now, not the one remembered.
            for w in &mut self.performance.warm {
                w.loaded.source.clear();
            }
            for f in &mut free {
                f.loaded.source.clear();
            }
            oscairn_engine_core::check_workers();
            stopped_now(self, &mut stopped);
            if oscairn_engine_core::worker_failures() == failures || pass >= free.len() + self.nodes.len() {
                break;
            }
            pass += 1;
        }
        drop(bound);
        stopped_now(self, &mut stopped); // a worker that failed inside the read, which took its instances afresh without the read failing
        if let (Ok(p), false) = (&mut result, stopped.is_empty()) {
            let names: Vec<&str> = stopped.iter().filter_map(|n| self.nodes.get(n).map(String::as_str)).collect();
            let notice = format!("Plugins of the last Performance whose worker had stopped, loaded afresh where this one uses them: {}", names.join(", "));
            eprintln!("oscairn: {notice}");
            p.notices.push(notice);
        }
        // Those kept warm it did not take stay kept warm; after a read that failed, not as holding what they held.
        for mut f in free.into_iter().filter(|f| f.node == 0 && f.host.is_some()) {
            if result.is_err() {
                f.loaded.source.clear();
            }
            self.performance.warm.push(f);
        }
        result
    }

    /// Session::busyNodes: what sounds, and everything it feeds.
    fn busy_nodes(&self, except: &BTreeSet<u32>) -> BTreeSet<u32> {
        let quiet = (self.rate * 3.0) as u64;
        let outgoing = self.outgoing();
        let mut busy: BTreeSet<u32> = outgoing.iter().copied().filter(|n| !except.contains(n) && !self.graph.silent(*n, quiet)).collect();
        let (routes, notes) = (self.graph.audio_routes(), self.graph.note_connections());
        loop {
            let mut more = false;
            for r in &routes {
                if busy.contains(&r.from.0) && r.to.0 != GRAPH_OUTPUT && busy.insert(r.to.0) {
                    more = true;
                }
            }
            for &(from, to) in &notes {
                if busy.contains(&from) && to != GRAPH_OUTPUT && busy.insert(to) {
                    more = true;
                }
            }
            if !more {
                return busy;
            }
        }
    }
    /// The open Performance's nodes and those still ringing out of the last.
    fn outgoing(&self) -> BTreeSet<u32> {
        let mut out = self.performance.leaving.clone();
        out.extend(self.nodes.keys());
        out
    }

    /// Session::freeInstances: the playing instances nothing sounds through, that a Performance opened from a file.
    fn free_instances(&self, except: &BTreeSet<u32>) -> Vec<Free> {
        let busy = self.busy_nodes(except);
        let mut out = Vec::new();
        for n in self.outgoing() {
            let Some(loaded) = self.performance.loaded.get(&n) else { continue };
            let Some(node) = self.graph.node(n) else { continue };
            // Engines offering effect contexts go by slice 1.
            if busy.contains(&n) || node.host.effect_resources().is_some() {
                continue;
            }
            out.push(Free { node: n, host: Some(node.host.clone()), loaded: loaded.clone(), keep: false, idle: Instant::now() });
        }
        out
    }

    /// Session::holding (issue 330 (A)): an open node whose instance holds this node's saved state as it is, and sounds.
    fn holding(&self, root: &Path, key: &str, id: &str, version: &str, skip: &BTreeSet<u32>) -> Option<u32> {
        if self.performance.fresh || self.unsaved() {
            return None; // a fresh load keeps nothing
        }
        let source = format!("{}@{}", root.join("nodes").join(key).display(), stamp(root)?);
        for &n in self.nodes.keys() {
            let Some(loaded) = self.performance.loaded.get(&n) else { continue };
            if skip.contains(&n) || self.performance.edited.contains(&n) {
                continue;
            }
            let Some(h) = self.graph.node(n).map(|x| &x.host) else { continue };
            if h.descriptor(|d| d.id.to_bytes() != id.as_bytes() || d.version.to_bytes() != version.as_bytes()) {
                continue;
            }
            // An earlier change's tail still ringing out of it: its ring-out routes are this node's, which a kept instance leaves behind.
            if self.performance.retiring.iter().any(|r| r.host.upgrade().is_some_and(|x| Arc::ptr_eq(&x, h)))
                && h.sound_contexts().iter().any(|c| c.id != 0 && c.selected_channels == 0 && !c.idle)
            {
                continue;
            }
            if loaded.source != source {
                continue;
            }
            // Silent three seconds: left to take, which compares it with the file. An effect engine is kept as it is.
            let effect = h.effect_resources().is_some();
            if !effect && self.graph.silent(n, (self.rate * 3.0) as u64) {
                continue;
            }
            return Some(n);
        }
        None
    }

    /// Session::unfed: of the kept nodes, those no outgoing node that is not kept and sounds plays into.
    fn unfed(&self, mut kept: BTreeSet<u32>) -> BTreeSet<u32> {
        let quiet = (self.rate * 3.0) as u64;
        let routes = self.graph.audio_routes();
        loop {
            let mut more = false;
            for r in &routes {
                if kept.contains(&r.to.0) && !kept.contains(&r.from.0) && r.from.0 != GRAPH_INPUT && !self.graph.silent(r.from.0, quiet) {
                    kept.remove(&r.to.0);
                    more = true;
                }
            }
            if !more {
                return kept;
            }
        }
    }

    /// Session::read: the document in `root` read into a replacement graph beside the playing one.
    fn read(&mut self, root: &Path, free: &mut [Free], take_playing: bool) -> Result<Prepared, String> {
        let began = Instant::now();
        validate_tree(root)?;
        let doc = read_document(root)?;
        let mut prepared = self.read_value(root, free, take_playing, doc)?;
        prepared.stats.read = began.elapsed().as_secs_f64() * 1000.0;
        Ok(prepared)
    }

    /// The same read over an already parsed document (a Sound is read as its one part's Performance shape).
    pub(super) fn read_value(&mut self, root: &Path, free: &mut [Free], take_playing: bool, doc: Value) -> Result<Prepared, String> {
        let stats = ReadStats::default();
        let d = &doc;
        fields(
            d,
            &[
                "format",
                "version",
                "info",
                "libraries",
                "dependencies",
                "transport",
                "audioInputs",
                "audioOutputs",
                "nodes",
                "wires",
                "parts",
                "mappings",
                "pads",
                "key",
                "master",
                "scenes",
                "sceneUntouched",
                "scene",
                "controls",
                "assignments",
                "unlinked",
                "physicalControls",
                "input",
                "lock",
            ],
        )?;
        let pads = rpc::pads_from(Some(field(d, "pads")?)).map_err(|f| bad(f.message))?;
        let key = key_from(field(d, "key")?)?;
        let master = master_from(field(d, "master")?)?;
        if text(Some(field(d, "format")?))? != "oscairn.performance" || integer(field(d, "version")?, u32::MAX)? != 14 {
            return Err(bad("unsupported format version"));
        }
        check_item_dependencies(d)?;
        fields(field(d, "info")?, &["id", "name", "description", "tags", "color", "revision", "parent", "hash", "origin"])?;
        let info = read_info(d)?;
        let lock = read_lock(d)?;
        let transport = field(d, "transport")?;
        fields(transport, &["tempo", "clockSource"])?;
        let tempo = number(field(transport, "tempo")?)?;
        let clock = text(Some(field(transport, "clockSource")?))?;
        if !(1.0..=1000.0).contains(&tempo) || (clock != "internal" && clock != "midi") {
            return Err(bad("invalid transport"));
        }
        check_ports(field(d, "audioInputs")?, &[])?;
        // shortcut: the default audio layout only, whose outputs have no flags (as the save writes them).
        let outputs: Vec<(u32, u32, u32)> = self.graph.output_ports().iter().map(|p| (p.id, p.channels, 0)).collect();
        check_ports(field(d, "audioOutputs")?, &outputs)?;
        // Every required sound asset must resolve before any plugin loads; report all that do not. An optional one missing
        // is a notice: the plugin loads, its resolve failing.
        let mut notices = Vec::new();
        if !saved_item_dependencies(d)?.is_empty() {
            let lib = self.library()?;
            notices.extend(item_load_notices(d, &lib.types, lib.all_items(), None)?);
        }
        {
            let mut library_names: BTreeMap<String, String> = BTreeMap::new();
            if let Some(l) = d.member("libraries") {
                for l in array(l, 4096)? {
                    fields(l, &["id", "name", "fingerprint"])?;
                    library_names.insert(text(Some(field(l, "id")?))?.to_owned(), text(Some(field(l, "name")?))?.to_owned());
                }
            }
            let mut missing = Vec::new();
            for node in array(field(d, "nodes")?, 256)? {
                let Some(list) = node.member("assets") else { continue };
                let mut unavailable: BTreeMap<String, (usize, String)> = BTreeMap::new();
                let mut total = 0usize;
                for a in array(list, 65536)? {
                    fields(a, &["library", "path", "sha256", "optional"])?;
                    total += 1;
                    let (library, path, sha256) = (text(Some(field(a, "library")?))?, text(Some(field(a, "path")?))?, text(Some(field(a, "sha256")?))?);
                    let optional = a.member("optional").is_some() && boolean(field(a, "optional")?)?;
                    if item_dependency(library, path, sha256, optional)?.is_some() {
                        total -= 1;
                        continue; // the load rule reports model items, not sound-file resolution
                    }
                    if let Err(e) = self.resolve_asset(library, path, sha256) {
                        if optional {
                            notices.push(format!("{}: optional {path} unavailable, so it plays without it: {e}", text(Some(field(node, "name")?))?));
                            continue;
                        }
                        let u = unavailable.entry(library.to_owned()).or_default();
                        if u.0 == 0 {
                            u.1 = e;
                        }
                        u.0 += 1;
                    }
                }
                for (library, (count, e)) in &unavailable {
                    missing.push(format!(
                        "{}: {count} of {total} files from library '{}' unavailable, e.g. {e}",
                        text(Some(field(node, "name")?))?,
                        library_names.get(library).unwrap_or(library)
                    ));
                }
            }
            if !missing.is_empty() {
                return Err(bad(format!("missing sound assets: {}", missing.join("; "))));
            }
        }
        let fresh = self.performance.fresh;
        let mut next = self.graph.prepare_replacement().map_err(|r| r.0.to_owned())?;
        let mut ids: BTreeMap<String, u32> = BTreeMap::from([("input".to_owned(), GRAPH_INPUT), ("output".to_owned(), GRAPH_OUTPUT)]);
        let mut names: BTreeMap<u32, String> = BTreeMap::new();
        let mut used = BTreeSet::new();
        let nodes = array(field(d, "nodes")?, 256)?;
        let mut definitions: BTreeMap<String, &Value> = BTreeMap::new();
        for node in nodes {
            fields(
                node,
                &["key", "name", "plugin", "engine", "inputs", "outputs", "noteInputs", "noteOutputs", "assets", "enabled", "offMode", "role", "sound", "itemChoices"],
            )?;
            let key = text(node.member("key"))?;
            let digits = key.get(5..).is_some_and(|k| k.bytes().all(|c| c.is_ascii_digit()));
            if key.len() < 6 || key.len() > 12 || !key.starts_with("node-") || !digits || definitions.insert(key.to_owned(), node).is_some() {
                return Err(bad("invalid or duplicate node key"));
            }
            let name = text(node.member("name"))?;
            if !name.is_empty() && !used.insert(name.to_owned()) {
                return Err(bad("duplicate node name"));
            }
            if text(node.member("engine"))? != key || !matches!(field(node, "sound")?, Value::Null) {
                return Err(unheld("a shared engine"));
            }
        }
        let refs = parameter_refs(d)?;
        let no_refs = BTreeSet::new();
        let refs_of = |key: &str| refs.get(key).unwrap_or(&no_refs);
        let stamped = format!("@{}", stamp(root).unwrap_or(0));
        let source = |key: &str| format!("{}{stamped}", root.join("nodes").join(key).display());
        let sources: BTreeSet<String> = definitions.keys().map(|k| source(k)).collect();
        // The plugin and build a node would load, which an instance it takes over must be (want, same).
        let want = |s: &mut Session, plugin: &Value| -> Result<Option<(String, String, String, PathBuf)>, String> {
            let (format, id, saved) = (text(plugin.member("format"))?, text(plugin.member("id"))?, text(plugin.member("version"))?);
            let Some(wanted) =
                s.saved_build(text(plugin.member("pathHint"))?).or_else(|| Session::stored_plugin(format, id, saved)).or_else(|| s.bundled_plugin(format, id))
            else {
                return Ok(None);
            };
            let build = s.build_digest(&wanted.to_string_lossy(), false);
            Ok((!build.is_empty()).then(|| (id.to_owned(), saved.to_owned(), build, wanted)))
        };
        let same = |w: &(String, String, String, PathBuf), h: &Host, l: &Loaded| {
            let (id, version, path) =
                h.descriptor(|d| (d.id.to_string_lossy().into_owned(), d.version.to_string_lossy().into_owned(), d.path.to_string_lossy().into_owned()));
            id == w.0 && version == w.1 && l.build == w.2 && std::fs::canonicalize(&path).is_ok_and(|p| p == w.3)
        };
        let (mut taken, mut origins): (Vec<u32>, BTreeMap<u32, Loaded>) = Default::default();
        let (mut beside, mut held, mut saved): (Vec<Beside>, Vec<(u32, u32)>, Vec<Saved>) = Default::default();
        let mut later: Vec<(u32, String, usize)> = Vec::new(); // playing instances taken over: their state last
                                                               // Issue 330 (A): by node key, the open nodes whose instance holds its saved state as it is.
        let mut holds: BTreeMap<String, u32> = BTreeMap::new();
        let (mut off_modes, mut roles, mut disabled) = (BTreeMap::new(), BTreeMap::new(), BTreeSet::new());
        let mut item_choices = BTreeMap::new();
        let mut holders = BTreeSet::new();
        if take_playing {
            for node in nodes {
                let key = text(node.member("key"))?;
                let plugin = field(node, "plugin")?;
                if let Some(n) = self.holding(root, key, text(plugin.member("id"))?, text(plugin.member("version"))?, &holders) {
                    holds.insert(key.to_owned(), n);
                    holders.insert(n);
                }
            }
        }
        let fed = self.unfed(holders);
        holds.retain(|_, n| fed.contains(n));
        let mut holders = fed;
        // RFC 0045's plugin groups: the group each node's plugin loads in (compute.workers).
        let placed = document_placement(nodes, array(field(d, "wires")?, MAX_AUDIO_CONNECTIONS)?)?;
        // The worker processes its loads may start, started together now instead of each at its load; as many fewer as
        // there are instances to take over. Those no load takes are ended with the read.
        struct Spares;
        impl Drop for Spares {
            fn drop(&mut self) {
                oscairn_engine_core::drop_spare_workers();
            }
        }
        let _spares = Spares;
        {
            let policy = self.placement_policy();
            let mut starts = 0usize;
            let mut chains = BTreeSet::new();
            for node in nodes {
                let plugin = field(node, "plugin")?;
                if text(plugin.member("format"))? != "clap" || policy.placement(text(plugin.member("id"))?) != oscairn_engine_core::PlacementMode::Worker {
                    continue;
                }
                let g = placed.get(text(node.member("key"))?).map(|g| g.key.clone()).unwrap_or_default();
                if !policy.chain || g.is_empty() || chains.insert(g) {
                    starts += 1;
                }
            }
            oscairn_engine_core::prestart_workers(self.rate, self.frames, starts.saturating_sub(free.len()));
        }
        let result = (|| -> Result<(), String> {
            for node in nodes {
                let key = text(node.member("key"))?.to_owned();
                let _placement = oscairn_engine_core::PlacementScope::new(placed.get(&key).cloned().unwrap_or_default());
                let plugin = field(node, "plugin")?;
                fields(plugin, &["format", "id", "version", "pathHint"])?;
                let (format, id, path) = (text(plugin.member("format"))?, text(plugin.member("id"))?, text(plugin.member("pathHint"))?);
                if (format != "clap" && format != "lv2") || id.is_empty() || path.is_empty() || lv2_path(path) != (format == "lv2") {
                    return Err(bad("invalid plugin identity or format"));
                }
                if format == "lv2" {
                    return Err(unheld("an LV2 plugin"));
                }
                let name = text(node.member("name"))?.to_owned();
                let snapshot = root.join("nodes").join(&key);
                let one = (|| -> Result<u32, String> {
                    // keep: its instance as it is, its notes going on (open's takeNotes).
                    if let Some(&n) = holds.get(&key) {
                        let host = self.graph.node(n).map(|x| x.host.clone()).ok_or("map::at:  key not found")?;
                        let w = want(self, plugin)?;
                        let loaded = self.performance.loaded.get(&n).cloned().unwrap_or_default();
                        let fits =
                            w.as_ref().is_some_and(|w| same(w, &host, &loaded)) && check_note_ports(node, &host)? && check_host_ports(node, &host).is_ok();
                        if fits {
                            let runtime = next.add_host(host.clone())?;
                            origins.insert(runtime, Loaded { build: loaded.build, source: source(&key) });
                            for f in free.iter_mut() {
                                if f.host.as_ref().is_some_and(|h| Arc::ptr_eq(h, &host)) {
                                    f.host = None;
                                }
                            }
                            taken.push(n);
                            held.push((n, runtime));
                            stats.add_reused();
                            stats.add_kept();
                            return Ok(runtime);
                        }
                        holders.remove(&n);
                    }
                    // claim: a playing instance with the node's sounds prepared beside its own, selected at the cue.
                    if take_playing && !fresh {
                        let mut w = None;
                        let candidates: Vec<u32> = self.nodes.keys().copied().collect();
                        for n in candidates {
                            let Some(loaded) = self.performance.loaded.get(&n).cloned() else { continue };
                            let Some(host) = self.graph.node(n).map(|x| x.host.clone()) else { continue };
                            let keeps = free.iter().any(|f| f.host.as_ref().is_some_and(|h| Arc::ptr_eq(h, &host)) && sources.contains(&f.loaded.source));
                            if holders.contains(&n) || taken.contains(&n) || keeps || !host.prepares_snapshots() || host.effect_resources().is_some() {
                                continue;
                            }
                            if w.is_none() {
                                w = want(self, plugin)?;
                                if w.is_none() {
                                    break;
                                }
                            }
                            if !w.as_ref().is_some_and(|w| same(w, &host, &loaded)) || !check_note_ports(node, &host)? || check_host_ports(node, &host).is_err()
                            {
                                continue;
                            }
                            let old: Vec<u32> = host.sound_contexts().iter().map(|c| c.id).filter(|&id| id != 0).collect();
                            let began = Instant::now();
                            let prepared = host.prepare_snapshot(&snapshot.to_string_lossy());
                            ReadStats::time(&stats.beside, began);
                            let selected = match prepared {
                                Ok(s) => s,
                                Err(e) => {
                                    let was = self.nodes.get(&n).cloned().unwrap_or_default();
                                    eprintln!("oscairn: {name}: its sounds not prepared beside {was}'s: {}", e.message);
                                    continue;
                                }
                            };
                            let fresh_ids = host.sound_contexts().iter().map(|c| c.id).filter(|id| *id != 0 && !old.contains(id)).collect();
                            let now = next.add_host(host.clone())?;
                            origins.insert(now, Loaded { build: loaded.build, source: source(&key) });
                            for f in free.iter_mut() {
                                if f.host.as_ref().is_some_and(|h| Arc::ptr_eq(h, &host)) {
                                    f.host = None; // neither kept warm nor taken over twice
                                }
                            }
                            taken.push(n);
                            beside.push(Beside { was: n, now, host, old, fresh: fresh_ids, selected, chokes: false });
                            stats.add_reused();
                            return Ok(now);
                        }
                    }
                    // take: a free instance of the same plugin and build, one holding this node's state first.
                    if free.iter().any(|f| f.host.is_some()) {
                        if let Some(w) = want(self, plugin)? {
                            let fits = |f: &Free| f.host.as_ref().is_some_and(|h| !holders.contains(&f.node) && same(&w, h, &f.loaded));
                            let at = free
                                .iter()
                                .position(|f| f.loaded.source == source(&key) && fits(f))
                                .or_else(|| free.iter().position(|f| !f.keep && fits(f)))
                                .or_else(|| free.iter().position(fits));
                            if let Some(f) = at {
                                let host = free.get_mut(f).and_then(|x| x.host.take()).ok_or("no free instance")?;
                                let mut runtime = next.add_host(host)?;
                                stats.add_reused();
                                let entry = free.get(f).ok_or("no free instance")?;
                                origins.insert(runtime, Loaded { build: entry.loaded.build.clone(), source: source(&key) });
                                if entry.node != 0 {
                                    taken.push(entry.node);
                                    later.push((runtime, key.clone(), f)); // playing instances: their state last
                                } else {
                                    let from = source(&key);
                                    let restoring = |s: &mut Session, next: &mut Graph, n| {
                                        s.restore_taken(next, n, node, root, free, f, &from, &mut origins, &mut taken, &mut saved, &stats)
                                    };
                                    if self.restore_or_stand_in(&mut next, &mut runtime, node, root, refs_of(&key), false, false, restoring, &stats)? {
                                        origins.remove(&runtime);
                                    }
                                }
                                return Ok(runtime);
                            }
                        }
                    }
                    // Loaded afresh: the build at its saved path, else the store's.
                    let version = text(plugin.member("version"))?;
                    let mut reason = "not installed".to_owned();
                    let saved_path = self.saved_build(path);
                    if saved_path.is_none() && Path::new(path).exists() {
                        reason = "its saved path is not an installed plugin build, and plugins load only from installed builds".into();
                    }
                    for i in 0..3 {
                        // Each candidate read only when the one before did not load: the bundled folder's plugins are each
                        // opened to read their IDs (resolvePlugin's "the folder read only when needed").
                        let candidate = match i {
                            0 => saved_path.clone(),
                            1 => Session::stored_plugin(format, id, version),
                            _ => self.bundled_plugin(format, id),
                        };
                        let Some(candidate) = candidate else { continue };
                        if !candidate.exists() {
                            continue;
                        }
                        let at = candidate.to_string_lossy().into_owned();
                        let began = Instant::now();
                        let added = crate::local_socket::load_window(self, || {
                            stats.add_loaded();
                            next.add(&at, id)
                        });
                        ReadStats::time(&stats.load, began);
                        match added {
                            Ok(n) => {
                                let have = next.node(n).map(|x| x.host.descriptor(|d| d.version.to_string_lossy().into_owned())).unwrap_or_default();
                                if have == version {
                                    let build = self.build_digest(&at, false);
                                    origins.insert(n, Loaded { build, source: source(&key) });
                                    let mut n = n;
                                    if self
                                        .restore_or_stand_in(&mut next, &mut n, node, root, refs_of(&key), false, true, |s, next, n| s.restore(next, n, node, root, &stats), &stats)?
                                    {
                                        origins.remove(&n);
                                    }
                                    return Ok(n);
                                }
                                next.remove(n);
                                reason = format!("version {have} installed");
                            }
                            Err(e) => reason = e,
                        }
                    }
                    // Not here: it stands in its place (RFC 0006), silent, its saved state kept.
                    let mut n = next.add_host(Arc::new(stand_in(node, &snapshot, refs_of(&key), &reason, false)?))?;
                    self.restore_or_stand_in(&mut next, &mut n, node, root, refs_of(&key), false, true, |s, next, n| s.restore(next, n, node, root, &stats), &stats)?;
                    Ok(n)
                })();
                // Its stored mode when off (issue 477), read as part of the node.
                let runtime = one
                    .and_then(|n| {
                        if !boolean(field(node, "enabled")?)? {
                            disabled.insert(n); // off, and never sounded here
                        }
                        if let Some(m) = node.member("offMode") {
                            off_modes.insert(n, OffMode::named(text(Some(m))?).ok_or_else(|| bad("invalid off mode"))?);
                        }
                        // Its role (RFC 0016), if it has one.
                        if let Some(r) = node.member("role") {
                            let role = text(Some(r))?;
                            if !Session::NODE_ROLES.contains(&role) {
                                return Err(bad("invalid node role"));
                            }
                            roles.insert(n, role.to_owned());
                        }
                        let choices = super::item_choices_of(node)?;
                        if !choices.is_empty() {
                            item_choices.insert(n, choices);
                        }
                        Ok(n)
                    })
                    .map_err(|e| bad(format!("cannot restore {name} ({id}): {e}")))?;
                ids.insert(key, runtime);
                names.insert(runtime, name);
            }
            Ok(())
        })();
        let put_back = |s: &Saved| {
            if let Err(e) = super::pool::load(&s.host, &s.folder.path.join("was").to_string_lossy()) {
                eprintln!("oscairn: {} not given its own state back: {}", s.host.descriptor(|d| d.id.to_string_lossy().into_owned()), e.message);
            }
        };
        if let Err(e) = result {
            for s in &saved {
                put_back(s);
            }
            return Err(e);
        }
        let node_of = |v: &Value| -> Result<u32, String> {
            let key = text(Some(v))?;
            ids.get(key).copied().ok_or_else(|| bad(format!("unknown node reference {key}")))
        };
        let (mut wires, mut parts, mut next_part) = (Vec::new(), Vec::new(), 1u32);
        let mut part_ids = BTreeSet::new();
        let mut part_nodes = BTreeSet::new();
        for p in array(field(d, "parts")?, 256)? {
            fields(p, &["id", "name", "input", "chain", "splits", "output", "bus", "sends", "level", "pan", "mute", "solo", "midiOut", "key", "from"])?;
            let id = integer(field(p, "id")?, u32::MAX)?;
            if id == u32::MAX {
                return Err(bad("an ID with no ID after it"));
            }
            let from = match field(p, "from")? {
                Value::Null => PartSource::default(),
                f => {
                    fields(f, &["sound", "revision", "name", "modified"])?;
                    let (sound, revision, name) = (text(Some(field(f, "sound")?))?, text(Some(field(f, "revision")?))?, text(Some(field(f, "name")?))?);
                    let from = PartSource { sound: sound.to_owned(), revision: revision.to_owned(), name: name.to_owned(), modified: boolean(field(f, "modified")?)? };
                    if from.sound.is_empty() {
                        return Err(bad("a part's source names no Sound"));
                    }
                    from
                }
            };
            if id == 0 || !part_ids.insert(id) {
                return Err(bad("invalid or duplicate part"));
            }
            if json::parse(br#"{"devices":[],"channel":0}"#).as_ref() != p.member("midiOut") {
                return Err(unheld("a part's MIDI out"));
            }
            let input = input_from(field(p, "input")?)?;
            let key = match field(p, "key")? {
                Value::Null => None,
                k => Some(key_from(k)?),
            };
            let mut seen = BTreeSet::new();
            let chain = read_chain(field(p, "chain")?, &node_of, &mut part_nodes, &mut seen)?;
            let mut splits: Vec<Split> = Vec::new();
            for sp in array(field(p, "splits")?, 256)? {
                fields(sp, &["id", "kind", "splitter", "joiner", "lanes"])?;
                let sid = integer(field(sp, "id")?, u32::MAX)?;
                if sid == 0 || sid >= crate::session::SPLIT_MARK {
                    return Err(bad("invalid split"));
                }
                let kind = SplitKind::named(text(Some(field(sp, "kind")?))?).ok_or_else(|| bad("invalid split kind"))?;
                let joins = matches!(kind, SplitKind::LeftRight | SplitKind::MidSide);
                let splitter = read_split_node(
                    sp,
                    "splitter",
                    if kind == SplitKind::Ports { None } else { Some(crate::session::parts::SPLIT_PLUGIN) },
                    kind != SplitKind::Copy,
                    &next,
                    &node_of,
                    &mut seen,
                    &mut part_nodes,
                )?;
                let joiner = read_split_node(
                    sp,
                    "joiner",
                    Some(crate::session::parts::JOIN_PLUGIN),
                    joins,
                    &next,
                    &node_of,
                    &mut seen,
                    &mut part_nodes,
                )?;
                let mut lanes = Vec::new();
                for l in array(field(sp, "lanes")?, 16)? {
                    fields(l, &["chain", "zones", "level", "pan", "mute", "solo", "port"])?;
                    let lchain = read_chain(field(l, "chain")?, &node_of, &mut part_nodes, &mut seen)?;
                    let zones = zones_from(field(l, "zones")?)?;
                    let has_port = l.member("port").is_some();
                    if has_port != (kind == SplitKind::Ports) {
                        return Err(bad("a ports split's lanes, and only they, name a port"));
                    }
                    let port = if has_port { integer(field(l, "port")?, u32::MAX)? } else { 0 };
                    let (level, pan) = (number(field(l, "level")?)?, number(field(l, "pan")?)?);
                    let mute = boolean(field(l, "mute")?)?;
                    let solo = boolean(field(l, "solo")?)?;
                    if level < 0.0 || !(-1.0..=1.0).contains(&pan) {
                        return Err(bad("invalid lane level or pan"));
                    }
                    lanes.push(Lane { chain: lchain, zones, port, level, pan, mute, solo });
                }
                if lanes.is_empty() || splits.iter().any(|s| s.id == sid) {
                    return Err(bad("invalid or duplicate split"));
                }
                if (joins && lanes.len() != 2) || (kind == SplitKind::Bands && !(2..=4).contains(&lanes.len())) {
                    return Err(bad("wrong number of lanes for the split's kind"));
                }
                if kind == SplitKind::Ports {
                    check_ports_split(splitter, &lanes, &next)?;
                }
                splits.push(Split { id: sid, kind, splitter, joiner, lanes });
            }
            let mut reached = BTreeSet::new();
            reach_splits(&chain, &splits, &mut reached)?;
            if reached.len() != splits.len() {
                return Err(bad("a split is not in the part's chain"));
            }
            let bus = integer(field(p, "bus")?, u32::MAX)?;
            let level = number(field(p, "level")?)?;
            let mute = boolean(field(p, "mute")?)?;
            let solo = boolean(field(p, "solo")?)?;
            let pan = number(field(p, "pan")?)?;
            if level < 0.0 || !(-1.0..=1.0).contains(&pan) {
                return Err(bad("invalid part level or pan"));
            }
            let mut sends = Vec::new();
            for s in array(field(p, "sends")?, 256)? {
                fields(s, &["bus", "level"])?;
                let send = Send { bus: integer(field(s, "bus")?, u32::MAX)?, level: number(field(s, "level")?)? };
                if send.level < 0.0 {
                    return Err(bad("invalid send level"));
                }
                sends.push(send);
            }
            parts.push(Part {
                id,
                name: text(p.member("name"))?.to_owned(),
                input,
                chain,
                splits,
                output: integer(field(p, "output")?, u32::MAX)?,
                bus,
                level,
                pan,
                mute,
                solo,
                sends,
                from,
                midi_out: Default::default(),
                key,
            });
            next_part = next_part.max(id + 1);
        }
        for p in &parts {
            if p.bus != 0 {
                bus_of(&parts, p.bus)?;
            }
            for s in &p.sends {
                bus_of(&parts, s.bus)?;
            }
        }
        {
            let mut into: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
            for p in &parts {
                let below = into.entry(p.id).or_default();
                if p.bus != 0 {
                    below.push(p.bus);
                }
                for s in &p.sends {
                    below.push(s.bus);
                }
            }
            let mut state: BTreeMap<u32, u8> = BTreeMap::new();
            let mut path: Vec<(u32, usize)> = Vec::new();
            for &root in into.keys() {
                if state.get(&root).copied().unwrap_or(0) != 0 {
                    continue;
                }
                state.insert(root, 1);
                path.push((root, 0));
                while let Some(&mut (at, ref mut k)) = path.last_mut() {
                    let below = into.get(&at).map(Vec::as_slice).unwrap_or(&[]);
                    if let Some(&j) = below.get(*k) {
                        *k += 1;
                        if state.get(&j).copied().unwrap_or(0) == 1 {
                            return Err(bad("a bus loops into itself"));
                        }
                        if state.get(&j).copied().unwrap_or(0) == 0 {
                            state.insert(j, 1);
                            path.push((j, 0));
                        }
                        continue;
                    }
                    state.insert(at, 2);
                    path.pop();
                }
            }
            if bus_ways(&parts) > BUS_VISITS {
                return Err(bad("a bus reaches other buses by more than 256 ways"));
            }
            if split_paths(&parts, &disabled, &off_modes) > SPLIT_VISITS {
                return Err(bad("a part's splits make more than 4096 paths"));
            }
        }
        for c in array(field(d, "wires")?, MAX_AUDIO_CONNECTIONS)? {
            let (kind, owner) = (text(c.member("kind"))?, text(c.member("owner"))?);
            if (kind != "audio" && kind != "notes") || (owner != "part" && owner != "user") {
                return Err(bad("invalid wire"));
            }
            let mut allowed = vec![
                "kind", "owner", "from", "to", "fromPort", "toPort", "channels", "level", "pan", "mute", "solo", "zones", "send", "split", "lane", "fader",
                "enabled",
            ];
            if owner == "part" {
                allowed.push("part");
            }
            fields(c, &allowed)?;
            let mut w = Wire {
                kind: if kind == "audio" { WireKind::Audio } else { WireKind::Notes },
                owner: if owner == "part" { WireOwner::Part } else { WireOwner::User },
                ..Wire::default()
            };
            if owner == "part" {
                w.part = integer(field(c, "part")?, u32::MAX)?;
                if !part_ids.contains(&w.part) {
                    return Err(bad("wire of an unknown part"));
                }
            }
            (w.from, w.to) = (node_of(field(c, "from")?)?, node_of(field(c, "to")?)?);
            (w.from_port, w.to_port) = (integer(field(c, "fromPort")?, u32::MAX)?, integer(field(c, "toPort")?, u32::MAX)?);
            for pair in array(field(c, "channels")?, MAX_AUDIO_CHANNELS)? {
                let ends = array(pair, 2)?;
                let [a, b] = ends else { return Err(bad("invalid channel pair")) };
                w.channels.push((integer(a, MAX_AUDIO_CHANNELS as u32 - 1)?, integer(b, MAX_AUDIO_CHANNELS as u32 - 1)?));
            }
            (w.level, w.pan, w.mute, w.solo) =
                (number(field(c, "level")?)?, number(field(c, "pan")?)?, boolean(field(c, "mute")?)?, boolean(field(c, "solo")?)?);
            if w.level < 0.0 || !(-1.0..=1.0).contains(&w.pan) {
                return Err(bad("invalid wire level or pan"));
            }
            w.zones = zones_from(field(c, "zones")?)?;
            if w.kind == WireKind::Audio && !w.zones.is_empty() {
                return Err(bad("audio wires have no zones"));
            }
            w.enabled = boolean(field(c, "enabled")?)?;
            (w.send, w.split, w.lane) = (integer(field(c, "send")?, u32::MAX)?, integer(field(c, "split")?, u32::MAX)?, integer(field(c, "lane")?, u32::MAX)?);
            if w.split != 0 && w.owner != WireOwner::Part {
                return Err(bad("only a part's wire joins a lane"));
            }
            w.fader = boolean(field(c, "fader")?)?;
            if w.fader && w.owner != WireOwner::Part {
                return Err(bad("only a part's wire carries its fader"));
            }
            if w.send != 0 && (w.owner != WireOwner::Part || !parts.iter().any(|p| p.id == w.send)) {
                return Err(bad("a send wire of an unknown bus"));
            }
            wires.push(w);
        }
        let mut next_wire = 1;
        for w in &mut wires {
            w.id = next_wire;
            next_wire += 1;
        }
        let sections = self.read_sections(d, &mut next, &node_of, &parts)?;
        // Last, once the whole document has been read: the playing instances taken over get their state, so a document
        // refused gives none of them another. One that refuses it, or whose state file is gone, stands in its place
        // silent, in place: the node keeps its ID (#331).
        let given = (|| -> Result<(), String> {
            for (runtime, key, f) in later {
                let node = definitions.get(&key).copied().ok_or("map::at:  key not found")?;
                let plugin = field(node, "plugin")?;
                let from = source(&key);
                let restoring =
                    |s: &mut Session, next: &mut Graph, n| s.restore_taken(next, n, node, root, free, f, &from, &mut origins, &mut taken, &mut saved, &stats);
                let mut n = runtime;
                let stood = self.restore_or_stand_in(&mut next, &mut n, node, root, refs_of(&key), true, false, restoring, &stats).map_err(|e| {
                    bad(format!("cannot restore {} ({}): {e}", text(node.member("name")).unwrap_or_default(), text(plugin.member("id")).unwrap_or_default()))
                })?;
                if stood {
                    origins.remove(&n);
                }
            }
            Ok(())
        })();
        if let Err(e) = given {
            for s in &saved {
                put_back(s);
            }
            return Err(e);
        }
        for s in saved.iter().filter(|s| !taken.contains(&s.node)) {
            put_back(s); // let go for a fresh one: it plays on
        }
        let open = super::super::timing::Open {
            name: info.name.clone(),
            reused: stats.reused.get(),
            kept: stats.kept.get(),
            loaded: stats.loaded.get(),
            load: stats.load.get(),
            restore: stats.restore.get(),
            reset: stats.reset.get(),
            save: stats.save.get(),
            beside: stats.beside.get(),
            ..Default::default()
        };

        Ok(Prepared {
            root: root.to_path_buf(),
            stamp: stamp(root),
            estimated_memory: 0,
            next,
            pads,
            info,
            lock,
            tempo,
            clock: if clock == "internal" { ClockSource::Internal } else { ClockSource::MidiClock },
            names,
            wires,
            parts,
            next_part,
            next_wire,
            taken,
            origins,
            beside,
            held,
            off_modes,
            disabled,
            key,
            master,
            roles,
            item_choices,
            stats: open,
            sections,
            notices,
        })
    }

    /// The rest of read, after the wires, in its order: the parameters scenes leave alone, scenes, the scene selected,
    /// controls, assignments, unlinked and momentary controls, the input settings, and the parameter mappings (into
    /// `next`). Each refused as read refuses it.
    fn read_sections(&self, d: &Value, next: &mut Graph, node: &dyn Fn(&Value) -> Result<u32, String>, parts: &[Part]) -> Result<Sections, String> {
        let mut out = Sections { next_scene: 1, next_macro: 1, poly_aftertouch: true, controls: true, ..Sections::default() };
        let part_is = |id: u32| parts.iter().any(|p| p.id == id);
        let mut scene_ids = BTreeSet::new();
        {
            let parameter_at = |v: &Value| -> Result<(u32, u32), String> {
                let at = (node(field(v, "node")?)?, integer(field(v, "param")?, u32::MAX)?);
                if at.0 == GRAPH_INPUT || at.0 == GRAPH_OUTPUT {
                    return Err(bad("invalid scene parameter"));
                }
                if !has_param(next, at.0, at.1) {
                    return Err(bad("unknown scene parameter"));
                }
                Ok(at)
            };
            for at in array(field(d, "sceneUntouched")?, 65536)? {
                fields(at, &["node", "param"])?;
                let p = parameter_at(at)?;
                if out.untouched.contains(&p) {
                    return Err(bad("duplicate untouched parameter"));
                }
                out.untouched.push(p);
            }
            for s in array(field(d, "scenes")?, 256)? {
                fields(
                    s,
                    &[
                        "id",
                        "name",
                        "scope",
                        "glide",
                        "curve",
                        "launch",
                        "off",
                        "offWires",
                        "parts",
                        "wires",
                        "values",
                        "controls",
                        "master",
                        "tempo",
                        "tempoLength",
                        "tempoCurve",
                    ],
                )?;
                let mut scene = Scene { id: new_id(field(s, "id")?)?, name: text(Some(field(s, "name")?))?.to_owned(), ..Scene::default() };
                scene_moves(s, &mut scene)?;
                if scene.id == 0 || !scene_ids.insert(scene.id) {
                    return Err(bad("invalid or duplicate scene"));
                }
                scene.scope = scene_scope(field(s, "scope")?)?;
                for n in array(field(s, "off")?, 256)? {
                    scene.off.push(node(n)?);
                }
                for r in array(field(s, "offWires")?, MAX_AUDIO_CONNECTIONS)? {
                    fields(r, &["kind", "part", "from", "to", "fromPort", "toPort", "send", "split", "lane", "fader"])?;
                    scene.off_wires.push(wire_ref(r, node)?);
                }
                for p in array(field(s, "parts")?, 256)? {
                    fields(p, &["part", "level", "pan", "mute", "solo", "sends", "lanes", "zones"])?;
                    let mut st = PartState {
                        part: integer(field(p, "part")?, u32::MAX)?,
                        level: number(field(p, "level")?)?,
                        pan: number(field(p, "pan")?)?,
                        mute: boolean(field(p, "mute")?)?,
                        solo: boolean(field(p, "solo")?)?,
                        sends: Vec::new(),
                        lanes: Vec::new(),
                        zones: None,
                    };
                    if st.level < 0.0 || !(-1.0..=1.0).contains(&st.pan) || !part_is(st.part) {
                        return Err(bad("invalid scene part"));
                    }
                    for x in array(field(p, "sends")?, 256)? {
                        fields(x, &["bus", "level"])?;
                        st.sends.push((integer(field(x, "bus")?, u32::MAX)?, number(field(x, "level")?)?));
                        if st.sends.last().is_some_and(|s| s.1 < 0.0) {
                            return Err(bad("invalid scene send"));
                        }
                    }
                    for l in array(field(p, "lanes")?, 4096)? {
                        fields(l, &["split", "lane", "level", "pan", "mute", "solo"])?;
                        let lane = LaneState {
                            split: integer(field(l, "split")?, u32::MAX)?,
                            lane: integer(field(l, "lane")?, u32::MAX)?,
                            level: number(field(l, "level")?)?,
                            pan: number(field(l, "pan")?)?,
                            mute: boolean(field(l, "mute")?)?,
                            solo: boolean(field(l, "solo")?)?,
                        };
                        if lane.level < 0.0 || !(-1.0..=1.0).contains(&lane.pan) {
                            return Err(bad("invalid scene lane"));
                        }
                        st.lanes.push(lane);
                    }
                    if p.member("zones").is_some() {
                        st.zones = Some(zones_from(field(p, "zones")?)?);
                    }
                    scene.parts.push(st);
                }
                for w in array(field(s, "wires")?, MAX_AUDIO_CONNECTIONS)? {
                    fields(w, &["kind", "part", "from", "to", "fromPort", "toPort", "send", "split", "lane", "fader", "level", "pan", "mute", "solo"])?;
                    let m = WireMix {
                        wire: wire_ref(w, node)?,
                        level: number(field(w, "level")?)?,
                        pan: number(field(w, "pan")?)?,
                        mute: boolean(field(w, "mute")?)?,
                        solo: boolean(field(w, "solo")?)?,
                    };
                    if m.level < 0.0 || !(-1.0..=1.0).contains(&m.pan) {
                        return Err(bad("invalid scene wire"));
                    }
                    scene.wires.push(m);
                }
                for v in array(field(s, "values")?, 65536)? {
                    fields(v, &["node", "param", "value"])?;
                    scene.values.push((parameter_at(v)?, number(field(v, "value")?)?));
                }
                for c in array(field(s, "controls")?, 4096)? {
                    fields(c, &["control", "value"])?;
                    let v = number(field(c, "value")?)?;
                    if !(0.0..=1.0).contains(&v) {
                        return Err(bad("invalid scene control value"));
                    }
                    scene.macros.push((integer(field(c, "control")?, u32::MAX)?, v));
                }
                (scene.master_level, scene.master_pan) = master_from(field(s, "master")?)?;
                scene_tempo(s, &mut scene)?;
                out.next_scene = out.next_scene.max(scene.id + 1);
                out.scenes.push(scene);
            }
            let selected = integer(field(d, "scene")?, u32::MAX)?;
            if selected != 0 && !scene_ids.contains(&selected) {
                return Err(bad("unknown selected scene"));
            }
            out.selected = selected;
        }
        // The mappings off in the selected scene are off, when it sets them.
        if let Some(s) = out.scenes.iter().find(|s| s.id == out.selected && s.scope & super::super::scenes::MAPPINGS != 0) {
            out.mapping_scene = s.id;
        }
        let mut macro_ids = BTreeSet::new();
        let list = array(field(d, "controls")?, 4096)?;
        for m in list {
            let id = new_id(field(m, "id")?)?;
            if id == 0 || !macro_ids.insert(id) {
                return Err(bad("invalid or duplicate control"));
            }
        }
        for m in list {
            fields(m, &["id", "part", "name", "value", "targets", "source"])?;
            let mut mc = Macro {
                id: integer(field(m, "id")?, u32::MAX)?,
                part: integer(field(m, "part")?, u32::MAX)?,
                name: text(Some(field(m, "name")?))?.to_owned(),
                value: number(field(m, "value")?)?,
                targets: Vec::new(),
                source_node: 0,
                source_lane: 0,
            };
            if let Some(source) = m.member("source") {
                fields(source, &["node", "lane"])?;
                (mc.source_node, mc.source_lane) = (node(field(source, "node")?)?, integer(field(source, "lane")?, u32::MAX)?);
                if mc.source_node == GRAPH_INPUT || mc.source_node == GRAPH_OUTPUT {
                    return Err(bad("invalid control source"));
                }
            }
            if mc.part != 0 && !part_is(mc.part) {
                return Err(bad("a control of an unknown part"));
            }
            if !(0.0..=1.0).contains(&mc.value) {
                return Err(bad("invalid control value"));
            }
            for t in array(field(m, "targets")?, 256)? {
                let mut target = MacroTarget::default();
                let kind = text(Some(field(t, "kind")?))?;
                const RANGE: [&str; 6] = ["start", "end", "curve", "relative", "base", "offIn"];
                let with = |own: &[&'static str]| -> Vec<&'static str> { ["kind"].iter().chain(own).chain(&RANGE).copied().collect() };
                match kind {
                    "parameter" => {
                        fields(t, &with(&["node", "param"]))?;
                        target.kind = TargetKind::Parameter;
                        (target.node, target.param) = (node(field(t, "node")?)?, integer(field(t, "param")?, u32::MAX)?);
                        if target.node == GRAPH_INPUT || target.node == GRAPH_OUTPUT {
                            return Err(bad("invalid control target"));
                        }
                        if !has_param(next, target.node, target.param) {
                            return Err(bad("unknown control target parameter"));
                        }
                    }
                    "partLevel" | "partMute" => {
                        fields(t, &with(&["part"]))?;
                        target.kind = if kind == "partLevel" { TargetKind::PartLevel } else { TargetKind::PartMute };
                        target.part = integer(field(t, "part")?, u32::MAX)?;
                        if !part_is(target.part) {
                            return Err(bad("control target of an unknown part"));
                        }
                    }
                    "sendLevel" => {
                        fields(t, &with(&["part", "bus"]))?;
                        target.kind = TargetKind::SendLevel;
                        (target.part, target.bus) = (integer(field(t, "part")?, u32::MAX)?, integer(field(t, "bus")?, u32::MAX)?);
                        let send_exists = parts
                            .iter()
                            .find(|p| p.id == target.part)
                            .is_some_and(|p| p.sends.iter().any(|s| s.bus == target.bus));
                        if !send_exists {
                            return Err(bad("control target of an unknown send"));
                        }
                        if mc.part != 0 && mc.part != target.part {
                            return Err(bad("a part's control targets only its own sends"));
                        }
                    }
                    "control" => {
                        fields(t, &with(&["control"]))?;
                        target.kind = TargetKind::Macro;
                        target.macro_id = integer(field(t, "control")?, u32::MAX)?;
                        if !macro_ids.contains(&target.macro_id) {
                            return Err(bad("control target of an unknown control"));
                        }
                    }
                    "morph" => {
                        fields(t, &with(&["from", "to"]))?;
                        target.kind = TargetKind::Morph;
                        (target.scene_from, target.scene_to) = (integer(field(t, "from")?, u32::MAX)?, integer(field(t, "to")?, u32::MAX)?);
                        if mc.part != 0
                            || !scene_ids.contains(&target.scene_from)
                            || !scene_ids.contains(&target.scene_to)
                            || target.scene_from == target.scene_to
                        {
                            return Err(bad("a morph between unknown scenes"));
                        }
                    }
                    _ => return Err(bad("invalid control target kind")),
                }
                if !rpc::curve_from(field(t, "curve")?, &mut target) {
                    return Err(bad("invalid curve"));
                }
                (target.start, target.end) = (number(field(t, "start")?)?, number(field(t, "end")?)?);
                (target.relative, target.base) = (boolean(field(t, "relative")?)?, number(field(t, "base")?)?);
                for id in array(field(t, "offIn")?, 256)? {
                    let id = integer(id, u32::MAX)?;
                    target.off_in.push(id);
                    if !scene_ids.contains(&id) {
                        return Err(bad("a mapping off in an unknown scene"));
                    }
                }
                if !((-2.0..=3.0).contains(&target.start) && (-2.0..=3.0).contains(&target.end)) {
                    return Err(bad("invalid control target range"));
                }
                mc.targets.push(target);
            }
            out.next_macro = out.next_macro.max(mc.id + 1);
            out.macros.push(mc);
        }
        // The controls must not loop, and a lane's control carries no table curve below it (Session::flattenControls): one
        // depth-first walk over the controls each targets, each control and target once, so a hostile document's many
        // paths through the same controls take no longer than its targets (a walk of every path is exponential).
        if let Some(refused) = control_graph(&out.macros) {
            return Err(bad(refused));
        }
        if out.scenes.iter().flat_map(|s| &s.macros).any(|(m, _)| !macro_ids.contains(m)) {
            return Err(bad("a scene value for an unknown control"));
        }
        // Physical controls' overrides (RFC 0011), by the control's logical identity.
        for a in array(field(d, "assignments")?, 4096)? {
            let control = text(Some(field(a, "control")?))?.to_owned();
            let kind = text(Some(field(a, "kind")?))?;
            let mut o = AssignmentOverride { control, target: Assignment::default(), part: integer(field(a, "part")?, u32::MAX)?, passes: false };
            if let Some(f) = a.member("passes") {
                o.passes = boolean(f)?;
            }
            if !valid_physical_control(&o.control) {
                return Err(bad("invalid physical control"));
            }
            if o.part != 0 && (!part_is(o.part) || (kind != "parameter" && kind != "control")) {
                return Err(bad("a part's assignment plays its own plugins and controls"));
            }
            if kind == "parameter" {
                fields(a, &["control", "kind", "node", "param", "part", "passes"])?;
                o.target.kind = AssignmentKind::Parameter;
                (o.target.node, o.target.param) = (node(field(a, "node")?)?, integer(field(a, "param")?, u32::MAX)?);
                if o.target.node == GRAPH_INPUT || o.target.node == GRAPH_OUTPUT {
                    return Err(bad("invalid assignment"));
                }
                if !has_param(next, o.target.node, o.target.param) {
                    return Err(bad("unknown assigned parameter"));
                }
            } else {
                fields(a, &["control", "kind", "id", "part", "passes"])?;
                o.target.id = integer(field(a, "id")?, u32::MAX)?;
                let id = o.target.id;
                match kind {
                    "control" => {
                        o.target.kind = AssignmentKind::Control;
                        if !out.macros.iter().any(|m| m.id == id) {
                            return Err(bad("an assignment to an unknown control"));
                        }
                    }
                    "partLevel" | "partMute" => {
                        o.target.kind = if kind == "partLevel" { AssignmentKind::PartLevel } else { AssignmentKind::PartMute };
                        if !part_is(id) {
                            return Err(bad("an assignment to an unknown part"));
                        }
                    }
                    "scene" => {
                        o.target.kind = AssignmentKind::Scene;
                        if id != 0 && !scene_ids.contains(&id) {
                            return Err(bad("an assignment to an unknown scene"));
                        }
                    }
                    "panic" => {
                        o.target.kind = AssignmentKind::Panic;
                        if id != 0 || !press_control(&o.control) {
                            return Err(bad("panic is a button's or footswitch's, with id 0"));
                        }
                    }
                    _ => return Err(bad("invalid assignment kind")),
                }
            }
            // One assignment per control for a part's Sound; the Performance's may stack, each target once.
            if out.assignments.iter().any(|x| x.control == o.control && x.part == o.part && (o.part != 0 || x.target == o.target)) {
                return Err(bad("duplicate physical control"));
            }
            out.assignments.push(o);
        }
        // The extra inputs the Performance unlinks: kept whether or not this device has them.
        if let Some(u) = d.member("unlinked") {
            for u in array(u, 256)? {
                let name = text(Some(u))?;
                if !valid_physical_control(name) || out.unlinked.iter().any(|c| c == name) {
                    return Err(bad("invalid or duplicate unlinked control"));
                }
                out.unlinked.push(name.to_owned());
            }
        }
        out.unlinked.sort();
        // The switches set not to latch (momentary), and the Performance's input settings: each stored only when not the default.
        if let Some(pc) = d.member("physicalControls") {
            let Value::Object(members) = pc else { return Err(bad("physicalControls is an object of controls")) };
            let mut seen = BTreeSet::new();
            for (name, v) in members {
                if !valid_physical_control(name) || !press_control(name) || !seen.insert(name.as_str()) {
                    return Err(bad("only a button:N or footswitch:N latches or not, once"));
                }
                fields(v, &["latch"])?;
                if let Some(l) = v.member("latch") {
                    if !boolean(l)? {
                        out.momentary.push(name.clone());
                    }
                }
            }
            out.momentary.sort();
        }
        if let Some(i) = d.member("input") {
            fields(i, &["aftertouch", "controls"])?;
            if let Some(a) = i.member("aftertouch") {
                let mode = text(Some(a))?;
                if mode != "channel" && mode != "poly" {
                    return Err(bad("input.aftertouch is channel or poly"));
                }
                out.poly_aftertouch = mode == "poly";
            }
            if let Some(c) = i.member("controls") {
                out.controls = boolean(c)?;
            }
        }
        let mut mappings = BTreeSet::new();
        for m in array(field(d, "mappings")?, 4096)? {
            fields(m, &["from", "lane", "to", "param"])?;
            let (from, lane) = (node(field(m, "from")?)?, integer(field(m, "lane")?, u32::MAX)?);
            if !mappings.insert((from, lane)) {
                return Err(bad("duplicate parameter mapping"));
            }
            next.map_param_target(from, lane, node(field(m, "to")?)?, integer(field(m, "param")?, u32::MAX)?).map_err(|r| r.0.to_owned())?;
        }
        Ok(out)
    }

    /// read's restore: a node's saved state into its instance, its ports then as saved.
    fn restore(&mut self, next: &mut Graph, runtime: u32, node: &Value, root: &Path, stats: &ReadStats) -> Result<(), String> {
        self.restore_impl(next, runtime, node, root, stats, true)
    }

    /// A taken-over instance is restored without opening a LoadWindow (performance.cpp:2060-2078,2437).
    fn restore_without_window(&mut self, next: &mut Graph, runtime: u32, node: &Value, root: &Path, stats: &ReadStats) -> Result<(), String> {
        self.restore_impl(next, runtime, node, root, stats, false)
    }

    fn restore_impl(&mut self, next: &mut Graph, runtime: u32, node: &Value, root: &Path, stats: &ReadStats, window: bool) -> Result<(), String> {
        let h = next.node(runtime).map(|x| x.host.clone()).ok_or("map::at:  key not found")?;
        let key = text(node.member("key"))?;
        let snapshot = root.join("nodes").join(key).to_string_lossy().into_owned();
        let began = Instant::now();
        let loaded = if window {
            crate::local_socket::load_window(self, || super::pool::load(&h, &snapshot))
        } else {
            super::pool::load(&h, &snapshot)
        };
        ReadStats::time(&stats.restore, began); // performance.cpp:1785, 1878, 1893, 1912
        loaded.map_err(|f| f.message)?;
        check_host_ports(node, &h)?;
        if !check_note_ports(node, &h)? {
            return Err(bad("note port layout changed"));
        }
        Ok(())
    }

    /// read's restoreOrStandIn: a plugin that refuses its saved state, or whose state file is gone, does not refuse the
    /// Performance: it stands in its place silent, its state kept as saved (#331). Not for a damaged document (ports that
    /// differ). In place (`inplace`), the node keeps its ID; else the stand-in is a new node. True where it stood in, so
    /// the caller forgets where its instance came from.
    // shortcut: no budget (a memory refusal) or workers (one dying meanwhile) yet; and the notice is not kept, as the Rust
    // Session has no session.status yet.
    #[allow(clippy::too_many_arguments)]
    fn restore_or_stand_in(
        &mut self,
        next: &mut Graph,
        runtime: &mut u32,
        node: &Value,
        root: &Path,
        refs: &BTreeSet<u32>,
        inplace: bool,
        window: bool,
        restoring: impl FnOnce(&mut Session, &mut Graph, u32) -> Result<(), String>,
        stats: &ReadStats,
    ) -> Result<bool, String> {
        let failed = oscairn_engine_core::worker_failures();
        let Err(e) = restoring(self, next, *runtime) else { return Ok(false) };
        // Not when a worker died meanwhile: read_taking reads again for that.
        if !state_refusal(&e) || oscairn_engine_core::worker_failures() != failed {
            return Err(e);
        }
        let host = Arc::new(stand_in(node, &root.join("nodes").join(text(node.member("key"))?), refs, &e, true)?);
        if inplace {
            next.set_host(*runtime, host)?;
        } else {
            next.remove(*runtime);
            *runtime = next.add_host(host)?;
        }
        if window {
            self.restore(next, *runtime, node, root, stats)?;
        } else {
            self.restore_without_window(next, *runtime, node, root, stats)?;
        }
        Ok(true)
    }

    /// read's restoreTaken: a taken-over instance given the node's state; one whose state does not load, or whose own
    /// state (playing) cannot be saved, is let go for a fresh one.
    #[allow(clippy::too_many_arguments)]
    fn restore_taken(
        &mut self,
        next: &mut Graph,
        runtime: u32,
        node: &Value,
        root: &Path,
        free: &[Free],
        f: usize,
        source: &str,
        origins: &mut BTreeMap<u32, Loaded>,
        taken: &mut Vec<u32>,
        saved: &mut Vec<Saved>,
        stats: &ReadStats,
    ) -> Result<(), String> {
        let h = next.node(runtime).map(|x| x.host.clone()).ok_or("map::at:  key not found")?;
        let key = text(node.member("key"))?;
        let entry = free.get(f).ok_or("no free instance")?;
        // Its state already this node's, byte for byte: reset instead of loading it again.
        if entry.loaded.source == source {
            if let Ok(now) = TemporaryDirectory::new() {
                let at = now.path.join("now");
                let began = Instant::now();
                let saved_now = super::pool::save(&h, &at.to_string_lossy());
                ReadStats::time(&stats.save, began);
                let reset = saved_now.is_ok()
                    && same_tree(&at, &root.join("nodes").join(key))
                    && {
                        let began = Instant::now();
                        let reset = h.reset();
                        ReadStats::time(&stats.reset, began);
                        reset
                    };
                if reset && check_host_ports(node, &h).is_ok() {
                    stats.add_kept();
                    return Ok(());
                }
            }
        }
        let mut savable = true;
        if entry.node != 0 {
            savable = false;
            if let (Some(host), Ok(folder)) = (self.graph.node(entry.node).map(|x| x.host.clone()), TemporaryDirectory::new()) {
                let began = Instant::now();
                let saved_now = super::pool::save(&h, &folder.path.join("was").to_string_lossy());
                ReadStats::time(&stats.save, began);
                if saved_now.is_ok() {
                    saved.push(Saved { node: entry.node, host, folder });
                    savable = true;
                }
            }
        }
        // Cleared first, as a fresh instance starts, which a state load alone need not do.
        if savable {
            let began = Instant::now();
            let _ = h.reset();
            ReadStats::time(&stats.reset, began);
            if self.restore_without_window(next, runtime, node, root, stats).is_ok() {
                return Ok(());
            }
        }
        let (path, id) = h.descriptor(|d| (d.path.to_string_lossy().into_owned(), d.id.to_string_lossy().into_owned()));
        let began = Instant::now();
        stats.add_loaded();
        let reloaded = next.reload(runtime, &path, &id);
        ReadStats::time(&stats.load, began);
        reloaded?;
        stats.reload_taken();
        origins.insert(runtime, Loaded { build: self.build_digest(&path, false), source: source.to_owned() });
        if entry.node != 0 {
            taken.retain(|&n| n != entry.node);
        }
        self.restore_without_window(next, runtime, node, root, stats)
    }

    /// Session::open: a read Performance published in place of the open one, seamless (RFC 0021).
    fn open(&mut self, p: &mut Prepared) -> Result<(), String> {
        // A part's input wires hear what its input chooses (RFC 0012). shortcut: no MIDI inputs yet, so no devices resolve.
        for w in &mut p.wires {
            if w.owner != WireOwner::Part || w.kind != WireKind::Notes || w.from != GRAPH_INPUT {
                continue;
            }
            let Some(part) = p.parts.iter().find(|q| q.id == w.part) else { continue };
            let i = &self.input_for(part, &p.sections.assignments);
            if i.devices.is_empty() && i.max_notes == 0 && i.reserve == 0 && i.priority == 0 && i.pedals == 0 && i.functions == 0 {
                continue;
            }
            if w.zones.is_empty() {
                w.zones.push(Default::default());
            }
            let mask = super::super::parts::resolve_devices(&i.devices, &[]);
            for z in &mut w.zones {
                (z.sources, z.max_notes, z.part, z.reserve, z.priority, z.pedals, z.functions) =
                    (mask, i.max_notes, part.id, i.reserve, i.priority, i.pedals, i.functions);
            }
        }
        // This Performance's plugins and any still ringing out from the one before come along retiring.
        let mut leaving = self.outgoing();
        for n in &p.taken {
            leaving.remove(n);
        }
        let mut loaded = self.performance.loaded.clone();
        loaded.extend(p.origins.clone());
        p.next.carry_over(&self.graph, &leaving).map_err(|r| r.0.to_owned())?;
        // The read wires compiled into the replacement, as the Session's own are (compileWires on `next`).
        std::mem::swap(&mut self.graph, &mut p.next);
        std::mem::swap(&mut self.wires, &mut p.wires);
        std::mem::swap(&mut self.parts, &mut p.parts);
        let was = std::mem::replace(&mut self.performance.leaving, leaving.clone());
        let slots = (std::mem::take(&mut self.fader_slots), std::mem::take(&mut self.pan_slots), std::mem::take(&mut self.fresh_slots));
        let master = (self.master_level, self.master_pan);
        (self.master_level, self.master_pan) = p.master;
        // Its off plugins never sounded here: off and rung out (compileWires(..., disabled, disabled, ...)).
        let was_off = (
            std::mem::replace(&mut self.disabled, p.disabled.clone()),
            std::mem::replace(&mut self.rung_out, p.disabled.clone()),
            std::mem::replace(&mut self.off_modes, p.off_modes.clone()),
        );
        let compiled = self.compile(false).and_then(|()| {
            // without live gains, the master baked (compileWires on next); and the parts' harmonies with the read key
            let harmonies = self.harmonies(&self.parts, p.key);
            self.graph.set_harmonies(&harmonies).map_err(|r| r.0.to_owned())
        });
        (self.disabled, self.rung_out, self.off_modes) = was_off;
        (self.master_level, self.master_pan) = master;
        std::mem::swap(&mut self.graph, &mut p.next);
        std::mem::swap(&mut self.wires, &mut p.wires);
        std::mem::swap(&mut self.parts, &mut p.parts);
        self.performance.leaving = was;
        (self.fader_slots, self.pan_slots, self.fresh_slots) = slots;
        compiled?;
        // An instance kept as it is (issue 330): the notes it holds go on through its node here.
        for &(was, now) in &p.held {
            p.next.take_notes(&self.graph, was, now);
        }
        // An instance whose next sounds were prepared beside: its notes go on through the incoming node, and its outgoing
        // sounds ring out through the outgoing chain.
        let quiet = (self.rate * 3.0) as u64;
        for b in &mut p.beside {
            p.next.take_notes(&self.graph, b.was, b.now);
            let lost = p.next.ring_out(&self.graph, b.was, b.now).map_err(|r| r.0.to_owned())?;
            let named = || self.nodes.get(&b.was).cloned().unwrap_or_else(|| "a plugin".into());
            if lost != 0 && !self.graph.silent(b.was, quiet) {
                eprintln!(
                    "oscairn: the last Performance's notes ring out without part of their chain: {} also played into a plugin this Performance took over",
                    named()
                );
            }
            b.chokes = self.graph.ring_out_routes(b.was) != 0;
            if b.chokes {
                eprintln!(
                    "oscairn: the notes still ringing from two Performances ago faded out at this change: {} rings out one change's notes at a time",
                    named()
                );
            }
        }
        let mut observed = BTreeMap::new();
        for &id in p.names.keys() {
            if let Some(n) = p.next.node(id) {
                n.host.parameters(|ps| {
                    for q in ps {
                        observed.insert((id, q.id), n.host.parameter_value(q.id));
                    }
                });
            }
        }
        // The lanes' controls (RFC 0011).
        p.next.set_control_targets(super::super::controls::deliver(&p.next, &mut p.sections.macros, p.sections.mapping_scene));
        let beside = &mut p.beside;
        self.graph
            .publish_replacement(&mut p.next, || {
                // Their channels select the incoming sounds, queued for the plugin's next block.
                for b in beside.iter_mut() {
                    if b.chokes {
                        let _ = b.host.choke_retiring(); // before the selections: the sounds retiring now fade out
                    }
                    let s = b.selected;
                    let chosen = if s.iter().all(|&id| id == s[0]) {
                        b.host.select_sound(s[0], -1).map(|_| ())
                    } else {
                        (0..16i16).zip(s).try_for_each(|(ch, id)| b.host.select_sound(id, ch).map(|_| ()))
                    };
                    if let Err(e) = chosen {
                        eprintln!("oscairn: incoming sounds not selected: {}", e.message);
                    }
                    b.fresh.clear();
                }
            })
            .map_err(|r| r.0.to_owned())?;
        self.publish(ChangeKind::Resync, 0, 0, 0.0, false);
        self.publish(ChangeKind::Graph, 0, 0, 0.0, false);
        self.nodes = std::mem::take(&mut p.names);
        self.off_modes = std::mem::take(&mut p.off_modes);
        self.rung_out.clone_from(&p.disabled);
        self.disabled = std::mem::take(&mut p.disabled);
        // The read scenes, controls, master, key, roles, assignments, unlinked and momentary controls and input settings
        // in place of the last Performance's (the controller input compiles its snapshot again at the new revision).
        let x = std::mem::take(&mut p.sections);
        self.scenes = Default::default(); // no transition or scene waiting
        (self.scenes.list, self.scenes.untouched, self.scenes.selected) = (x.scenes, x.untouched, x.selected);
        (self.scenes.next, self.scenes.mapping) = (x.next_scene, x.mapping_scene);
        self.controls.opened(x.macros, x.next_macro);
        (self.master_level, self.master_pan) = p.master;
        self.key = p.key;
        self.roles = std::mem::take(&mut p.roles);
        self.item_choices = std::mem::take(&mut p.item_choices);
        (self.pickers, self.choice_states, self.modes) = Default::default();
        self.physical = super::super::assignments::Physical { assignments: x.assignments, unlinked: x.unlinked, momentary: x.momentary };
        self.controller.set_unlinked(&self.physical.unlinked);
        self.controller.invalidate();
        self.set_poly_aftertouch(x.poly_aftertouch);
        self.set_input_controls(x.controls);
        self.observed = observed;
        self.parts = std::mem::take(&mut p.parts);
        self.wires = std::mem::take(&mut p.wires);
        self.performance.leaving = leaving;
        (self.next_part, self.next_wire, self.pads) = (p.next_part, p.next_wire, p.pads);
        self.held_pads = [super::super::HeldPad::default(); super::super::PADS];
        self.performance.edited.clear();
        self.pending.clear();
        self.command_count = 0;
        self.output_drops.clear();
        self.parameter_revisions.clear();
        self.value_revisions.clear();
        self.staged = false;
        // The Performance's tempo is the default; with keep-tempo (issue #471) a switch keeps the tempo now.
        if !self.performance.keep_tempo {
            self.shared.tempo.store(p.tempo, SeqCst);
        }
        self.set_clock_source(p.clock);
        self.shared.playing.store(false, SeqCst);
        self.revision += 1;
        let graph = &self.graph;
        loaded.retain(|n, _| graph.contains(*n));
        self.performance.loaded = loaded;
        // The outgoing sounds ring out, then go (retireSounds); those an earlier change left keep their routes, now the
        // incoming node's.
        for b in &p.beside {
            if b.chokes {
                for r in &mut self.performance.retiring {
                    if r.node == b.was {
                        if r.older {
                            r.node = 0;
                        } else {
                            (r.node, r.older) = (b.now, true);
                        }
                    }
                }
            }
        }
        for b in &mut p.beside {
            if !b.old.is_empty() || self.graph.ring_out_routes(b.now) != 0 {
                self.performance.retiring.push(Retiring { host: Arc::downgrade(&b.host), ids: std::mem::take(&mut b.old), node: b.now, older: false });
            }
        }
        // Its levels start at its own, as in a new Session: every slot given afresh, the master's too.
        self.fader_slots.clear();
        self.pan_slots.clear();
        self.fresh_slots.extend(super::super::MASTER_SLOTS.map(|s| s as u8));
        // Its parts' faders as live gains: the wires built again aside to work out which faders scale each.
        let read = self.wires.clone();
        let kept_next = self.next_wire;
        let rebuilt = (|| -> Result<(), String> {
            self.build_parts()?;
            let mut read = read;
            for w in &mut read {
                let built = self.wires.iter().find(|b| {
                    w.owner == WireOwner::Part
                        && b.owner == WireOwner::Part
                        && (w.part, w.kind, w.from, w.to, w.from_port, w.to_port, w.send, w.split, w.lane, w.fader)
                            == (b.part, b.kind, b.from, b.to, b.from_port, b.to_port, b.send, b.split, b.lane, b.fader)
                });
                if let Some(b) = built {
                    (w.faders, w.fixed, w.unsent, w.fixed_mute, w.live) = (b.faders.clone(), b.fixed, b.unsent, b.fixed_mute, b.live);
                }
            }
            self.wires = read;
            self.next_wire = kept_next;
            self.sync_wires()?;
            self.graph.commit(false).map_err(|r| r.0.to_owned())?;
            self.staged = false;
            Ok(())
        })();
        if rebuilt.is_err() {
            // As the C++'s, which goes on with the read wires as compiled into the replacement.
            self.staged = false;
        }
        self.performance.info = std::mem::take(&mut p.info);
        self.performance.lock = std::mem::take(&mut p.lock);
        self.clear_history(); // undo does not reach back into another Performance
        self.note_bases();
        let arriving = self.controls.list.clone();
        self.settle_lanes(&arriving);
        self.performance.notices = std::mem::take(&mut p.notices); // this Performance's notices in place of the last one's
        // engine.timing: the change's first blocks count as startup, the callback's and each worker's.
        self.warm_up_timing();
        Ok(())
    }

    /// Session::retireSounds: the outgoing sounds of instances taken over with sounds beside go once the plugin lets them;
    /// then their ring-out routes go, once no unselected sound sounds.
    fn retire_sounds(&mut self) {
        if self.staged {
            return; // committing would publish edits not committed yet
        }
        let mut dropped = false;
        let mut retiring = std::mem::take(&mut self.performance.retiring);
        retiring.retain_mut(|r| {
            let Some(host) = r.host.upgrade() else { return false };
            r.ids.retain(|&id| !host.discard_sound(id, false).unwrap_or(false));
            let listed = host.sound_contexts();
            if !r.ids.is_empty() {
                r.ids.retain(|id| listed.iter().any(|c| c.id == *id));
            }
            if !r.ids.is_empty() || listed.iter().any(|c| c.selected_channels == 0 && !c.idle && (!r.older || c.id == 0)) {
                return true;
            }
            if self.graph.node(r.node).is_some_and(|n| Arc::ptr_eq(&n.host, &host)) && self.graph.ring_out_routes(r.node) != 0 {
                self.graph.drop_ring_out(r.node, r.older);
                dropped = true;
            }
            false
        });
        self.performance.retiring = retiring;
        if dropped {
            let _ = self.graph.commit(false);
        }
    }

    /// Session::keepWarm: a node of the last Performance rung out, kept loaded out of the graph for a later change to take
    /// over (RFC 0021) when a Performance opened it; else removed.
    fn keep_warm(&mut self, n: u32) {
        if self.audition.is_some() {
            self.graph.remove(n);
            return;
        }
        let Some(loaded) = self.performance.loaded.get(&n).cloned() else {
            self.graph.remove(n);
            return;
        };
        if self.graph.node(n).is_none_or(|x| x.host.effect_resources().is_some()) {
            self.graph.remove(n);
            return;
        }
        if let Some(host) = self.graph.release(n) {
            self.performance.warm.push(Free { node: 0, host: Some(host), loaded, keep: false, idle: Instant::now() });
        }
        if self.performance.warm.len() > WARM_LIMIT {
            self.performance.warm.remove(0); // letGo: the oldest, in this process, at once
        }
    }

    /// The Performance's part of Session::service: instances kept warm serviced once a second (tendResidents), what rang
    /// out of the last Performance gone (ringOut), and outgoing sounds retired (retireSounds).
    pub(in crate::session) fn tend_performance(&mut self) {
        let now = Instant::now();
        if !self.performance.warm.is_empty() && self.performance.tended.is_none_or(|t| now >= t + Duration::from_secs(1)) {
            self.performance.tended = Some(now);
            for w in &self.performance.warm {
                if let Some(h) = &w.host {
                    h.service();
                }
            }
        }
        self.ring_out();
        self.retire_sounds();
    }

    /// parts.cpp's Session::ringOut: an off plugin stops sounding once it has rung out (no note sounding through it, and
    /// asleep or silent three seconds; 30 s after it was switched off with no note held; or two minutes after); the
    /// last Performance's nodes go the same way, kept warm when silent, and all at once on a panic (all_notes_off). One
    /// cut short while it still sounds is removed, not kept warm.
    // shortcut: no fades or evictions yet.
    fn ring_out(&mut self) {
        // A panic is taken now, staged edits or not: kept for a later tick, it ended the tail of a change made since.
        let panic = self.shared.end_ringing.swap(false, Acquire);
        if self.staged {
            return;
        }
        let (quiet, limit, held) = ((self.rate * 3.0) as u64, (self.rate * 30.0) as u64, (self.rate * 120.0) as u64);
        let rung: Vec<u32> = self.disabled.iter().copied().filter(|n| !self.rung_out.contains(n) && self.graph.idle(*n, quiet, limit, held)).collect();
        self.rung_out.extend(&rung);
        let gone: Vec<u32> = self.performance.leaving.iter().copied().filter(|&n| panic || self.graph.idle(n, quiet, limit, held)).collect();
        if gone.is_empty() && rung.is_empty() {
            // A played change's ramp over: its plan again, without the routes it faded out.
            if !self.graph.settled() {
                let _ = self.graph.commit(false);
            }
            return;
        }
        let mut limited = false;
        for n in gone {
            limited |= !panic && !self.graph.silent(n, (self.rate / 10.0) as u64);
            if self.graph.silent(n, quiet) {
                self.keep_warm(n);
            } else {
                self.graph.remove(n);
            }
            self.performance.leaving.remove(&n);
        }
        if limited {
            eprintln!("oscairn: the last Performance's sound still going at ring-out's limit was let go: 30 seconds after the change with no note held, or 2 minutes with one");
        }
        if self.compile_wires().is_ok() {
            let _ = self.graph.commit(false);
        }
        self.revision += 1;
        self.publish(ChangeKind::Graph, 0, 0, 0.0, false);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const EMPTY: &str = r#"{"format":"oscairn.performance","version":14,"info":{"id":"0123456789abcdef","name":"e","description":"","tags":[],"color":"","revision":"","parent":"","hash":"","origin":null},"libraries":[],"dependencies":{"items":[]},"transport":{"tempo":120,"clockSource":"internal"},"audioInputs":[],"audioOutputs":[{"id":0,"channels":2,"flags":0}],"nodes":[],"wires":[],"parts":[],"mappings":[],"pads":{"bank":0,"banks":[[],[],[],[],[],[],[],[]]},"key":{"root":0,"scale":[0,2,4,5,7,9,11]},"master":{"level":1,"pan":0},"scenes":[],"sceneUntouched":[],"scene":0,"controls":[],"assignments":[],"lock":{"plugins":[]}}"#;

    fn pads() -> String {
        let pad = r#"{"note":36,"channel":-1,"velocity":0,"pressure":"none"}"#;
        let bank = format!("[{}]", vec![pad; 16].join(","));
        format!(r#"{{"bank":0,"banks":[{}]}}"#, vec![bank; 8].join(","))
    }

    // resolvePlugin's "the folder read only when needed": a node whose saved build loads never reads the bundled folder,
    // which opens every plugin in it to read its IDs (on the FANTOM, most of a Performance switch's time).
    #[test]
    fn a_saved_build_that_loads_reads_no_bundled_folder() -> Result<(), String> {
        let Some(synth) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let folder = Path::new(&synth).parent().ok_or("no folder")?.to_path_buf();
        session.set_bundled_plugins(vec![folder]);
        let a = session.add("synth", &synth, "")?;
        let part = session.add_part("Keys", crate::session::PartInput::default(), None)?;
        session.insert_into_part(part, 0, a, Default::default())?;
        session.commit()?;
        let saved = TemporaryDirectory::new()?;
        let at = saved.path.join("p").to_string_lossy().into_owned();
        session.save_performance(&at)?;
        let before = crate::session::hosts::BUNDLED_READS.with(std::cell::Cell::get);
        session.load_performance(&at, true)?;
        assert!(session.nodes.values().any(|n| n == "synth"), "the synth opened");
        assert_eq!(crate::session::hosts::BUNDLED_READS.with(std::cell::Cell::get), before, "the bundled folder was read for a saved build that loads");
        Ok(())
    }

    // unfed (performance.cpp): a node kept as it is loses its place when a node that is not kept, and sounds, plays into
    // it (its tail would go on without what feeds it); a silent feeder takes nothing. No transcript reaches it: a node
    // sounds and is not kept only when its plugin's own editor changed it.
    #[test]
    fn unfed_drops_kept_nodes_a_sounding_one_feeds() -> Result<(), String> {
        // ctest's control-rust passes the fixtures; a bare cargo test has none to load.
        let env = |name: &str| std::env::var(name).ok().filter(|p| !p.is_empty());
        let (Some(synth), Some(effect)) = (env("OSCAIRN_TEST_PLUGIN"), env("OSCAIRN_TEST_EFFECT")) else {
            eprintln!("OSCAIRN_TEST_PLUGIN or OSCAIRN_TEST_EFFECT not set: skipped");
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let mut audio = session.take_audio().ok_or("no audio half")?;
        let (mut left, mut right) = (vec![0f32; 256], vec![0f32; 256]);
        let mut render = |session: &mut Session, blocks: u32| -> Result<(), String> {
            for _ in 0..blocks {
                session.service()?;
                audio.process(&[left.as_mut_ptr(), right.as_mut_ptr()], 256);
            }
            Ok(())
        };
        let a = session.add("synth", &synth, "")?;
        let b = session.add("echo", &effect, "")?;
        let part = session.add_part("Keys", crate::session::PartInput::default(), None)?;
        session.insert_into_part(part, 0, a, Default::default())?;
        session.insert_into_part(part, 1, b, Default::default())?;
        session.commit()?;
        session.note(true, 60, 0.8, 0)?;
        render(&mut session, 8)?;
        assert_eq!(session.unfed(BTreeSet::from([b])), BTreeSet::new(), "the sounding synth not kept feeds the delay");
        assert_eq!(session.unfed(BTreeSet::from([a, b])), BTreeSet::from([a, b]), "kept together, the chain stays whole");
        session.note(false, 60, 0.0, 0)?;
        render(&mut session, 48000 * 4 / 256)?;
        assert_eq!(session.unfed(BTreeSet::from([b])), BTreeSet::from([b]), "a silent feeder takes nothing");
        Ok(())
    }

    // open's inputFor: a part's input wire hears what its input chooses with the controllers a Sound's own assignment
    // replaces turned off. No transcript reaches it: the replay's controllers have no functions, and graph.get does not
    // show a zone's classes.
    #[test]
    fn a_sound_s_assignment_turns_its_controller_off_at_open() -> Result<(), String> {
        let Some(synth) = std::env::var("OSCAIRN_TEST_PLUGIN").ok().filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_PLUGIN not set: skipped");
            return Ok(());
        };
        let folder = TemporaryDirectory::new()?;
        let mut session = Session::new(48000.0, 256)?;
        let wheels = super::super::super::ControlGroup {
            kind: "wheels".into(),
            count: 2,
            functions: vec!["pitchBend".into(), "modulation".into()],
            ..Default::default()
        };
        session.set_controllers(vec![wheels], Vec::new())?;
        let a = session.add("synth", &synth, "")?;
        let part = session.add_part("Keys", crate::session::PartInput::default(), None)?;
        session.insert_into_part(part, 0, a, Default::default())?;
        let control = session.add_macro("Tone", part)?;
        session.commit()?;
        let target = super::super::super::Assignment { kind: AssignmentKind::Control, id: control, ..Default::default() };
        session.assign("wheel:1", target, part, false)?;
        session.commit()?;
        let saved = folder.path.join("p").to_string_lossy().into_owned();
        session.save_performance(&saved)?;
        session.load_performance(&saved, true)?;
        let input = session.wires().iter().find(|w| w.owner == WireOwner::Part && w.kind == WireKind::Notes && w.from == GRAPH_INPUT).ok_or("no input wire")?;
        // Pitch bend's two bits (the first class) at 1: receive none.
        assert_eq!(input.zones.iter().map(|z| z.functions & 3).collect::<Vec<_>>(), vec![1], "{:?}", input.zones);
        Ok(())
    }

    // A Performance file is input from outside: whatever it holds, a load answers with an error or opens it, never panics.
    #[test]
    fn hostile_documents_are_refused_without_panic() {
        let folder = TemporaryDirectory::new().unwrap();
        let empty = EMPTY.replace(r#"{"bank":0,"banks":[[],[],[],[],[],[],[],[]]}"#, &pads());
        let mut session = Session::new(48000.0, 256).unwrap();
        let file = folder.path.join("performance.json");
        std::fs::write(&file, &empty).unwrap();
        session.load_performance(&folder.path.to_string_lossy(), false).unwrap();
        let bytes = empty.as_bytes();
        let (mut refused, mut seed) = (0, 0x2545_f491_4f6c_dd1du64);
        for cut in 0..bytes.len() {
            std::fs::write(&file, &bytes[..cut]).unwrap();
            refused += usize::from(session.load_performance(&folder.path.to_string_lossy(), false).is_err());
        }
        assert_eq!(refused, bytes.len(), "every truncated document is refused");
        for _ in 0..2000 {
            let mut b = bytes.to_vec();
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let at = (seed % b.len() as u64) as usize;
            b[at] = (seed >> 32) as u8;
            std::fs::write(&file, &b).unwrap();
            let _ = session.load_performance(&folder.path.to_string_lossy(), false);
        }
        // The sections read: a master and a key open, and are the Session's.
        std::fs::write(
            &file,
            empty.replace(r#""master":{"level":1"#, r#""master":{"level":0.5"#).replace(r#""root":0,"scale":[0,"#, r#""root":2,"scale":[0,"#),
        )
        .unwrap();
        session.load_performance(&folder.path.to_string_lossy(), false).unwrap();
        assert_eq!((session.master(), session.key().root), ((0.5, 0.0), 2));
        // A scene switching a plugin or a wire off, and a scene part's sends and lanes: opened and held, as the C++ does.
        let part = r#"{"id":1,"name":"P","input":{"kind":"notes","port":0,"zones":[],"devices":[],"maxNotes":0,"reserve":0,"priority":0,"receive":{}},"chain":[],"splits":[],"output":0,"level":1,"pan":0,"mute":false,"solo":false,"bus":0,"sends":[],"midiOut":{"devices":[],"channel":0},"key":null,"from":null}"#;
        let scene = |off: &str, off_wires: &str, parts: &str| {
            let s = format!(
                r#"[{{"id":1,"name":"A","scope":[],"glide":0,"curve":"linear","launch":"now","off":{off},"offWires":{off_wires},"parts":{parts},"wires":[],"values":[],"controls":[],"master":{{"level":1,"pan":0}}}}]"#
            );
            empty.replace(r#""parts":[]"#, &format!("\"parts\":[{part}]")).replace(r#""scenes":[]"#, &format!(r#""scenes":{s}"#))
        };
        let wire = r#"{"kind":"audio","part":0,"from":"input","to":"output","fromPort":0,"toPort":0,"send":0,"split":0,"lane":0,"fader":false}"#;
        let sends = r#"[{"part":1,"level":1,"pan":0,"mute":false,"solo":false,"sends":[{"bus":2,"level":0.5}],"lanes":[]}]"#;
        let lanes =
            r#"[{"part":1,"level":1,"pan":0,"mute":false,"solo":false,"sends":[],"lanes":[{"split":1,"lane":0,"level":1,"pan":0,"mute":false,"solo":false}]}]"#;
        std::fs::write(&file, scene("[]", "[]", "[]")).unwrap();
        session.load_performance(&folder.path.to_string_lossy(), false).unwrap();
        assert_eq!(session.scenes().len(), 1);
        // Every section the read reads that needs no plugin, filled, then cut short and damaged at random: refused or
        // opened, never a panic.
        let rich = scene("[]", "[]", r#"[{"part":1,"level":0.5,"pan":0.25,"mute":true,"solo":false,"sends":[],"lanes":[],"zones":[]}]"#)
            .replace(r#""scenes":[{"id":1,"#, r#""scenes":[{"id":2,"name":"B","scope":["mix"],"glide":5,"curve":"ease","launch":"bar","off":[],"offWires":[],"parts":[],"wires":[],"values":[],"controls":[{"control":1,"value":1}],"master":{"level":2,"pan":-1},"tempo":90,"tempoLength":-4,"tempoCurve":"s-curve"},{"id":1,"#)
            .replace(r#""scene":0"#, r#""scene":2"#)
            .replace(
                r#""controls":[],"assignments":[]"#,
                r#""controls":[{"id":1,"part":0,"name":"M","value":0.5,"targets":[{"kind":"partLevel","part":1,"start":0,"end":1,"curve":{"kind":"db","min":-40,"max":0},"relative":false,"base":0.5,"offIn":[2]},{"kind":"morph","from":1,"to":2,"start":0,"end":1,"curve":"linear","relative":false,"base":0,"offIn":[]},{"kind":"control","control":2,"start":0,"end":1,"curve":{"kind":"table","points":[0,1]},"relative":true,"base":0,"offIn":[]}]},{"id":2,"part":1,"name":"N","value":0,"targets":[]}],"assignments":[{"control":"knob:1","kind":"control","id":1,"part":0},{"control":"button:1","kind":"panic","id":0,"part":0},{"control":"fader:1","kind":"partMute","id":1,"part":0,"passes":true},{"control":"knob:2","kind":"control","id":2,"part":1}],"unlinked":["wheel:2"],"physicalControls":{"button:3":{"latch":false},"footswitch:1":{"latch":true}},"input":{"aftertouch":"channel","controls":false}"#,
            )
            .replace(r#""key":null"#, r#""key":{"root":11,"scale":[0,1]}"#);
        std::fs::write(&file, &rich).unwrap();
        session.load_performance(&folder.path.to_string_lossy(), false).unwrap();
        assert_eq!((session.scenes().len(), session.selected_scene(), session.macros().len(), session.assignments().len()), (2, 2, 2, 4));
        assert_eq!((session.unlinked().len(), session.momentary().len(), session.poly_aftertouch(), session.input_controls()), (1, 1, false, false));
        let bytes = rich.as_bytes();
        for cut in 0..bytes.len() {
            std::fs::write(&file, &bytes[..cut]).unwrap();
            assert!(session.load_performance(&folder.path.to_string_lossy(), false).is_err());
        }
        for _ in 0..4000 {
            let mut b = bytes.to_vec();
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let at = (seed % b.len() as u64) as usize;
            b[at] = (seed >> 32) as u8;
            std::fs::write(&file, &b).unwrap();
            let _ = session.load_performance(&folder.path.to_string_lossy(), false);
        }
        for (what, doc) in [
            ("off", scene(r#"["output"]"#, "[]", "[]")),
            ("offWires", scene("[]", &format!("[{wire}]"), "[]")),
            ("sends", scene("[]", "[]", sends)),
            ("lanes", scene("[]", "[]", lanes)),
        ] {
            std::fs::write(&file, doc).unwrap();
            let loaded = session.load_performance(&folder.path.to_string_lossy(), false);
            assert!(loaded.is_ok(), "{what}: {loaded:?}");
            let s = &session.scenes()[0];
            let held = match what {
                "off" => s.off.len(),
                "offWires" => s.off_wires.len(),
                "sends" => s.parts[0].sends.len(),
                _ => s.parts[0].lanes.len(),
            };
            assert_eq!(held, 1, "{what}");
        }
    }

    // read's reach: a split that the part's own chain does not reach is refused, not opened without it.
    #[test]
    fn load_refuses_a_split_outside_the_part_chain() {
        let folder = TemporaryDirectory::new().unwrap();
        let part = r#"{"id":1,"name":"P","input":{"kind":"notes","port":0,"zones":[],"devices":[],"maxNotes":0,"reserve":0,"priority":0,"receive":{}},"chain":[],"splits":[{"id":1,"kind":"copy","splitter":null,"joiner":null,"lanes":[{"chain":[],"zones":[],"level":1,"pan":0,"mute":false,"solo":false},{"chain":[],"zones":[],"level":1,"pan":0,"mute":false,"solo":false}]}],"output":0,"level":1,"pan":0,"mute":false,"solo":false,"bus":0,"sends":[],"midiOut":{"devices":[],"channel":0},"key":null,"from":null}"#;
        let doc = EMPTY
            .replace(r#"{"bank":0,"banks":[[],[],[],[],[],[],[],[]]}"#, &pads())
            .replace(r#""parts":[]"#, &format!("\"parts\":[{part}]"));
        std::fs::write(folder.path.join("performance.json"), doc).unwrap();
        let mut session = Session::new(48000.0, 256).unwrap();
        let err = session.load_performance(&folder.path.to_string_lossy(), false).unwrap_err();
        assert_eq!(err, "Performance: a split is not in the part's chain");
    }

    // admission.cpp:58-63,75-77,102-103: a two-plugin chain over the budget is refused before it opens.
    #[test]
    fn load_refuses_a_chain_over_the_cpu_budget() -> Result<(), String> {
        let Some(plugin) = std::env::var("OSCAIRN_TEST_MEMORY").ok().filter(|p| !p.is_empty()) else {
            eprintln!("OSCAIRN_TEST_MEMORY not set: skipped");
            return Ok(());
        };
        let folder = TemporaryDirectory::new()?;
        let measurements = folder.path.join("measurements.json");
        std::fs::write(
            &measurements,
            r#"{"version":5,"plugins":{"org.kick.test.effect@0.0.1":{"cpu":0.4,"rest":0.4,"voice":0,"voices":0,"memory":1000,"samples":10000}},"states":{}}"#,
        )
        .unwrap();
        let saved = folder.path.join("saved");
        let mut saver = Session::new(48000.0, 128)?;
        let first = saver.add("first", &plugin, "org.kick.test.effect")?;
        let second = saver.add("second", &plugin, "org.kick.test.effect")?;
        let part = saver.add_part("Two", PartInput::default(), None)?;
        saver.insert_into_part(part, 0, first, Default::default())?;
        saver.insert_into_part(part, 1, second, Default::default())?;
        saver.commit()?;
        saver.save_performance(&saved.to_string_lossy())?;
        drop(saver);
        let mut session = Session::new(48000.0, 128)?;
        session.set_measurements_path(measurements);
        session.set_budget(crate::session::Budget { cpu: 0.05, ..Default::default() })?;
        let error = session.load_performance(&saved.to_string_lossy(), false).unwrap_err();
        assert!(error.contains("costliest part"), "{error}");
        assert!(error.contains("80%"), "{error}");
        Ok(())
    }

    // engine.timing's last-open report (performance.cpp:1211-1232): a real read must not leave it at its default.
    #[test]
    fn engine_timing_reports_the_last_open() {
        let folder = TemporaryDirectory::new().unwrap();
        let empty = EMPTY.replace(r#"{"bank":0,"banks":[[],[],[],[],[],[],[],[]]}"#, &pads());
        std::fs::write(folder.path.join("performance.json"), empty).unwrap();
        let mut session = Session::new(48000.0, 256).unwrap();
        session.load_performance(&folder.path.to_string_lossy(), false).unwrap();
        let report = session.engine_timing(false);
        assert_eq!(report.open.name, "e");
        assert!(report.open.total >= report.open.read);
    }

    // performance.cpp:1589,2201: loaded counts plugin loads, not nodes taken over from warm.
    #[test]
    fn last_open_loaded_excludes_a_warm_takeover() -> Result<(), String> {
        let Some(plugin) = std::env::var("OSCAIRN_TEST_MEMORY").ok().filter(|p| !p.is_empty()) else {
            return Ok(());
        };
        let folder = TemporaryDirectory::new().unwrap();
        let saved = folder.path.join("saved");
        let mut session = Session::new(48000.0, 256)?;
        session.add("memory", &plugin, "org.kick.test.memory")?;
        session.commit()?;
        session.save_performance(&saved.to_string_lossy())?;
        session.load_performance(&saved.to_string_lossy(), true)?;
        let loaded = session.node_id("memory").ok_or("no loaded node")?;
        session.nodes.remove(&loaded);
        session.keep_warm(loaded);
        session.load_performance(&saved.to_string_lossy(), false)?;
        let report = session.engine_timing(false);
        assert_eq!(report.open.reused, 1, "the read took over the warm instance");
        assert_eq!(report.open.loaded, 0, "a takeover loads no plugin");
        Ok(())
    }

    // session.cpp:675: a warm instance reports the time since it was kept warm, not zero.
    #[test]
    fn warm_instance_reports_idle_time() -> Result<(), String> {
        let Some(plugin) = std::env::var("OSCAIRN_TEST_MEMORY").ok().filter(|p| !p.is_empty()) else {
            return Ok(());
        };
        let mut session = Session::new(48000.0, 256)?;
        let node = session.add("memory", &plugin, "org.kick.test.memory")?;
        session.performance.loaded.insert(node, Loaded::default());
        session.keep_warm(node);
        std::thread::sleep(Duration::from_millis(20));
        let report = session.engine_timing(false);
        let warm = report.instances.iter().find(|instance| !instance.in_use).ok_or("no warm instance")?;
        assert!(warm.idle > 0.0);
        Ok(())
    }

    #[test]
    fn dependency_validation_runs_through_public_load_import_and_contents() {
        let folder = TemporaryDirectory::new().unwrap();
        let file = folder.path.join("performance.json");
        let empty = EMPTY.replace(r#"{"bank":0,"banks":[[],[],[],[],[],[],[],[]]}"#, &pads());
        let mismatch = empty.replace(
            r#""dependencies":{"items":[]}"#,
            r#""dependencies":{"items":[{"type":"org.example.model","id":"one","sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#,
        );
        let missing = empty.replace(r#","dependencies":{"items":[]}"#, "");
        for document in [mismatch, missing] {
            std::fs::write(&file, &document).unwrap();
            let mut loader = Session::new(48000.0, 256).unwrap();
            let error = loader.load_performance(&folder.path.to_string_lossy(), false).unwrap_err();
            assert!(error.contains("dependencies") || error.contains("nodes"), "{error}");
            let mut importer = Session::new(48000.0, 256).unwrap();
            let error = importer.import_performance(&folder.path.to_string_lossy(), &[], &[]).unwrap_err();
            assert!(error.contains("dependencies") || error.contains("nodes"), "{error}");
        }
        let entries = (0..4097)
            .map(|i| format!(r#"{{"type":"org.example.model","id":"{i}","sha256":"{}"}}"#, "0".repeat(64)))
            .collect::<Vec<_>>()
            .join(",");
        let cap = empty.replace(
            r#""dependencies":{"items":[]}"#,
            &format!(r#""dependencies":{{"items":[{entries}]}}"#),
        );
        std::fs::write(&file, cap).unwrap();
        let session = Session::new(48000.0, 256).unwrap();
        let error = session.performance_contents(&folder.path.to_string_lossy()).err().unwrap();
        assert!(error.contains("too many entries"), "{error}");
        let mut loader = Session::new(48000.0, 256).unwrap();
        let error = loader.load_performance(&folder.path.to_string_lossy(), false).unwrap_err();
        assert!(error.contains("too many entries"), "{error}");
        let mut importer = Session::new(48000.0, 256).unwrap();
        let error = importer.import_performance(&folder.path.to_string_lossy(), &[], &[]).unwrap_err();
        assert!(error.contains("too many entries"), "{error}");
    }
}

// SPDX-License-Identifier: AGPL-3.0-or-later
//! The control tree (RFC 0011; parts.cpp's controls, from curveOf to playMacro): a control (a macro, Assign knob or
//! Super Knob) is a value from 0 to 1 that drives its targets, each with its own range and curve; a target may be
//! another control, or a morph between two scenes. Several controls on one destination sum around its base (the
//! summing rule); a relative target on a parameter that takes CLAP modulation is modulation instead. A plugin's lane
//! may drive a control: the tree under it is flattened into the graph, so the lane's events reach every parameter, part
//! level, mute and send at their sample, and what a morph's two scenes hold differently.
//!
//! noteBases and settleLanes come with the Performance section that loads controls.

use super::morph::governed;
use super::parts::{check_name, check_room};
use super::scenes::{PartState, Scene, SceneCurve, MIX, MUTES, PARAMETERS};
use super::{Part, Session, MASTER_SLOTS, SPLIT_MARK};
use clap_sys::ext::params::{CLAP_PARAM_IS_MODULATABLE, CLAP_PARAM_IS_READONLY, CLAP_PARAM_IS_STEPPED};
use oscairn_engine_core::graph::{curve_shape, hears, ControlCurve, ControlTarget, ControlTargets, Graph, Host, GAIN_MUTE, GRAPH_INPUT, GRAPH_OUTPUT};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Weak;

/// MacroTarget::Kind, as the control protocol names them (kindName).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum TargetKind {
    #[default]
    Parameter,
    PartLevel,
    PartMute,
    Macro,
    Morph,
    SendLevel,
    /// The transport's tempo, its range TEMPO_RANGE (#471): only a control of the Performance's own.
    Tempo,
}
/// The BPM a tempo target's 0 and 1 are: every tempo the transport takes.
pub const TEMPO_RANGE: (f64, f64) = (1.0, 1000.0);
/// MacroTarget::Curve, in curveKinds' order.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Curve {
    #[default]
    Linear,
    Exponential,
    Logarithmic,
    SCurve,
    Db,
    Power,
    Table,
    /// The start below a half, the end from there on: a morph's stepped parameter (morph.rs), never in a document or a request.
    Step,
}
pub const CURVE_KINDS: [&str; 7] = ["linear", "exponential", "logarithmic", "s-curve", "db", "power", "table"];
/// MacroTarget::Delivery: how a parameter target reaches its parameter, worked out from the graph, not saved.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Delivery {
    #[default]
    Value,
    Modulation,
    LaneModulation,
    /// As its value, which a lane moves too: what it is now is the lane's, never a new base.
    LaneValue,
}

/// parts.h's MacroTarget.
#[derive(Clone, PartialEq, Debug)]
pub struct MacroTarget {
    pub kind: TargetKind,
    pub curve: Curve,
    pub node: u32,
    pub param: u32,
    pub part: u32,
    pub bus: u32,
    pub macro_id: u32,
    pub scene_from: u32,
    pub scene_to: u32,
    pub start: f64,
    pub end: f64,
    pub relative: bool,
    pub base: f64,
    pub off_in: Vec<u32>,
    pub low: f64,
    pub high: f64,
    pub exponent: f64,
    pub points: Vec<f64>,
    pub delivery: Delivery,
    /// Its parameter glides to each value on the audio thread (morph.rs).
    pub glide: bool,
}
impl Default for MacroTarget {
    fn default() -> Self {
        MacroTarget {
            kind: TargetKind::Parameter,
            curve: Curve::Linear,
            node: 0,
            param: 0,
            part: 0,
            bus: 0,
            macro_id: 0,
            scene_from: 0,
            scene_to: 0,
            start: 0.0,
            end: 1.0,
            relative: false,
            base: 0.0,
            off_in: Vec::new(),
            low: -96.0,
            high: 0.0,
            exponent: 2.0,
            points: Vec::new(),
            delivery: Delivery::Value,
            glide: false,
        }
    }
}

/// The summing rule's key for a destination (Session::Destination).
pub(super) type Destination = (TargetKind, u32, u32, u32, u32);

impl MacroTarget {
    /// curveOf: the graph's curve, so a lane through the controls follows the same curves.
    fn curve_of(&self, shift: f64) -> ControlCurve {
        ControlCurve {
            kind: self.curve as u8,
            start: self.start,
            end: self.end,
            shift,
            low: self.low,
            high: self.high,
            exponent: self.exponent,
            points: self.points.clone(),
        }
    }
    /// MacroTarget::shape: the curve, 0..1 to 0..1 (a table's to -1..1).
    pub fn shape(&self, value: f64) -> f64 {
        curve_shape(self.curve as u8, self.low, self.high, self.exponent, &self.points, value)
    }
    /// MacroTarget::point: its point in the range, start at 0 and end at 1.
    pub fn point(&self, value: f64) -> f64 {
        (self.end - self.start).mul_add(self.shape(value), self.start)
    }
    /// MacroTarget::validCurve.
    pub fn valid_curve(&self) -> bool {
        match self.curve {
            Curve::Db => self.low.is_finite() && self.high.is_finite() && self.low >= -144.0 && self.low < self.high && self.high <= 0.0,
            Curve::Power => self.exponent.is_finite() && (0.1..=10.0).contains(&self.exponent),
            Curve::Table => (2..=128).contains(&self.points.len()) && self.points.iter().all(|p| (-1.0..=1.0).contains(p)),
            _ => true,
        }
    }
    /// MacroTarget::offset: relative, its point less a half; absolute, how far its point is from the base.
    pub fn offset(&self, value: f64) -> f64 {
        self.point(value) - if self.relative { 0.5 } else { self.base }
    }
    /// MacroTarget::map: what a control value does here alone, as a fraction of the target's range.
    pub fn map(&self, value: f64) -> f64 {
        (self.base + self.offset(value)).clamp(0.0, 1.0)
    }
    pub fn sums(&self) -> bool {
        matches!(self.kind, TargetKind::Parameter | TargetKind::PartLevel | TargetKind::PartMute | TargetKind::SendLevel)
    }
    pub fn same_destination(&self, o: &MacroTarget) -> bool {
        self.sums() && o.kind == self.kind && o.node == self.node && o.param == self.param && o.part == self.part && o.bus == self.bus
    }
    fn destination(&self) -> Destination {
        (self.kind, self.node, self.param, self.part, self.bus)
    }
    fn off_in_scene(&self, scene: u32) -> bool {
        scene != 0 && self.off_in.contains(&scene)
    }
}
/// modulated: a relative parameter target sent as CLAP modulation, left out of the summing rule's stored value.
fn modulated(t: &MacroTarget) -> bool {
    matches!(t.delivery, Delivery::Modulation | Delivery::LaneModulation)
}

/// parts.h's Macro.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Macro {
    pub id: u32,
    pub name: String,
    pub value: f64,
    pub targets: Vec<MacroTarget>,
    pub part: u32,
    pub source_node: u32,
    pub source_lane: u32,
    /// The morph between a part's two versions (morph.rs), which makes its targets.
    pub morph: bool,
}

/// Control::LiveValues: each control's value, each part's level, mute and pan, and the master's level and pan.
pub type LiveValues = (Vec<(u32, f64)>, Vec<(u32, f64, bool, f64)>, f64, f64);

/// Session::Sum: the value is `fixed` plus (1 - `absolute`) times the base.
#[derive(Default)]
pub(super) struct Sum {
    fixed: f64,
    absolute: i32,
}
impl Sum {
    pub(super) fn at(&self, base: f64) -> f64 {
        self.fixed + f64::from(1 - self.absolute) * base
    }
    /// The base that gives `value`; with one absolute target the base does not count, and stays.
    pub(super) fn base_for(&self, value: f64, base: f64) -> f64 {
        if self.absolute == 1 {
            base
        } else {
            (value - self.fixed) / f64::from(1 - self.absolute)
        }
    }
}

/// Session::SentModulation: by plugin instance, so a new one starts unmodulated.
pub(super) struct SentModulation {
    host: Weak<Host>,
    param: u32,
    amount: f64,
}

/// The Session's controls: the list, the next ID, where the controls last left each destination, and the modulation
/// sent.
pub(super) struct Controls {
    pub(super) list: Vec<Macro>,
    pub(super) next: u32,
    pub(super) written: BTreeMap<Destination, f64>,
    modulation: Vec<SentModulation>,
}
impl Default for Controls {
    fn default() -> Self {
        Controls { list: Vec::new(), next: 1, written: BTreeMap::new(), modulation: Vec::new() }
    }
}
impl Controls {
    /// A Performance's controls in place of the last one's (open's swap of macros_): the modulation sent stays, as it is
    /// the plugins' (syncModulation takes back what no control sends any more).
    pub(super) fn opened(&mut self, list: Vec<Macro>, next: u32) {
        (self.list, self.next) = (list, next);
    }
}

pub(super) fn parameter_info(graph: &Graph, node: u32, param: u32) -> Option<oscairn_clap_host::Parameter> {
    graph.node(node)?.host.parameters(|ps| ps.iter().find(|p| p.id == param).cloned())
}

/// Session::contributions: every control's offset into t's destination, `macro_id` taken at `value`.
pub(super) fn contributions(macros: &[Macro], mapping_scene: u32, t: &MacroTarget, macro_id: u32, value: f64) -> Sum {
    sums(macros, mapping_scene, std::slice::from_ref(t), macro_id, value).remove(&t.destination()).unwrap_or_default()
}
/// The contributions to each target's destination, in one pass over the controls: a morph has many targets.
fn sums(macros: &[Macro], mapping_scene: u32, targets: &[MacroTarget], macro_id: u32, value: f64) -> BTreeMap<Destination, Sum> {
    let mut sums: BTreeMap<Destination, Sum> = targets.iter().filter(|t| t.sums()).map(|t| (t.destination(), Sum::default())).collect();
    if sums.is_empty() {
        return sums;
    }
    for m in macros {
        for o in m.targets.iter().filter(|o| o.sums() && !modulated(o) && !o.off_in_scene(mapping_scene)) {
            let Some(sum) = sums.get_mut(&o.destination()) else { continue };
            let v = if m.id == macro_id { value } else { m.value };
            sum.fixed += if o.relative { o.offset(v) } else { o.point(v) };
            sum.absolute += i32::from(!o.relative);
        }
    }
    sums
}
/// Session::setBase.
pub(super) fn set_base(macros: &mut [Macro], t: &MacroTarget, base: f64) {
    for o in macros.iter_mut().flat_map(|m| m.targets.iter_mut()).filter(|o| o.same_destination(t)) {
        o.base = base;
    }
}
/// Session::modulation: the sum of the relative targets' offsets modulating t's parameter, each at its control's value.
fn modulation(macros: &[Macro], mapping_scene: u32, t: &MacroTarget) -> f64 {
    let mut sum = 0.0;
    for m in macros {
        for o in m.targets.iter().filter(|o| modulated(o) && o.same_destination(t) && !o.off_in_scene(mapping_scene)) {
            sum += o.offset(m.value);
        }
    }
    sum
}

/// Session::LaneGains: what a lane can move in the audio thread by a live gain: each part level, mute and send (the gain,
/// as a ControlTarget's param) by destination, with its base (what it is now, less the controls' offsets); and, for morphs,
/// each part's pan (its left and right gains) and the master (none: not live; else whether its output is stereo).
#[derive(Default)]
pub(super) struct LaneGains {
    levels: BTreeMap<Destination, (u32, f64)>,
    pans: BTreeMap<u32, [u8; 2]>,
    master: Option<bool>,
}

/// The targets a lane reaches through morphs, and the scene values compared for them, at most: a hostile document's scenes hold
/// many, and each is worked out at every point of the lane. What is past them follows the knob.
const MORPH_TARGETS: usize = 1024;
const MORPH_COMPARES: usize = 1 << 20;

/// A morph between two scenes as a lane reaches it: what blend_scenes does with a control's value, as curves.
struct Morph<'a> {
    from: &'a Scene,
    to: &'a Scene,
    values: BTreeSet<(u32, u32)>, // the parameters it sets: its scenes have the last word on them
}
impl<'a> Morph<'a> {
    fn of(macros: &[Macro], scenes: &'a [Scene], t: &MacroTarget) -> Option<Self> {
        let find = |id: u32| scenes.iter().find(|s| s.id == id);
        let (from, to) = (find(t.scene_from)?, find(t.scene_to)?);
        let mut values: BTreeSet<_> = if to.scope & PARAMETERS != 0 { to.values.iter().map(|v| v.0).collect() } else { BTreeSet::new() };
        for at in governed(macros, &to.macros) {
            values.remove(&at);
        }
        Some(Morph { from, to, values })
    }
    /// The parts in both scenes: as the first has it, and the second.
    fn parts(&self) -> impl Iterator<Item = (&'a PartState, &'a PartState)> + '_ {
        self.to.parts.iter().filter_map(|b| Some((self.from.parts.iter().find(|a| a.part == b.part)?, b)))
    }
    /// The controls it moves, from one value to another: not those that morph, which are the hand moving it.
    fn controls(&self, macros: &'a [Macro]) -> impl Iterator<Item = (&'a Macro, f64, f64)> + '_ {
        let list: &[(u32, f64)] = if self.to.scope & PARAMETERS != 0 { &self.to.macros } else { &[] };
        list.iter().filter_map(move |&(id, b)| {
            let a = self.from.macros.iter().find(|x| x.0 == id)?.1;
            let m = macros.iter().find(|m| m.id == id)?;
            (a != b && m.targets.iter().all(|t| t.kind != TargetKind::Morph)).then_some((m, a, b))
        })
    }
    /// Whether the scenes set t's destination after their controls did.
    fn sets(&self, t: &MacroTarget) -> bool {
        let part = || self.to.parts.iter().find(|p| p.part == t.part);
        match t.kind {
            TargetKind::Parameter => self.values.contains(&(t.node, t.param)),
            TargetKind::PartLevel => self.to.scope & MIX != 0 && part().is_some(),
            TargetKind::SendLevel => self.to.scope & MIX != 0 && part().is_some_and(|p| p.sends.iter().any(|s| s.0 == t.bus)),
            TargetKind::PartMute => self.to.scope & MUTES != 0 && part().is_some(),
            TargetKind::Macro | TargetKind::Morph | TargetKind::Tempo => false,
        }
    }
    /// A value between the scenes' two.
    fn mix(&self, a: f64, b: f64) -> ControlCurve {
        let curve = if self.to.curve == SceneCurve::Ease { Curve::SCurve } else { Curve::Linear };
        MacroTarget { curve, start: a, end: b, ..MacroTarget::default() }.curve_of(0.0)
    }
    /// A level between the scenes' two: equal power's root is of a line between their powers.
    fn gain(&self, a: f64, b: f64) -> Vec<ControlCurve> {
        if self.to.curve != SceneCurve::EqualPower {
            return vec![self.mix(a, b)];
        }
        let root = MacroTarget { curve: Curve::Power, exponent: 0.5, ..MacroTarget::default() };
        vec![self.mix(a * a, b * b), root.curve_of(0.0)]
    }
    /// The master's gain on one side, its level and balance as one curve.
    fn master(&self, balance: impl Fn(f64) -> f64) -> ControlCurve {
        let at = |x: f64| {
            let level = self.gain(self.from.master_level, self.to.master_level).iter().fold(x, |x, c| c.point(x));
            level * balance(self.mix(self.from.master_pan, self.to.master_pan).point(x))
        };
        let points = (0..128).map(|i| at(f64::from(i) / 127.0)).collect();
        MacroTarget { curve: Curve::Table, points, ..MacroTarget::default() }.curve_of(0.0)
    }
}
/// A line from a to b, and a step: a at 0, b above it.
fn line(a: f64, b: f64) -> ControlCurve {
    MacroTarget { start: a, end: b, ..MacroTarget::default() }.curve_of(0.0)
}
fn above_zero(a: f64, b: f64) -> ControlCurve {
    // a dB curve is 0 at 0; one from 0 dB to 0 dB is 1 everywhere else
    MacroTarget { curve: Curve::Db, low: 0.0, high: 0.0, start: a, end: b, ..MacroTarget::default() }.curve_of(0.0)
}

/// The part levels (their bus 0) and sends under the controls lanes drive, by part and bus.
pub(super) fn lane_faders(macros: &[Macro], scenes: &[Scene]) -> BTreeSet<(u32, u32)> {
    let mut pending: Vec<u32> = macros.iter().filter(|m| m.source_node != 0).map(|m| m.id).collect();
    let (mut seen, mut morphs, mut out) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        for t in macros.iter().filter(|m| m.id == id).flat_map(|m| &m.targets) {
            match t.kind {
                TargetKind::Macro => pending.push(t.macro_id),
                TargetKind::PartLevel | TargetKind::PartMute => _ = out.insert((t.part, 0)),
                TargetKind::SendLevel => _ = out.insert((t.part, t.bus)),
                TargetKind::Morph if morphs.insert((t.scene_from, t.scene_to)) => {
                    let Some(m) = Morph::of(macros, scenes, t) else { continue };
                    pending.extend(m.controls(macros).map(|c| c.0.id));
                    for (a, b) in m.parts() {
                        if (m.to.scope & MIX != 0 && a.level != b.level) || (m.to.scope & (MIX | MUTES) != 0 && a.mute != b.mute) {
                            out.insert((b.part, 0));
                        }
                        let sends = b.sends.iter().filter(|s| m.to.scope & MIX != 0 && a.sends.iter().any(|x| x.0 == s.0 && x.1 != s.1));
                        out.extend(sends.map(|s| (b.part, s.0)));
                    }
                }
                TargetKind::Parameter | TargetKind::Morph | TargetKind::Tempo => {}
            }
        }
    }
    out
}

/// Session::flattenControls (RFC 0011's flattening): a lane's control reaches each parameter, and each part level, mute and
/// send of `gains`, under it through a path of curves, the destination's own last. A control target on the way maps as drive
/// moves it; at the destination, the summing rule with every other control where it is is folded into the last curve's shift.
/// A morph reaches everything its two scenes hold differently that plays live, by a curve from one's value to the other's.
struct Flattening<'a> {
    graph: &'a Graph,
    macros: &'a [Macro],
    mapping_scene: u32, // the scene whose assignments apply
    scenes: &'a [Scene],
    gains: &'a LaneGains,
    out: Vec<ControlTarget>,
    origin: f64,
    visits: usize,
    morphed: usize,
    compared: usize,
    heard: BTreeSet<u32>, // the nodes that lead to the lane's own
}
impl Flattening<'_> {
    fn add(&mut self, target: u32, param: u32, path: Vec<ControlCurve>, modulate: bool, morph: bool) {
        // A morph's parameter on what the lane's plugin hears would loop: it follows the knob.
        if morph && (self.morphed == MORPH_TARGETS || self.heard.contains(&target)) {
            return;
        }
        self.morphed += usize::from(morph);
        self.out.push(ControlTarget { target, param, path, origin: self.origin, modulate, yields: morph });
    }

    /// The targets of `m`, reached through `path`; `within`, the morph moving it.
    fn walk(&mut self, m: &Macro, path: &mut Vec<ControlCurve>, depth: u32, within: Option<&Morph>) {
        if depth > 64 {
            return; // the tree has no loops (set_macro_targets); a bound all the same
        }
        self.visits += 1;
        if self.visits > CONTROL_VISITS {
            return; // and one on its paths
        }
        let (graph, macros, scene) = (self.graph, self.macros, self.mapping_scene);
        let rests = sums(macros, scene, &m.targets, 0, 0.0);
        let rest = |t: &MacroTarget| rests.get(&t.destination()).map_or(0.0, |s| s.at(t.base));
        for t in &m.targets {
            if t.off_in_scene(scene) {
                continue;
            }
            if t.kind == TargetKind::Macro {
                let Some(next) = macros.iter().find(|x| x.id == t.macro_id) else { continue };
                path.push(t.curve_of(if t.relative { t.base - 0.5 } else { 0.0 }));
                self.walk(next, path, depth + 1, within);
                path.pop();
            } else if t.kind == TargetKind::Morph {
                if within.is_some() || self.compared >= MORPH_COMPARES || self.morphed == MORPH_TARGETS {
                    continue; // a scene applied moves no morph (morph_scenes); and the bounds
                }
                let Some(morph) = Morph::of(macros, self.scenes, t) else { continue };
                path.push(t.curve_of(if t.relative { t.base - 0.5 } else { 0.0 }));
                self.morph(&morph, path, depth);
                path.pop();
            } else if !modulated(t) && within.is_some_and(|w| w.sets(t)) {
                // the scenes' own value has the last word
            } else if t.kind == TargetKind::Parameter && graph.contains(t.node) {
                if parameter_info(graph, t.node, t.param).is_none() {
                    continue;
                }
                let mut full = path.clone();
                // A relative target on a modulatable parameter is CLAP modulation: its offset around the parameter's
                // own value, with every other relative target's there where it is. Else the summing rule's rest is
                // folded into the value.
                let modulates = modulated(t);
                if modulates {
                    full.push(t.curve_of(modulation(macros, scene, t) - t.offset(m.value) - 0.5));
                } else {
                    // What this target adds at its control's value now: a relative one its offset, an absolute one its point.
                    let own = if t.relative { t.offset(m.value) } else { t.point(m.value) };
                    let rest = rest(t) - own;
                    full.push(t.curve_of(rest - if t.relative { 0.5 } else { 0.0 }));
                }
                self.add(t.node, t.param, full, modulates, within.is_some() || m.morph);
            } else if let Some(&(gain, base)) = self.gains.levels.get(&t.destination()) {
                let own = if t.relative { t.offset(m.value) } else { t.point(m.value) };
                let rest = contributions(macros, scene, t, 0, 0.0).at(base) - own;
                let mut full = path.clone();
                full.push(t.curve_of(rest - if t.relative { 0.5 } else { 0.0 }));
                self.add(GRAPH_OUTPUT, gain, full, false, within.is_some());
            }
        }
    }

    /// blend_scenes under a lane: the scenes' controls first, then what the scenes themselves hold, which has the last word.
    /// What has no live gain or needs a plan (plugins and wires on or off, solos, zones, split lanes' and user wires'
    /// levels), the tempo and the mappings follow the knob.
    fn morph(&mut self, morph: &Morph, path: &mut Vec<ControlCurve>, depth: u32) {
        let (from, to) = (morph.from, morph.to);
        self.compared += to.values.len() + to.parts.len() + to.macros.len() + 1;
        for (m, a, b) in morph.controls(self.macros) {
            path.push(morph.mix(a, b));
            self.walk(m, path, depth + 1, Some(morph));
            path.pop();
        }
        let on = |curves: &[ControlCurve]| [path.as_slice(), curves].concat();
        let gains = self.gains;
        for (a, b) in morph.parts() {
            let gain = |kind, bus| gains.levels.get(&MacroTarget { kind, part: b.part, bus, ..MacroTarget::default() }.destination()).map(|g| g.0);
            if to.scope & MIX != 0 {
                // One muted on one side glides from or to silence.
                let (x, y) = (if a.mute { 0.0 } else { a.level }, if b.mute { 0.0 } else { b.level });
                let mut moves = vec![(gain(TargetKind::PartLevel, 0), x, y)];
                moves.extend(b.sends.iter().filter_map(|s| Some((gain(TargetKind::SendLevel, s.0), a.sends.iter().find(|x| x.0 == s.0)?.1, s.1))));
                for (gain, x, y) in moves {
                    // shortcut: a lane's level is at most 1 (gain_lanes.rs); one above follows the knob until lanes go past it.
                    if let Some(gain) = gain.filter(|_| x != y && x.max(y) <= 1.0) {
                        self.add(GRAPH_OUTPUT, gain, on(&morph.gain(x, y)), false, true);
                    }
                }
                if let Some(&[l, r]) = gains.pans.get(&b.part).filter(|_| a.pan != b.pan) {
                    self.add(GRAPH_OUTPUT, u32::from(l), on(&[morph.mix(1.0 - a.pan, 1.0 - b.pan)]), false, true); // held to 1 by the path
                    self.add(GRAPH_OUTPUT, u32::from(r), on(&[morph.mix(1.0 + a.pan, 1.0 + b.pan)]), false, true);
                }
            }
            if let Some(gain) = gain(TargetKind::PartMute, 0).filter(|_| to.scope & MUTES != 0 && a.mute != b.mute) {
                // Muted only at the muted scene's end.
                let ends = if a.mute { on(&[above_zero(1.0, 0.0)]) } else { on(&[line(1.0, 0.0), above_zero(1.0, 0.0)]) };
                self.add(GRAPH_OUTPUT, gain, ends, false, true);
            }
        }
        let moved = (from.master_level, from.master_pan) != (to.master_level, to.master_pan);
        if let Some(stereo) = gains.master.filter(|_| to.scope & MIX != 0 && moved && from.master_level.max(to.master_level) <= 1.0) {
            let sides = [morph.master(|pan| if stereo { (1.0 - pan).min(1.0) } else { 1.0 }), morph.master(|pan| (1.0 + pan).min(1.0))];
            for (slot, side) in MASTER_SLOTS.iter().zip(sides) {
                self.add(GRAPH_OUTPUT, *slot, on(&[side]), false, true);
            }
        }
        if to.scope & PARAMETERS == 0 {
            return;
        }
        let was: BTreeMap<(u32, u32), f64> = from.values.iter().copied().collect();
        for &(at, b) in &to.values {
            if self.morphed == MORPH_TARGETS {
                return;
            }
            let Some(a) = was.get(&at).copied().filter(|&a| a != b && morph.values.contains(&at)) else { continue };
            let Some(info) = parameter_info(self.graph, at.0, at.1).filter(|p| p.maximum > p.minimum) else { continue };
            let fraction = |v: f64| (v - info.minimum) / (info.maximum - info.minimum);
            let (a, b) = (fraction(a), fraction(b));
            let curves = if info.flags & CLAP_PARAM_IS_STEPPED != 0 {
                vec![line(1.0, -1.0), above_zero(b, a)] // the second scene's from halfway on
            } else {
                vec![morph.mix(a, b)]
            };
            self.add(at.0, at.1, on(&curves), false, true);
        }
    }
}
fn flatten_controls(graph: &Graph, macros: &[Macro], mapping_scene: u32, scenes: &[Scene], gains: &LaneGains) -> ControlTargets {
    let mut all = ControlTargets::new();
    let mapped = graph.mappings().into_iter().map(|m| (m.source, m.target));
    let edges: Vec<(u32, u32)> = graph.audio_routes().iter().map(|r| (r.from.0, r.to.0)).chain(graph.note_connections()).chain(mapped).collect();
    for source in macros.iter().filter(|m| m.source_node != 0 && graph.contains(m.source_node)) {
        let (mut heard, mut pending) = (BTreeSet::from([source.source_node]), vec![source.source_node]);
        while let Some(n) = pending.pop() {
            pending.extend(edges.iter().filter(|e| e.1 == n && e.0 != GRAPH_INPUT).map(|e| e.0).filter(|&from| heard.insert(from)));
        }
        let mut flat =
            Flattening { graph, macros, mapping_scene, scenes, gains, out: Vec::new(), origin: source.value, visits: 0, morphed: 0, compared: 0, heard };
        flat.walk(source, &mut Vec::new(), 0, None);
        if !flat.out.is_empty() {
            all.entry((source.source_node, source.source_lane)).or_default().extend(flat.out);
        }
    }
    all
}

/// Session::deliver: each target's delivery marked from the graph, and the controls flattened for it.
pub(super) fn deliver(graph: &Graph, macros: &mut [Macro], mapping_scene: u32, scenes: &[Scene], gains: &LaneGains) -> ControlTargets {
    let modulatable = |t: &MacroTarget| {
        t.relative
            && t.kind == TargetKind::Parameter
            && graph.contains(t.node)
            && parameter_info(graph, t.node, t.param).is_some_and(|p| p.flags & CLAP_PARAM_IS_MODULATABLE != 0)
    };
    for t in macros.iter_mut().flat_map(|m| m.targets.iter_mut()) {
        t.delivery = if modulatable(t) { Delivery::Modulation } else { Delivery::Value };
    }
    let flat = flatten_controls(graph, macros, mapping_scene, scenes, gains);
    let reached: BTreeSet<(u32, u32, bool)> = flat.values().flatten().map(|c| (c.target, c.param, c.modulate)).collect();
    for t in macros.iter_mut().flat_map(|m| m.targets.iter_mut()).filter(|t| t.kind == TargetKind::Parameter) {
        if reached.contains(&(t.node, t.param, modulated(t))) {
            t.delivery = if modulated(t) { Delivery::LaneModulation } else { Delivery::LaneValue };
        }
    }
    flat
}

/// What Session::drive reads and sets, as its closures did: the list of controls and where they last left each
/// destination; each destination's value now (none: it is gone, and left alone); and how a value or a parameter's whole
/// modulation is set. The Session is one; the controller input's copy of the controls will be another.
pub(super) trait Drive {
    fn controls(&mut self) -> (&mut Vec<Macro>, &mut BTreeMap<Destination, f64>, u32);
    fn current(&self, t: &MacroTarget) -> Option<f64>;
    fn apply(&mut self, t: &MacroTarget, v: f64) -> Result<(), String>;
    fn modulate(&mut self, _t: &MacroTarget, _amount: f64) {}
}

/// Session::controlVisits: the controls one drive, or one lane's flattening, visits at most. Their paths, not their
/// count, are the work, and a hostile document's controls may share many (#697).
pub(super) const CONTROL_VISITS: usize = 4096;

/// Session::controlPaths: the most controls one drive visits (each as often as paths reach it), counted up to
/// CONTROL_VISITS + 1. Edits and documents past CONTROL_VISITS are refused, so a drive or a lane's flattening never
/// stops short.
pub(super) fn control_paths(macros: &[Macro]) -> usize {
    fn count(macros: &[Macro], id: u32, paths: &mut BTreeMap<u32, usize>) -> usize {
        if let Some(&n) = paths.get(&id) {
            return n;
        }
        paths.insert(id, 0); // while being worked out: a loop adds none
        let mut n = 1;
        if let Some(m) = macros.iter().find(|m| m.id == id) {
            for t in m.targets.iter().filter(|t| t.kind == TargetKind::Macro) {
                n = (n + count(macros, t.macro_id, paths)).min(CONTROL_VISITS + 1);
            }
        }
        paths.insert(id, n);
        n
    }
    let mut paths = BTreeMap::new();
    macros.iter().map(|m| count(macros, m.id, &mut paths)).max().unwrap_or(0)
}

/// Session::drive: control `id` to `value` and the controls it targets, by the summing rule.
pub(super) fn drive(d: &mut dyn Drive, id: u32, value: f64) -> Result<(), String> {
    drive_visiting(d, id, value, &mut 0)
}

/// Each control a path reaches, as often as paths reach it. Edits and documents with more than CONTROL_VISITS paths
/// from a control are refused (control_paths), so the bound below is never reached; it stays as a guard.
fn drive_visiting(d: &mut dyn Drive, id: u32, value: f64, visits: &mut usize) -> Result<(), String> {
    *visits += 1;
    if *visits > CONTROL_VISITS {
        return Ok(());
    }
    let (macros, _, scene) = d.controls();
    let at = macros.iter().position(|m| m.id == id).ok_or("unknown control")?;
    let was = macros.get(at).map_or(0.0, |m| m.value);
    let value = value.clamp(0.0, 1.0);
    let targets = macros.get(at).map(|m| m.targets.clone()).unwrap_or_default(); // the list may change as children are driven
                                                                                 // Where each destination goes with this control at its new value: its base plus every control's offset, clamped.
                                                                                 // A destination something else has moved since the controls last set it takes that as its base, less the offsets.
    let after = sums(macros, scene, &targets, id, value);
    let mut before = None; // worked out only where something else moved a destination
    let mut to = vec![0.0; targets.len()];
    for (i, t) in targets.iter().enumerate() {
        let mut t = t.clone();
        if !t.sums() || modulated(&t) {
            continue;
        }
        let Some(now) = d.current(&t) else { continue };
        let (macros, written, _) = d.controls();
        if t.delivery != Delivery::LaneValue && written.get(&t.destination()).is_some_and(|w| (w - now).abs() > 1e-6) {
            let before = before.get_or_insert_with(|| sums(macros, scene, &targets, id, was));
            t.base = before.get(&t.destination()).map_or(t.base, |s| s.base_for(now, t.base));
            set_base(macros, &t, t.base);
        }
        if let Some(x) = to.get_mut(i) {
            *x = after.get(&t.destination()).map_or(0.0, |s| s.at(t.base)).clamp(0.0, 1.0);
        }
    }
    if let Some(m) = d.controls().0.iter_mut().find(|m| m.id == id) {
        m.value = value;
    }
    for (t, &v) in targets.iter().zip(&to) {
        if t.off_in_scene(scene) {
            continue;
        }
        if modulated(t) {
            // CLAP modulation, never the parameter's value
            if t.delivery == Delivery::Modulation {
                let amount = modulation(d.controls().0, scene, t);
                d.modulate(t, amount);
            }
            continue;
        }
        let v = if t.sums() { v } else { t.map(value) };
        if t.kind == TargetKind::Macro {
            drive_visiting(d, t.macro_id, v, visits)?;
        } else {
            d.apply(t, v)?;
        }
        if t.sums() {
            if let Some(now) = d.current(t) {
                d.controls().1.insert(t.destination(), now);
            }
        }
    }
    Ok(())
}

/// Drives controls directly on a `Graph` before it is published to the audio thread (`performance.load`,
/// `load_sound_into`, `performance.import`, #1029). Writes parameter targets straight through each node's `Host`
/// rather than deferring to `Session::pending`, so the settled values are in place before Block 0 runs and can
/// never clobber a sleeping lane plugin's initial resting value afterwards.
struct ImmediateDrive<'a> {
    graph: &'a Graph,
    macros: &'a mut Vec<Macro>,
    written: &'a mut BTreeMap<Destination, f64>,
    parts: &'a mut [Part],
    tempo: &'a mut f64,
    mapping_scene: u32,
    defer_nodes: &'a BTreeSet<u32>,
    deferred: Vec<(u32, u32, f64)>,
    faders: bool,
}
impl ImmediateDrive<'_> {
    fn current_of(graph: &Graph, macros: &[Macro], parts: &[Part], tempo: f64, t: &MacroTarget) -> Option<f64> {
        match t.kind {
            TargetKind::Parameter => {
                let node = graph.node(t.node)?;
                let info = parameter_info(graph, t.node, t.param)?;
                if info.maximum > info.minimum {
                    Some((node.host.parameter_value(t.param) - info.minimum) / (info.maximum - info.minimum))
                } else {
                    Some(0.0)
                }
            }
            TargetKind::PartLevel => Some(parts.iter().find(|p| p.id == t.part).map_or(1.0, |p| p.level.clamp(0.0, 1.0))),
            TargetKind::PartMute => Some(parts.iter().find(|p| p.id == t.part).map_or(0.0, |p| if p.mute { 1.0 } else { 0.0 })),
            TargetKind::SendLevel => {
                parts.iter().find(|p| p.id == t.part).and_then(|p| p.sends.iter().find(|s| s.bus == t.bus)).map(|s| s.level.clamp(0.0, 1.0))
            }
            TargetKind::Macro => Some(macros.iter().find(|m| m.id == t.macro_id).map_or(0.0, |m| m.value)),
            TargetKind::Morph => Some(0.0),
            TargetKind::Tempo => Some((tempo - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0)),
        }
    }
}
impl Drive for ImmediateDrive<'_> {
    fn controls(&mut self) -> (&mut Vec<Macro>, &mut BTreeMap<Destination, f64>, u32) {
        (self.macros, self.written, self.mapping_scene)
    }
    fn current(&self, t: &MacroTarget) -> Option<f64> {
        if t.kind == TargetKind::Parameter {
            if let Some(&(_, _, plain)) = self.deferred.iter().rev().find(|&&(n, p, _)| n == t.node && p == t.param) {
                let info = parameter_info(self.graph, t.node, t.param)?;
                return Some(if info.maximum > info.minimum { (plain - info.minimum) / (info.maximum - info.minimum) } else { 0.0 });
            }
        }
        Self::current_of(self.graph, self.macros, self.parts, *self.tempo, t)
    }
    fn apply(&mut self, t: &MacroTarget, v: f64) -> Result<(), String> {
        match t.kind {
            TargetKind::Parameter => {
                let Some(node) = self.graph.node(t.node) else { return Ok(()) };
                let Some(info) = parameter_info(self.graph, t.node, t.param) else { return Ok(()) };
                if info.flags & CLAP_PARAM_IS_READONLY != 0 {
                    return Ok(());
                }
                let plain = (info.minimum + (info.maximum - info.minimum) * v).clamp(info.minimum, info.maximum);
                let plain = if info.flags & CLAP_PARAM_IS_STEPPED != 0 { plain.round() } else { plain };
                if plain.is_finite() {
                    if self.defer_nodes.contains(&t.node) {
                        self.deferred.push((t.node, t.param, plain));
                    } else {
                        let _ = node.host.set_parameter(t.param, plain);
                    }
                }
            }
            TargetKind::PartLevel => {
                for p in self.parts.iter_mut().filter(|p| p.id == t.part) {
                    p.level = v;
                    self.faders = true;
                }
            }
            TargetKind::PartMute => {
                for p in self.parts.iter_mut().filter(|p| p.id == t.part) {
                    p.mute = v >= 0.5;
                    self.faders = true;
                }
            }
            TargetKind::SendLevel => {
                for p in self.parts.iter_mut().filter(|p| p.id == t.part) {
                    for send in p.sends.iter_mut().filter(|send| send.bus == t.bus) {
                        send.level = v;
                        self.faders = true;
                    }
                }
            }
            TargetKind::Tempo => {
                let (low, high) = TEMPO_RANGE;
                *self.tempo = (((high - low).mul_add(v, low)) * 100.0).round() / 100.0;
            }
            TargetKind::Morph | TargetKind::Macro => {}
        }
        Ok(())
    }
}

/// Unifies shared destinations' `base` and seeds `written` on a prepared `Graph` before `settle_lanes_immediate` (#1029).
pub(super) fn note_bases_on(
    graph: &Graph,
    macros: &mut [Macro],
    written: &mut BTreeMap<Destination, f64>,
    parts: &[Part],
    tempo: f64,
) {
    written.clear();
    let of = |morph: bool| macros.iter().filter(move |m| m.morph == morph).flat_map(|m| m.targets.iter().cloned());
    let targets: Vec<MacroTarget> = of(false).chain(of(true)).collect();
    for t in targets {
        if t.sums() && !written.contains_key(&t.destination()) {
            set_base(macros, &t, t.base);
            if let Some(now) = ImmediateDrive::current_of(graph, macros, parts, tempo, &t) {
                written.insert(t.destination(), now);
            }
        }
    }
}

/// Settles arriving lane-driven controls directly on `graph` before it is published/committed (#1029).
/// Nodes in `defer_nodes` (reused `p.beside` instances whose sound switches inside `on_publish`) are returned as
/// `(node, param, plain)` so the caller can apply them immediately after `select_sound()`.
#[allow(clippy::too_many_arguments)]
pub(super) fn settle_lanes_immediate(
    graph: &Graph,
    macros: &mut Vec<Macro>,
    written: &mut BTreeMap<Destination, f64>,
    parts: &mut [Part],
    tempo: &mut f64,
    mapping_scene: u32,
    arriving: &[Macro],
    defer_nodes: &BTreeSet<u32>,
) -> (bool, Vec<(u32, u32, f64)>) {
    let mut d = ImmediateDrive { graph, macros, written, parts, tempo, mapping_scene, defer_nodes, deferred: Vec::new(), faders: false };
    for m in arriving.iter().filter(|m| m.source_node != 0) {
        let Some(value) = d.macros.iter().find(|x| x.id == m.id).map(|x| x.value) else { continue };
        let _ = drive(&mut d, m.id, value);
    }
    (d.faders, d.deferred)
}

/// The Session driving its own controls (driveMacro's closures): part faders moved are noted for one rebuild.
struct SessionDrive<'a> {
    s: &'a mut Session,
    faders: bool,
}
impl Drive for SessionDrive<'_> {
    fn controls(&mut self) -> (&mut Vec<Macro>, &mut BTreeMap<Destination, f64>, u32) {
        (&mut self.s.controls.list, &mut self.s.controls.written, self.s.scenes.mapping)
    }
    fn current(&self, t: &MacroTarget) -> Option<f64> {
        let s = &*self.s;
        if t.kind == TargetKind::Parameter && !(s.graph.contains(t.node) && s.has_parameter(t.node, t.param)) {
            return None;
        }
        s.current_fraction(t).ok()
    }
    fn apply(&mut self, t: &MacroTarget, v: f64) -> Result<(), String> {
        let s = &mut *self.s;
        match t.kind {
            TargetKind::Parameter => {
                if s.graph.contains(t.node) && s.has_parameter(t.node, t.param) {
                    let info = s.find_parameter(t.node, t.param)?;
                    let plain = info.minimum + (info.maximum - info.minimum) * v;
                    if t.glide {
                        return s.glide_to(t.node, t.param, plain);
                    }
                    // a stepped one switches halfway, as a lane's does (run.rs), not where the host's truncation would
                    s.apply_parameter(t.node, t.param, if info.flags & CLAP_PARAM_IS_STEPPED != 0 { plain.round() } else { plain })?;
                }
            }
            TargetKind::PartLevel => {
                for p in s.parts.iter_mut().filter(|p| p.id == t.part) {
                    p.level = v;
                    self.faders = true;
                }
            }
            TargetKind::PartMute => {
                for p in s.parts.iter_mut().filter(|p| p.id == t.part) {
                    p.mute = v >= 0.5;
                    self.faders = true;
                }
            }
            TargetKind::SendLevel => {
                for p in s.parts.iter_mut().filter(|p| p.id == t.part) {
                    for send in p.sends.iter_mut().filter(|send| send.bus == t.bus) {
                        send.level = v;
                        self.faders = true;
                    }
                }
            }
            TargetKind::Morph => s.morph_scenes(t.scene_from, t.scene_to, v)?,
            TargetKind::Tempo => {
                let (low, high) = TEMPO_RANGE;
                s.set_tempo((((high - low).mul_add(v, low)) * 100.0).round() / 100.0)?; // hundredths of a BPM
            }
            TargetKind::Macro => {} // drive's own
        }
        Ok(())
    }
}

impl Session {
    pub fn macros(&self) -> &[Macro] {
        &self.controls.list
    }
    fn find_macro(&self, id: u32) -> Result<&Macro, String> {
        self.controls.list.iter().find(|m| m.id == id).ok_or_else(|| "unknown control".to_owned())
    }
    fn find_macro_mut(&mut self, id: u32) -> Result<&mut Macro, String> {
        self.controls.list.iter_mut().find(|m| m.id == id).ok_or_else(|| "unknown control".to_owned())
    }
    /// Session::nodesOf: a part's chains' and lanes' boxes, and its splits' Split and Join nodes.
    pub(super) fn nodes_of(&self, part: u32) -> Result<BTreeSet<u32>, String> {
        Ok(part_nodes(self.find_part(part)?))
    }

    /// Session::currentFraction: a target's present value as a fraction of its range.
    pub(super) fn current_fraction(&self, t: &MacroTarget) -> Result<f64, String> {
        Ok(match t.kind {
            TargetKind::Parameter => {
                let info = self.find_parameter(t.node, t.param)?;
                if info.maximum > info.minimum {
                    (self.parameter(t.node, t.param)? - info.minimum) / (info.maximum - info.minimum)
                } else {
                    0.0
                }
            }
            TargetKind::PartLevel => self.parts.iter().find(|p| p.id == t.part).map_or(1.0, |p| p.level.clamp(0.0, 1.0)),
            TargetKind::PartMute => self.parts.iter().find(|p| p.id == t.part).map_or(0.0, |p| if p.mute { 1.0 } else { 0.0 }),
            TargetKind::SendLevel => {
                let send = self
                    .parts
                    .iter()
                    .find(|p| p.id == t.part)
                    .and_then(|p| p.sends.iter().find(|s| s.bus == t.bus))
                    .ok_or_else(|| "no such send".to_owned())?;
                send.level.clamp(0.0, 1.0)
            }
            TargetKind::Macro => self.controls.list.iter().find(|m| m.id == t.macro_id).map_or(0.0, |m| m.value),
            TargetKind::Morph => 0.0,
            TargetKind::Tempo => (self.shared.tempo.load(SeqCst) - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0),
        })
    }

    /// Session::addMacro.
    pub fn add_macro(&mut self, name: &str, part: u32) -> Result<u32, String> {
        if part != 0 {
            self.find_part(part)?;
        }
        check_name("a control", name)?;
        check_room(0, self.controls.list.len() + 1)?;
        let id = self.controls.next;
        self.controls.list.push(Macro { id, name: name.to_owned(), part, ..Macro::default() });
        self.controls.next += 1;
        Ok(id)
    }

    /// Session::removeMacro.
    pub fn remove_macro(&mut self, id: u32) -> Result<(), String> {
        if self.find_macro(id)?.source_node != 0 {
            self.settle(id)?; // what its lane drove goes back where its knob puts it
        }
        self.release_morph(id);
        self.controls.list.retain(|m| m.id != id);
        for m in &mut self.controls.list {
            m.targets.retain(|t| !(t.kind == TargetKind::Macro && t.macro_id == id));
        }
        for s in &mut self.scenes.list {
            s.macros.retain(|v| v.0 != id);
        }
        super::parts::fit_groups(&mut self.parts, &self.controls.list);
        self.sync_modulation();
        Ok(())
    }

    /// Session::setMacroName.
    pub fn set_macro_name(&mut self, id: u32, name: &str) -> Result<(), String> {
        let control = self.find_macro_mut(id)?;
        check_name("a control", name)?;
        name.clone_into(&mut control.name);
        Ok(())
    }

    /// Session::setMacroTargets.
    pub fn set_macro_targets(&mut self, id: u32, requested: &[MacroTarget]) -> Result<(), String> {
        if self.find_macro(id)?.morph {
            return Err("a morph's targets are the parameters its part's two versions have apart".into());
        }
        let owner = self.find_macro(id)?.part;
        let inside = if owner != 0 { self.nodes_of(owner)? } else { BTreeSet::new() };
        let mut targets = requested.to_vec();
        if targets.len() > 256 {
            return Err("at most 256 targets per control".into());
        }
        for t in &mut targets {
            if !((-2.0..=3.0).contains(&t.start) && (-2.0..=3.0).contains(&t.end)) {
                return Err("a target's start and end are within -2..3".into());
            }
            if !t.valid_curve() {
                return Err(
                    "a dB curve runs from -144 to 0 dB, low below high; a power curve's exponent is 0.1 to 10; a table has 2 to 128 points within -1..1".into(),
                );
            }
            t.delivery = Delivery::Value;
            match t.kind {
                TargetKind::Parameter => {
                    let info =
                        (self.graph.contains(t.node) && self.has_parameter(t.node, t.param)).then(|| self.find_parameter(t.node, t.param).ok()).flatten();
                    let Some(info) = info.filter(|p| p.flags & CLAP_PARAM_IS_READONLY == 0) else { return Err("not a writable parameter".into()) };
                    if owner != 0 && !inside.contains(&t.node) {
                        return Err("a part's control targets only the part's plugins".into());
                    }
                    if t.relative && info.flags & CLAP_PARAM_IS_MODULATABLE != 0 {
                        t.delivery = Delivery::Modulation;
                    }
                }
                TargetKind::PartLevel | TargetKind::PartMute => {
                    if owner != 0 {
                        return Err("a part's control targets only the part's plugins, sends and controls".into());
                    }
                    self.find_part(t.part)?;
                }
                TargetKind::SendLevel => {
                    if owner != 0 && t.part != owner {
                        return Err("a part's control targets only the part's own sends".into());
                    }
                    let part = self.find_part(t.part)?;
                    if !part.sends.iter().any(|s| s.bus == t.bus) {
                        return Err("no such send".into());
                    }
                }
                TargetKind::Morph => {
                    if owner != 0 {
                        return Err("a part's control targets only the part's plugins, sends and controls".into());
                    }
                    if t.scene_from == t.scene_to {
                        return Err("a morph moves between two scenes".into());
                    }
                    self.find_scene(t.scene_from)?;
                    self.find_scene(t.scene_to)?;
                }
                TargetKind::Tempo => {
                    if owner != 0 {
                        return Err("a part's control targets only the part's plugins, sends and controls".into());
                    }
                    if t.relative {
                        return Err("a tempo target is absolute".into());
                    }
                }
                TargetKind::Macro => {
                    if owner != 0 && self.find_macro(t.macro_id)?.part != owner {
                        return Err("a part's control targets only the part's own controls".into());
                    }
                    self.find_macro(t.macro_id)?;
                    // No loops: the target must not lead back to this control.
                    let (mut pending, mut seen) = (vec![t.macro_id], Vec::new());
                    while let Some(m) = pending.pop() {
                        if m == id {
                            return Err("that would make the controls loop".into());
                        }
                        if seen.contains(&m) {
                            continue;
                        }
                        seen.push(m);
                        pending.extend(self.find_macro(m)?.targets.iter().filter(|n| n.kind == TargetKind::Macro).map(|n| n.macro_id));
                    }
                }
            }
            // A destination's base is shared: a destination some control already drives keeps its base (taken again
            // first if something else has moved it since), so editing a control's targets does not shift it; a new
            // one starts from its value now.
            if t.sums() {
                let other = self.controls.list.iter().flat_map(|m| &m.targets).find(|o| o.same_destination(t)).map(|o| (o.base, o.delivery));
                let now = self.current_fraction(t)?;
                let w = self.controls.written.get(&t.destination()).copied();
                t.base = match other {
                    None => now,
                    Some((base, by)) if by != Delivery::LaneValue && w.is_some_and(|w| (w - now).abs() > 1e-6) => {
                        contributions(&self.controls.list, self.scenes.mapping, t, 0, 0.0).base_for(now, base)
                    }
                    Some((base, _)) => base,
                };
                self.controls.written.insert(t.destination(), now);
            }
        }
        {
            let mut next = self.controls.list.clone();
            for m in next.iter_mut().filter(|m| m.id == id) {
                m.targets.clone_from(&targets);
            }
            if control_paths(&next) > CONTROL_VISITS {
                return Err("a control would reach other controls by more than 4096 paths".into());
            }
        }
        if self.find_macro(id)?.source_node != 0 || self.controls.list.iter().any(|m| m.source_node != 0) {
            let mut next = self.controls.list.clone();
            for m in next.iter_mut().filter(|m| m.id == id) {
                m.targets.clone_from(&targets);
            }
            self.check_control_loops(&next)?;
        }
        self.find_macro_mut(id)?.targets = targets;
        let sums: Vec<MacroTarget> = self.find_macro(id)?.targets.iter().filter(|t| t.sums()).cloned().collect();
        for t in &sums {
            set_base(&mut self.controls.list, t, t.base);
        }
        deliver(&self.graph, &mut self.controls.list, self.scenes.mapping, &self.scenes.list, &LaneGains::default());
        self.sync_modulation();
        Ok(())
    }

    /// Session::setMacroSource: a plugin's lane drives the control (node 0: none).
    pub fn set_macro_source(&mut self, id: u32, node: u32, lane: u32) -> Result<(), String> {
        let owner = self.find_macro(id)?.part;
        if node != 0 {
            if !self.graph.contains(node) || node == GRAPH_INPUT || node == GRAPH_OUTPUT {
                return Err("no such plugin to drive the control".into());
            }
            if owner != 0 && !self.nodes_of(owner)?.contains(&node) {
                return Err("a part's control is driven only by the part's plugins".into());
            }
        }
        let mut next = self.controls.list.clone();
        for m in next.iter_mut().filter(|m| m.id == id) {
            (m.source_node, m.source_lane) = (node, if node != 0 { lane } else { 0 });
        }
        self.check_control_loops(&next)?;
        let was = self.find_macro(id)?.source_node != 0;
        self.controls.list = next;
        if was {
            self.settle(id)?; // the lane no longer drives them
        }
        deliver(&self.graph, &mut self.controls.list, self.scenes.mapping, &self.scenes.list, &LaneGains::default());
        self.sync_modulation();
        self.staged = true;
        Ok(())
    }

    /// Session::noteBases: each destination's base as the controls hold it, and its value now as the last written.
    pub(super) fn note_bases(&mut self) {
        self.controls.written.clear();
        // A morph's targets last: their base is not saved, the others' is.
        let of = |morph: bool| self.controls.list.iter().filter(move |m| m.morph == morph).flat_map(|m| m.targets.iter().cloned());
        let targets: Vec<MacroTarget> = of(false).chain(of(true)).collect();
        for t in targets {
            if t.sums() && !self.controls.written.contains_key(&t.destination()) {
                set_base(&mut self.controls.list, &t, t.base);
                if let Ok(now) = self.current_fraction(&t) {
                    self.controls.written.insert(t.destination(), now);
                }
            }
        }
    }

    /// Session::settleLanes: saving never captures modulation (RFC 0011): a lane's absolute targets, saved wherever the
    /// lane had them, load where the controls' own values put them, and the lane drives them again; the controls'
    /// relative targets modulate again from their saved values. Writes straight through each target node's host before
    /// the subsequent `commit()`, so the audio thread's Block 0 lane values are never clobbered by `Session::pending` (#1029).
    pub(super) fn settle_lanes(&mut self, arriving: &[Macro]) {
        deliver(&self.graph, &mut self.controls.list, self.scenes.mapping, &self.scenes.list, &LaneGains::default());
        let mut tempo = self.shared.tempo.load(SeqCst);
        let before_tempo = tempo;
        let (faders, _) = settle_lanes_immediate(
            &self.graph,
            &mut self.controls.list,
            &mut self.controls.written,
            &mut self.parts,
            &mut tempo,
            self.scenes.mapping,
            arriving,
            &BTreeSet::new(),
        );
        if (tempo - before_tempo).abs() > 1e-9 {
            let _ = self.quietly(|s| s.set_tempo(tempo));
        }
        if faders {
            let _ = self.quietly(Session::build_parts);
        }
        self.sync_modulation();
    }

    /// Session::settle: a lane's absolute targets back where the control's own value puts them.
    pub(super) fn settle(&mut self, id: u32) -> Result<(), String> {
        let mut faders = false;
        let value = self.find_macro(id)?.value;
        self.drive_macro(id, value, &mut faders)?;
        if faders {
            self.build_parts()?;
        }
        Ok(())
    }

    /// Plugins switched off, with the plan that drops their lanes in (#918): what the lanes moved goes back where the
    /// controls put it. Absolute targets settle; a parameter a lane modulated, directly or through a control, gets the
    /// controls' amount again, as what the lane sent last is not in what sync_modulation remembers sending.
    pub(super) fn settle_stopped_lanes(&mut self, nodes: &BTreeSet<u32>) -> Result<(), String> {
        if nodes.is_empty() {
            return Ok(());
        }
        let driven: Vec<u32> = self.controls.list.iter().filter(|m| nodes.contains(&m.source_node)).map(|m| m.id).collect();
        for id in driven {
            let _ = self.quietly(|s| s.settle(id));
        }
        let mut reached: BTreeSet<(u32, u32)> = self.graph.mappings().iter().filter(|m| nodes.contains(&m.source)).map(|m| (m.target, m.param)).collect();
        for (_, targets) in self.graph.control_targets().iter().filter(|((source, _), _)| nodes.contains(source)) {
            reached.extend(targets.iter().filter(|t| t.target != GRAPH_OUTPUT && t.modulate).map(|t| (t.target, t.param)));
        }
        for (node, param) in reached {
            let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { continue };
            if parameter_info(&self.graph, node, param).is_none_or(|p| p.flags & CLAP_PARAM_IS_MODULATABLE == 0) {
                continue;
            }
            self.controls.modulation.retain(|x| !(x.param == param && x.host.upgrade().is_some_and(|h| std::sync::Arc::ptr_eq(&h, &host))));
            let _ = self.graph.queue_modulation(node, param, 0.0); // sync_modulation sends a control's own amount after it
        }
        if self.staged {
            self.graph.commit(false).map_err(|r| r.0.to_owned())?; // a fader a settled control moved
            self.staged = false;
        }
        Ok(())
    }

    /// Session::laneGains: what of the faders under the lanes' controls plays through a live gain. One that does not (a
    /// fader past the table's end or baked into another's gain) follows only the controls' knobs.
    fn lane_gains(&self) -> LaneGains {
        let mut out = LaneGains::default();
        out.pans.extend(self.pan_slots.iter().filter(|(&part, _)| self.live_pan(part)).map(|(&part, &slots)| (part, slots)));
        out.master = (!self.static_master).then(|| self.graph.output_ports().first().is_some_and(|p| p.channels == 2));
        for (part, bus) in lane_faders(&self.controls.list, &self.scenes.list) {
            let slot = if bus != 0 {
                self.send_slots.get(&(part, bus)).filter(|_| self.live_send(part, bus))
            } else {
                self.fader_slots.get(&part).filter(|_| self.live_fader(part))
            };
            let Some(&slot) = slot else { continue };
            let kinds: &[_] = if bus != 0 { &[(TargetKind::SendLevel, 0)] } else { &[(TargetKind::PartLevel, 0), (TargetKind::PartMute, GAIN_MUTE)] };
            for &(kind, flag) in kinds {
                let t = MacroTarget { kind, part, bus, ..MacroTarget::default() };
                let Ok(now) = self.current_fraction(&t) else { continue };
                let shared = self.controls.list.iter().flat_map(|m| &m.targets).find(|o| o.same_destination(&t)).map_or(now, |o| o.base);
                let moved = self.controls.written.get(&t.destination()).is_some_and(|w| (w - now).abs() > 1e-6);
                let base = if moved { contributions(&self.controls.list, self.scenes.mapping, &t, 0, 0.0).base_for(now, shared) } else { shared };
                out.levels.insert(t.destination(), (u32::from(slot) | flag, base));
            }
        }
        out
    }

    /// The wires compiled again when a lane starts or stops moving a fader: one at 0 has a route only while a lane may
    /// raise it (compile).
    pub(super) fn compile_lane_faders(&mut self) -> Result<(), String> {
        if lane_faders(&self.controls.list, &self.scenes.list) != self.lane_faders {
            self.compile_wires()?;
            self.staged = true;
        }
        Ok(())
    }

    /// Session::stageControls: the lanes' controls into the graph when they changed (at the next commit); true then.
    pub(super) fn stage_controls(&mut self) -> bool {
        let gains = self.lane_gains();
        let next = deliver(&self.graph, &mut self.controls.list, self.scenes.mapping, &self.scenes.list, &gains);
        if &next == self.graph.control_targets() {
            return false;
        }
        self.graph.set_control_targets(next);
        true
    }

    /// A scene edited: a lane morphing to or from it goes on with what it holds now, at the next block, or with the edits
    /// waiting to commit.
    pub(super) fn restage_morphs(&mut self) -> Result<(), String> {
        if self.staged || self.controls.list.iter().all(|m| m.source_node == 0) {
            return Ok(());
        }
        self.compile_lane_faders()?;
        if self.stage_controls() || self.staged {
            self.graph.commit(false).map_err(|r| r.0.to_owned())?;
            self.staged = false;
        }
        Ok(())
    }

    /// Session::syncModulation: each parameter's modulation from the controls sent where it changed, through the graph
    /// at the next block; a parameter no longer modulated gets 0.
    pub(super) fn sync_modulation(&mut self) {
        let mut want: BTreeMap<(u32, u32), f64> = BTreeMap::new(); // plain amounts
        for t in self.controls.list.iter().flat_map(|m| &m.targets) {
            if t.delivery == Delivery::Modulation && !want.contains_key(&(t.node, t.param)) && self.graph.planned(t.node) {
                if let Some(info) = parameter_info(&self.graph, t.node, t.param) {
                    want.insert((t.node, t.param), modulation(&self.controls.list, self.scenes.mapping, t) * (info.maximum - info.minimum));
                }
            }
        }
        // Anything not planned waits for its commit.
        let node_of: BTreeMap<*const Host, u32> =
            self.nodes.keys().filter(|&&id| self.graph.planned(id)).filter_map(|&id| Some((std::sync::Arc::as_ptr(&self.graph.node(id)?.host), id))).collect();
        // What was sent: kept, sent again, or taken back to 0; a plugin gone takes its modulation with it.
        let mut sent = std::mem::take(&mut self.controls.modulation);
        sent.retain(|s| {
            let node = s.host.upgrade().and_then(|h| node_of.get(&std::sync::Arc::as_ptr(&h)).copied());
            let Some(node) = node else { return false };
            if let Some(&w) = want.get(&(node, s.param)) {
                if (w - s.amount).abs() < 1e-12 {
                    want.remove(&(node, s.param));
                }
                return true;
            }
            !self.graph.queue_modulation(node, s.param, 0.0) // a full queue: tried again next time
        });
        for ((node, param), amount) in want {
            let Some(host) = self.graph.node(node).map(|n| n.host.clone()) else { continue };
            let at = sent.iter().position(|x| x.param == param && x.host.upgrade().is_some_and(|h| std::sync::Arc::ptr_eq(&h, &host)));
            if at.is_none() && amount == 0.0 {
                continue; // a plugin starts unmodulated
            }
            if !self.graph.queue_modulation(node, param, amount) {
                continue;
            }
            match at.and_then(|i| sent.get_mut(i)) {
                Some(x) => x.amount = amount,
                None => sent.push(SentModulation { host: std::sync::Arc::downgrade(&host), param, amount }),
            }
        }
        self.controls.modulation = sent;
    }

    /// Session::checkControlLoops: a lane's events go to its parameters in the same block, after it; one that reaches
    /// its own plugin, directly or through the graph's connections and other lanes, would loop. Not where that plugin hears
    /// the one the lane moves: those events arrive late (the planner's `delayed`).
    fn check_control_loops(&self, macros: &[Macro]) -> Result<(), String> {
        let mut edges: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        let audio: Vec<(u32, u32)> = self.graph.audio_routes().iter().map(|r| (r.from.0, r.to.0)).collect();
        let notes = self.graph.note_connections();
        let mut lanes: BTreeSet<(u32, u32)> = self.graph.mappings().iter().map(|m| (m.source, m.target)).collect();
        let flat = flatten_controls(&self.graph, macros, self.scenes.mapping, &self.scenes.list, &LaneGains::default()); // a gain's loop, or a morph's: the planner leaves it out
        for (lane, targets) in &flat {
            lanes.extend(targets.iter().filter(|t| !t.yields).map(|t| (lane.0, t.target)));
        }
        lanes.retain(|&(from, to)| !(self.graph.delays_lanes() && hears(&audio, &notes, from, to)));
        for (from, to) in audio.into_iter().chain(notes).chain(lanes) {
            edges.entry(from).or_default().insert(to);
        }
        for lane in flat.keys() {
            let mut pending: Vec<u32> = edges.get(&lane.0).map(|e| e.iter().copied().collect()).unwrap_or_default();
            let mut seen = BTreeSet::new();
            while let Some(n) = pending.pop() {
                if n == lane.0 {
                    return Err("that would make the controls loop: the lane reaches its own plugin".into());
                }
                if !seen.insert(n) {
                    continue;
                }
                if let Some(e) = edges.get(&n) {
                    pending.extend(e.iter().copied());
                }
            }
        }
        Ok(())
    }

    /// Session::driveMacro: sets a control and, through its targets, everything below it.
    fn drive_macro(&mut self, id: u32, value: f64, faders: &mut bool) -> Result<(), String> {
        let mut d = SessionDrive { s: self, faders: false };
        let driven = drive(&mut d, id, value);
        *faders = *faders || d.faders;
        driven?;
        self.sync_modulation();
        Ok(())
    }

    /// Session::setMacro: a control moved by a client.
    pub fn set_macro(&mut self, id: u32, value: f64) -> Result<(), String> {
        self.play_macro(id, value, true)
    }

    /// Session::playMacro: moving a control is playing, not editing. Faders with live gains move without a plan; any
    /// other compiles one, its gains ramping.
    pub(super) fn play_macro(&mut self, id: u32, value: f64, live_gains: bool) -> Result<(), String> {
        if !value.is_finite() {
            return Err("a control's value is 0..1".into());
        }
        self.find_macro(id)?;
        self.quietly(|s| {
            let mut faders = false;
            let before = s.fader_levels();
            let sends_before = s.parts.clone(); // for the send levels its targets move
            s.drive_macro(id, value, &mut faders)?;
            // The lanes' controls start from the values the controls have now (nothing else waiting to commit).
            if !s.staged && s.stage_controls() {
                s.graph.commit(false).map_err(|r| r.0.to_owned())?;
            }
            if !faders {
                return Ok(());
            }
            let after = s.fader_levels();
            // Faders and sends with live gains move without a plan; any other compiles one, its gains ramping.
            let mut live = true;
            for ((part, was), now) in s.parts.iter().zip(&before).zip(&after) {
                if was != now && !s.live_fader(part.id) {
                    live = false;
                }
            }
            for (part, old) in s.parts.iter().zip(&sends_before) {
                for (send, was) in part.sends.iter().zip(&old.sends) {
                    if send != was && !s.live_send(part.id, send.bus) {
                        live = false;
                    }
                }
            }
            let muted = before.iter().zip(&after).any(|(b, a)| b.1 != a.1);
            if live {
                s.build_parts()?;
                if live_gains {
                    s.write_live_gains();
                }
                if muted {
                    s.revision += 1;
                    s.publish(super::ChangeKind::Graph, 0, 0, 0.0, false);
                }
                return Ok(());
            }
            s.edit_wires(Session::build_parts)?;
            s.ramp_gains = true;
            s.commit()
        })
    }

    /// Session::mapParameter: a lane of `from` drives `param` of `to`, staged.
    pub fn map_parameter(&mut self, from: u32, lane: u32, to: u32, param: u32) -> Result<(), String> {
        self.graph.map_param_target(from, lane, to, param).map_err(|r| r.0.to_owned())?;
        self.staged = true;
        Ok(())
    }
    /// Session::unmapParameter.
    pub fn unmap_parameter(&mut self, from: u32, lane: u32) {
        self.graph.unmap_param_target(from, lane);
        self.staged = true;
    }

    /// Session::liveValues: what controls.changed sends, the controls' values and the parts' faders.
    pub fn live_values(&self) -> LiveValues {
        (
            self.controls.list.iter().map(|m| (m.id, m.value)).collect(),
            self.parts.iter().map(|p| (p.id, p.level, p.mute, p.pan)).collect(),
            self.master_level,
            self.master_pan,
        )
    }

    /// Session::remove's part for controls: targets on the node go, and a control its lane drove settles.
    pub(super) fn forget_node_controls(&mut self, node: u32) -> Result<(), String> {
        for m in &mut self.controls.list {
            m.targets.retain(|t| !(t.kind == TargetKind::Parameter && t.node == node));
        }
        let driven: Vec<u32> = self.controls.list.iter().filter(|m| m.source_node == node).map(|m| m.id).collect();
        for id in driven {
            if let Ok(m) = self.find_macro_mut(id) {
                (m.source_node, m.source_lane) = (0, 0);
            }
            self.settle(id)?;
        }
        Ok(())
    }

    /// Session::removePart's part for controls: its own controls go, with every target on them and on the part.
    pub(super) fn forget_part_controls(&mut self, part: u32) {
        let owned: BTreeSet<u32> = self.controls.list.iter().filter(|m| m.part == part).map(|m| m.id).collect();
        self.controls.list.retain(|m| !owned.contains(&m.id));
        for m in &mut self.controls.list {
            m.targets.retain(|t| !(t.kind == TargetKind::Macro && owned.contains(&t.macro_id)));
        }
        for scene in &mut self.scenes.list {
            scene.macros.retain(|v| !owned.contains(&v.0));
        }
        for m in &mut self.controls.list {
            m.targets.retain(|t| !(matches!(t.kind, TargetKind::PartLevel | TargetKind::PartMute) && t.part == part));
        }
    }

    /// Session::dropSendTargets: targets on sends that no longer exist.
    pub(super) fn drop_send_targets(&mut self) {
        let parts = &self.parts;
        let gone = |t: &MacroTarget| {
            t.kind == TargetKind::SendLevel && parts.iter().find(|p| p.id == t.part).is_none_or(|p| !p.sends.iter().any(|s| s.bus == t.bus))
        };
        for m in &mut self.controls.list {
            m.targets.retain(|t| !gone(t));
        }
    }

    /// Session::removeScene's part for controls: mappings off in it are on, and morphs to or from it go.
    pub(super) fn forget_scene_controls(&mut self, scene: u32) {
        for m in &mut self.controls.list {
            for t in &mut m.targets {
                t.off_in.retain(|&s| s != scene);
            }
            m.targets.retain(|t| !(t.kind == TargetKind::Morph && (t.scene_from == scene || t.scene_to == scene)));
        }
    }

    /// The scene apply's controls first (applyScene): each control a scene holds driven to its value, unless it morphs
    /// between scenes (it is the hand moving it).
    pub(super) fn drive_scene_controls(&mut self, values: &[(u32, f64)], faders: &mut bool) -> Result<(), String> {
        for &(id, value) in values {
            let morphs = match self.controls.list.iter().find(|m| m.id == id) {
                Some(m) => m.targets.iter().any(|t| t.kind == TargetKind::Morph),
                None => continue,
            };
            if !morphs {
                self.drive_macro(id, value, faders)?;
            }
        }
        Ok(())
    }

    /// After an undo or redo: the controls as the step left them, each keeping the value it plays now.
    pub(super) fn patch_controls(&mut self, from: &[Macro], to: &[Macro]) {
        super::undo::patch(
            &mut self.controls.list,
            from,
            to,
            |m| m.id,
            same_macro,
            |n, _, t| {
                let value = n.value;
                *n = t.clone();
                n.value = value;
            },
        );
        self.controls.next = self.controls.list.iter().map(|m| m.id + 1).fold(self.controls.next, u32::max);
    }
}

/// undo.cpp's sameMacro: a control's value moves when it is played; its name and targets are what is edited.
pub(super) fn same_macro(a: &Macro, b: &Macro) -> bool {
    a.id == b.id && a.name == b.name && a.morph == b.morph && a.targets == b.targets && a.part == b.part && a.source_node == b.source_node && a.source_lane == b.source_lane
}
pub(super) fn same_macros(a: &[Macro], b: &[Macro]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_macro(x, y))
}

/// Session::nodesOf: a part's chains' and lanes' boxes, and its splits' Split and Join nodes.
pub(super) fn part_nodes(part: &Part) -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    let mut add = |chain: &[u32]| {
        for &node in chain {
            if node & SPLIT_MARK == 0 {
                out.insert(node);
            }
        }
    };
    add(&part.chain);
    for split in &part.splits {
        add(&[split.splitter, split.joiner]);
        for lane in &split.lanes {
            add(&lane.chain);
        }
    }
    out.remove(&0);
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_morphs_steps_are_exact() {
        let at = |path: &[ControlCurve], x: f64| path.iter().fold(x, |x, c| c.point(x).clamp(0.0, 1.0));
        // a stepped parameter: the second scene's from halfway on, as blend_scenes switches
        let half = [line(1.0, -1.0), above_zero(0.75, 0.25)];
        assert_eq!([0.0, 0.499_999, 0.5, 1.0].map(|x| at(&half, x)), [0.25, 0.25, 0.75, 0.75]);
        // a part muted in the first scene, and in the second: only there
        assert_eq!([0.0, 1e-9, 1.0].map(|x| at(&[above_zero(1.0, 0.0)], x)), [1.0, 0.0, 0.0]);
        assert_eq!([0.0, 0.999_999, 1.0].map(|x| at(&[line(1.0, 0.0), above_zero(1.0, 0.0)], x)), [0.0, 0.0, 1.0]);
    }
    #[test]
    fn a_hostile_documents_morphs_are_bounded() {
        // Two scenes of 65,536 values, in opposite orders, and 2,048 parts a level apart or alike, under a lane 256 times over.
        let walked = |other: f64| {
            let scene = |id: u32, level: f64| Scene {
                id,
                values: (0..65536).map(|p| ((7, if id == 1 { p } else { 65535 - p }), 0.0)).collect(),
                parts: (0..2048)
                    .map(|part| PartState { part, level, pan: 0.0, mute: false, solo: false, sends: vec![], lanes: vec![], zones: None })
                    .collect(),
                ..Scene::default()
            };
            let scenes = [scene(1, 0.0), scene(2, other)];
            let level = |part| (MacroTarget { kind: TargetKind::PartLevel, part, ..MacroTarget::default() }.destination(), (3, 0.0));
            let gains = LaneGains { levels: (0..2048).map(level).collect(), ..LaneGains::default() };
            let morph = MacroTarget { kind: TargetKind::Morph, scene_from: 1, scene_to: 2, ..MacroTarget::default() };
            let source = Macro { id: 1, targets: vec![morph; 256], ..Macro::default() };
            let (graph, _audio) = Graph::new(48000.0, 256).unwrap();
            let mut flat = Flattening {
                graph: &graph,
                macros: &[],
                mapping_scene: 0,
                scenes: &scenes,
                gains: &gains,
                out: Vec::new(),
                origin: 0.0,
                visits: 0,
                morphed: 0,
                compared: 0,
                heard: BTreeSet::new(),
            };
            flat.walk(&source, &mut Vec::new(), 0, None);
            (flat.out.len(), flat.compared)
        };
        assert_eq!(walked(1.0).0, MORPH_TARGETS);
        let (reached, compared) = walked(0.0);
        assert!(reached == 0 && compared < MORPH_COMPARES + 70_000, "{reached} targets, {compared} compared");
    }
    #[test]
    fn table_curve_reads_its_points() {
        let t = MacroTarget { curve: Curve::Table, points: vec![0.0, 1.0, -1.0], ..MacroTarget::default() };
        assert_eq!(t.shape(0.25), 0.5);
        assert_eq!(t.shape(1.0), -1.0);
        assert!(t.valid_curve());
        assert!(!MacroTarget { curve: Curve::Table, points: vec![0.0], ..MacroTarget::default() }.valid_curve());
        assert_eq!(MacroTarget { curve: Curve::Table, points: vec![0.5], ..MacroTarget::default() }.shape(1.0), 0.0);
        // never panics
    }
}

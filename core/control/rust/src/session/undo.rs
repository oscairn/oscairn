// SPDX-License-Identifier: AGPL-3.0-or-later
//! Undo and redo (RFC 0011, undo.cpp). The Session keeps a baseline: its model (parts, wires, pads, and its nodes, held)
//! as it was after the last edit. At each commit, and at each control tick when nothing is staged, a model that differs
//! becomes a step with both. Undoing applies only what the step changed onto the model as it is now. A removed node is
//! held by the steps, so it comes back with its state. Parameter values set through the control interface are steps of
//! their own.
//!
//! shortcut: the model has only the sections the Rust Session has so far (parts, wires, pads, nodes). Scenes, the
//! untouched list, controls (macros), assignments, unlinked and momentary controls, parameter mappings, off plugins,
//! the key, the master, node roles, poly aftertouch and `input.controls` join it with their sections, as do Quiet and
//! Together (scenes, controls, Sounds), markEdited (parts from Sounds) and the save state (serials, markSaved, unsaved).

use super::{Part, PadMap, Session, Wire, WireKind, WireOwner};
use oscairn_engine_core::graph::Hosted;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HISTORY_DEPTH: usize = 100;
/// Plugins no longer in the graph that the history may keep alive for undo: each can be large. Past this, the oldest
/// steps go.
const MAX_HELD_PLUGINS: usize = 8;
const MERGE_WINDOW: Duration = Duration::from_millis(1500);
/// The models the history keeps, in bytes, past which the oldest steps go (#645): each step keeps whole models.
const MAX_HISTORY_BYTES: usize = 32 << 20;

/// What an edit can change, with the nodes it holds (Session::Model).
#[derive(Clone)]
pub(super) struct Model {
    parts: Vec<Part>,
    wires: Vec<Wire>,
    pads: PadMap,
    nodes: BTreeMap<u32, (String, Hosted)>,
}

impl Model {
    // shortcut: an estimate from the parts, wires and nodes, the strings counted, as undo.cpp's; exact sizes would walk every field.
    // A compiled device pattern is counted by kept_bytes, once however many models share it.
    fn bytes(&self) -> usize {
        let parts: usize = self
            .parts
            .iter()
            .map(|p| {
                std::mem::size_of::<Part>()
                    + p.name.len()
                    + std::mem::size_of_val(&p.input.zones[..])
                    + std::mem::size_of_val(&p.chain[..])
                    + p.input.devices.iter().map(|d| std::mem::size_of_val(d) + d.pattern.len()).sum::<usize>()
            })
            .sum();
        let names: usize = self.nodes.values().map(|n| n.0.len()).sum();
        std::mem::size_of::<Model>() + parts + self.wires.len() * std::mem::size_of::<Wire>() + self.nodes.len() * 256 + names
    }
}

#[derive(Clone, Copy)]
pub(super) struct ParameterChange {
    node: u32,
    param: u32,
    from: f64,
    to: f64,
}

/// One step: a model step (before and after), or a parameter step, or several values of one request.
pub(super) struct Step {
    label: String,
    key: String, // the one thing it changed, for merging; empty when several
    when: Instant,
    before: Option<Arc<Model>>,
    after: Option<Arc<Model>>,
    node: u32,
    param: u32,
    from: f64,
    to: f64,
    changes: Vec<ParameterChange>, // undone last to first
}

impl Step {
    fn new(label: String, key: String) -> Step {
        Step { label, key, when: Instant::now(), before: None, after: None, node: 0, param: 0, from: 0.0, to: 0.0, changes: Vec::new() }
    }
}

/// A part's wires are rebuilt from the part, with new IDs; they are known by where they go.
type WireKey = (u32, WireKind, u32, u32, u32, u32, u32, u32, u32, bool);
fn key_of(w: &Wire) -> WireKey {
    (w.part, w.kind, w.from, w.from_port, w.to, w.to_port, w.send, w.split, w.lane, w.fader)
}
fn part_wires(wires: &[Wire]) -> BTreeMap<WireKey, Wire> {
    wires.iter().filter(|w| w.owner == WireOwner::Part).map(|w| (key_of(w), Wire { id: 0, ..w.clone() })).collect()
}
fn user_wires(wires: &[Wire]) -> Vec<Wire> {
    wires.iter().filter(|w| w.owner == WireOwner::User).cloned().collect()
}
fn same_nodes(a: &BTreeMap<u32, (String, Hosted)>, b: &BTreeMap<u32, (String, Hosted)>) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.0 == y.0 && x.1 .0 == y.1 .0 && Arc::ptr_eq(&x.1 .1.host, &y.1 .1.host))
}

/// The change from `from` to `to` applied onto `now`, entity by entity (by ID), keeping `to`'s order for an entity put
/// back. `assign(now, from, to)` changes an entity that is there now (from: its version before, none if the step added it).
fn patch<T: Clone, K: Ord + Copy>(
    now: &mut Vec<T>,
    from: &[T],
    to: &[T],
    id: impl Fn(&T) -> K,
    equal: impl Fn(&T, &T) -> bool,
    assign: impl Fn(&mut T, Option<&T>, &T),
) {
    let keys: BTreeSet<K> = from.iter().chain(to).map(&id).collect();
    for k in keys {
        let f = from.iter().find(|x| id(x) == k);
        let t = to.iter().position(|x| id(x) == k);
        if let (Some(f), Some(t)) = (f, t.and_then(|t| to.get(t))) {
            if equal(f, t) {
                continue;
            }
        }
        let n = now.iter().position(|x| id(x) == k);
        let Some((at, t)) = t.and_then(|t| to.get(t).map(|x| (t, x))) else {
            if let Some(n) = n {
                now.remove(n);
            }
            continue;
        };
        match n.and_then(|n| now.get_mut(n)) {
            Some(n) => assign(n, f, t),
            None => now.insert(at.min(now.len()), t.clone()),
        }
    }
}

impl Session {
    /// Session::model: what an edit can change now.
    pub(super) fn model(&self) -> Model {
        let nodes = self.nodes.iter().filter_map(|(&id, name)| Some((id, (name.clone(), self.graph.node(id)?.clone())))).collect();
        Model { parts: self.parts.clone(), wires: self.wires.clone(), pads: self.pads, nodes }
    }

    /// Session::record: a step for what changed since the baseline.
    pub(super) fn record(&mut self) {
        if self.quiet > 0 {
            return;
        }
        let now = Arc::new(self.model());
        let Some(b) = self.baseline.replace(now.clone()) else { return };
        let same = b.parts == now.parts
            && user_wires(&b.wires) == user_wires(&now.wires)
            && part_wires(&b.wires) == part_wires(&now.wires)
            && b.pads == now.pads
            && same_nodes(&b.nodes, &now.nodes);
        if !same {
            let (label, key) = summarize(&b, &now);
            let mut step = Step::new(label, key);
            (step.before, step.after) = (Some(b), Some(now));
            self.push(step);
        }
    }

    /// Session::recordEdits: an edit that needs no commit is a step when the history is asked for, not at the tick.
    pub fn record_edits(&mut self) {
        if !self.staged {
            self.record();
        }
    }

    /// Session::clearHistory: no steps either way, and the model now the baseline.
    pub fn clear_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.mergeable = false;
        self.baseline = Some(Arc::new(self.model()));
    }

    /// Session::push: a step, merged into the last when they change the same thing within the merge window.
    fn push(&mut self, mut step: Step) {
        step.when = Instant::now();
        if self.mergeable && !step.key.is_empty() {
            if let Some(last) = self.undo.last_mut() {
                if last.key == step.key && step.when - last.when < MERGE_WINDOW {
                    if step.after.is_some() {
                        last.after = step.after;
                    } else if !step.changes.is_empty() {
                        for (l, c) in last.changes.iter_mut().zip(&step.changes) {
                            l.to = c.to; // the same values, in the same order
                        }
                    } else {
                        last.to = step.to;
                    }
                    last.when = step.when;
                    self.redo.clear();
                    return;
                }
            }
        }
        self.undo.push(step);
        if self.undo.len() > HISTORY_DEPTH {
            self.undo.remove(0); // its held nodes go with it
        }
        self.redo.clear();
        self.mergeable = true;
        // Every step before a removal still holds the removed plugin, so count the plugins the whole history holds
        // that the graph no longer has, and drop the oldest steps past the limit.
        while self.undo.len() > 1 && self.held() > MAX_HELD_PLUGINS {
            self.undo.remove(0);
        }
        while self.undo.len() > 1 && self.kept_bytes() > MAX_HISTORY_BYTES {
            self.undo.remove(0);
        }
    }
    /// The bytes of the models the history keeps, and of the device patterns they hold compiled at the most each may
    /// take, each model and each pattern counted once.
    fn kept_bytes(&self) -> usize {
        let mut seen = BTreeSet::new();
        let models: Vec<_> = self.undo.iter().flat_map(|s| [&s.before, &s.after]).flatten().filter(|m| seen.insert(Arc::as_ptr(m))).collect();
        let mut regexes = BTreeSet::new();
        let compiled = models.iter().flat_map(|m| &m.parts).flat_map(|p| &p.input.devices).filter_map(|d| d.compiled_regex()).filter(|r| regexes.insert(*r)).count();
        models.iter().map(|m| m.bytes()).sum::<usize>() + compiled * super::parts::REGEX_BYTES
    }
    fn held(&self) -> usize {
        let live: BTreeSet<_> = self.nodes.keys().filter_map(|&id| self.graph.node(id)).map(|n| Arc::as_ptr(&n.host)).collect();
        let models = self.undo.iter().flat_map(|s| [&s.before, &s.after]).flatten();
        let gone: BTreeSet<_> = models.flat_map(|m| m.nodes.values()).map(|n| Arc::as_ptr(&n.1.host)).filter(|h| !live.contains(h)).collect();
        gone.len()
    }

    /// Session::setParameter: applyParameter, and a step when the value moved (one of the request's, in a group).
    pub fn set_parameter(&mut self, node: u32, param: u32, value: f64) -> Result<bool, String> {
        let before = self.parameter(node, param)?;
        let (ok, applied) = self.apply_parameter(node, param, value)?;
        if ok && self.quiet == 0 && applied != before {
            if self.grouping == 0 {
                self.record(); // an edit waiting for its step comes first (beginStep did, in a group)
            }
            let name = self.find_parameter(node, param).map_or_else(|_| param.to_string(), |p| p.name.to_string_lossy().into_owned());
            let label = self.nodes.get(&node).map_or(String::new(), |n| format!("{n} ")) + &name;
            if self.grouping > 0 {
                if self.grouped.is_empty() {
                    self.group_label = label;
                }
                self.grouped.push(ParameterChange { node, param, from: before, to: applied });
            } else {
                let mut step = Step::new(label, format!("param:{node}:{param}"));
                (step.node, step.param, step.from, step.to) = (node, param, before, applied);
                self.push(step);
            }
            // shortcut: no parts from Sounds yet, so none to mark edited (markEdited(node)); it comes with the library.
        }
        Ok(ok)
    }

    /// Session::beginStep: the values one request sets are one step, a drag of two parameters undone with one undo.
    pub fn begin_step(&mut self) {
        self.grouping += 1;
        if self.grouping > 1 {
            return;
        }
        self.record(); // an edit waiting for its step comes first
        self.grouped.clear();
        self.group_label.clear();
    }

    /// Session::endStep.
    pub fn end_step(&mut self) {
        if self.grouping == 0 {
            return;
        }
        self.grouping -= 1;
        if self.grouping > 0 {
            return;
        }
        let mut changes = std::mem::take(&mut self.grouped);
        let step = match changes.as_slice() {
            [] => return,
            [c] => {
                let mut step = Step::new(std::mem::take(&mut self.group_label), format!("param:{}:{}", c.node, c.param));
                (step.node, step.param, step.from, step.to) = (c.node, c.param, c.from, c.to);
                step
            }
            _ => {
                changes.sort_by_key(|c| (c.node, c.param));
                let label = format!("{} and {} more", self.group_label, changes.len() - 1);
                let key = changes.iter().fold("params".to_owned(), |k, c| format!("{k}:{}.{}", c.node, c.param));
                let mut step = Step::new(label, key);
                step.changes = changes;
                step
            }
        };
        self.push(step);
    }

    /// Session::history: the labels of the steps an undo and a redo would take.
    pub fn history(&self) -> (String, String) {
        let label = |steps: &[Step]| steps.last().map_or(String::new(), |s| s.label.clone());
        (label(&self.undo), label(&self.redo))
    }

    /// Session::undo. False: nothing to undo. A step whose change fails is lost, as in the C++.
    pub fn undo(&mut self) -> Result<bool, String> {
        self.record();
        let Some(step) = self.undo.pop() else { return Ok(false) };
        self.mergeable = false;
        if let (Some(before), Some(after)) = (&step.before, &step.after) {
            self.apply(after, before)?;
        } else if !step.changes.is_empty() {
            for c in step.changes.iter().rev() {
                if self.graph.contains(c.node) {
                    self.apply_parameter(c.node, c.param, c.from)?;
                }
            }
        } else if self.graph.contains(step.node) {
            self.apply_parameter(step.node, step.param, step.from)?;
        }
        self.redo.push(step);
        Ok(true)
    }

    /// Session::redo. False: nothing to redo.
    pub fn redo(&mut self) -> Result<bool, String> {
        self.record();
        let Some(step) = self.redo.pop() else { return Ok(false) };
        self.mergeable = false;
        if let (Some(before), Some(after)) = (&step.before, &step.after) {
            self.apply(before, after)?;
        } else if !step.changes.is_empty() {
            for c in &step.changes {
                if self.graph.contains(c.node) {
                    self.apply_parameter(c.node, c.param, c.to)?;
                }
            }
        } else if self.graph.contains(step.node) {
            self.apply_parameter(step.node, step.param, step.to)?;
        }
        self.undo.push(step);
        Ok(true)
    }

    /// Session::apply: the change from one model to the other, onto now, committed; the model after it the baseline.
    fn apply(&mut self, from: &Model, to: &Model) -> Result<(), String> {
        self.quiet += 1;
        let result = self.apply_quietly(from, to);
        self.quiet -= 1;
        self.baseline = Some(Arc::new(self.model()));
        result
    }
    fn apply_quietly(&mut self, from: &Model, to: &Model) -> Result<(), String> {
        // Nodes first: chains and wires refer to them. A node put back is the one held, with its state; one that goes
        // is held by the step for redo.
        let ids: BTreeSet<u32> = from.nodes.keys().chain(to.nodes.keys()).copied().collect();
        for id in ids {
            let (f, t) = (from.nodes.get(&id), to.nodes.get(&id));
            if let (Some(f), Some(t)) = (f, t) {
                if f.0 == t.0 && Arc::ptr_eq(&f.1.host, &t.1.host) {
                    continue;
                }
            }
            let playing = |s: &Session, held: &Hosted| s.graph.node(id).is_some_and(|n| Arc::ptr_eq(&n.host, &held.host));
            let Some(t) = t else {
                if f.is_some_and(|f| playing(self, &f.1)) {
                    self.wires.retain(|w| w.from != id && w.to != id);
                    self.drop_node(id);
                }
                continue;
            };
            if !playing(self, &t.1) {
                self.graph.restore(id, t.1.clone()).map_err(|r| r.0.to_owned())?;
                let host = t.1.host.clone();
                let values: Vec<_> = host.parameters(|ps| ps.iter().map(|p| ((id, p.id), host.parameter_value(p.id))).collect());
                self.observed.extend(values);
            }
            self.nodes.insert(id, t.0.clone());
        }
        // shortcut: no off plugins yet (disabled_, enable); they come with graph.enable.

        // A part changes only in what the step changed: undoing a rename keeps a level a scene set since.
        patch(&mut self.parts, &from.parts, &to.parts, |p| p.id, |a, b| a == b, |n, f, t| {
            let Some(f) = f else {
                *n = t.clone();
                return;
            };
            fn field<T: PartialEq + Clone>(now: &mut T, before: &T, after: &T) {
                if before != after {
                    *now = after.clone();
                }
            }
            field(&mut n.name, &f.name, &t.name);
            field(&mut n.input, &f.input, &t.input);
            field(&mut n.chain, &f.chain, &t.chain);
            field(&mut n.output, &f.output, &t.output);
            field(&mut n.level, &f.level, &t.level);
            field(&mut n.pan, &f.pan, &t.pan);
            field(&mut n.mute, &f.mute, &t.mute);
            field(&mut n.solo, &f.solo, &t.solo);
        });
        // User wires by ID; a part's own wires are rebuilt from it, keeping a changed Mix.
        let mut rebuilt = user_wires(&self.wires);
        patch(&mut rebuilt, &user_wires(&from.wires), &user_wires(&to.wires), |w| w.id, |a, b| a == b, |n, _, t| *n = t.clone());
        let (from_part, to_part) = (part_wires(&from.wires), part_wires(&to.wires));
        for w in self.wires.iter().filter(|w| w.owner == WireOwner::Part) {
            let mut w = w.clone();
            let k = key_of(&w);
            if let Some(t) = to_part.get(&k) {
                let changed = from_part.get(&k).is_none_or(|f| (f.level, f.pan, f.mute, f.solo, f.enabled) != (t.level, t.pan, t.mute, t.solo, t.enabled));
                if changed {
                    (w.level, w.pan, w.mute, w.solo, w.enabled) = (t.level, t.pan, t.mute, t.solo, t.enabled);
                }
            }
            rebuilt.push(w);
        }
        self.wires = rebuilt;
        self.next_wire = self.wires.iter().map(|w| w.id + 1).fold(self.next_wire, u32::max);

        if from.pads != to.pads {
            self.pads = to.pads; // shortcut: no pads.play yet, so no held pads to forget (heldPads_)
        }
        self.next_part = self.parts.iter().map(|p| p.id + 1).fold(self.next_part, u32::max);

        self.build_parts()?;
        self.sync_wires()?;
        self.commit()
    }
}

/// Session::summarize: what a step did, for the Undo button, and the one thing it changed, for merging.
fn summarize(a: &Model, b: &Model) -> (String, String) {
    let plain = |label: String| (label, String::new());
    let name_of = |id: u32| b.nodes.get(&id).or_else(|| a.nodes.get(&id)).map_or_else(|| "a plugin".to_owned(), |n| n.0.clone());
    for (id, n) in &b.nodes {
        match a.nodes.get(id) {
            None => return plain(format!("Add {}", n.0)),
            Some(o) if !Arc::ptr_eq(&o.1.host, &n.1.host) => return plain(format!("Replace {}", n.0)),
            _ => {}
        }
    }
    if let Some(id) = a.nodes.keys().find(|id| !b.nodes.contains_key(id)) {
        return plain(format!("Remove {}", name_of(*id)));
    }

    // Parts: the one changed, and what about it.
    let mut changed: Vec<(Option<&Part>, Option<&Part>)> = Vec::new();
    for p in &b.parts {
        match a.parts.iter().find(|x| x.id == p.id) {
            None => changed.push((None, Some(p))),
            Some(o) if o != p => changed.push((Some(o), Some(p))),
            _ => {}
        }
    }
    for p in a.parts.iter().filter(|p| !b.parts.iter().any(|x| x.id == p.id)) {
        changed.push((Some(p), None));
    }
    match changed.as_slice() {
        [(None, Some(p))] => return plain(format!("Add {}", p.name)),
        [(Some(o), None)] => return plain(format!("Remove {}", o.name)),
        [(Some(o), Some(p))] => {
            let key = format!("part:{}:", p.id);
            let only = |edit: &dyn Fn(&mut Part)| {
                let mut rest = (*o).clone();
                edit(&mut rest);
                rest == **p
            };
            if only(&|r| (r.level, r.mute) = (p.level, p.mute)) {
                return (format!("{} level", p.name), key + "level");
            }
            if only(&|r| r.pan = p.pan) {
                return (format!("{} pan", p.name), key + "pan");
            }
            // shortcut: no sends or splits yet, so no "sends" or "lanes" step.
            if only(&|r| r.solo = p.solo) {
                return plain(format!("{} solo", p.name));
            }
            if only(&|r| r.name.clone_from(&p.name)) {
                return (format!("Rename {}", p.name), key + "name");
            }
            if only(&|r| r.input = p.input.clone()) {
                return plain(format!("{} input", p.name));
            }
            return plain(format!("Edit {}", p.name));
        }
        [] => {}
        _ => return plain("Edit parts".to_owned()),
    }

    let (x, y) = (user_wires(&a.wires), user_wires(&b.wires));
    if x != y {
        if x.len() == y.len() {
            for (x, y) in x.iter().zip(&y) {
                if x != y && x.id == y.id {
                    if x.enabled != y.enabled {
                        return plain(format!("{} the wire from {}", if y.enabled { "Turn on" } else { "Turn off" }, name_of(y.from)));
                    }
                    return (format!("Mix of {}", name_of(y.from)), format!("wire:{}", y.id));
                }
            }
        }
        return plain("Wiring".to_owned());
    }
    let (x, y) = (part_wires(&a.wires), part_wires(&b.wires));
    if x != y {
        for (k, w) in &y {
            if x.get(k).is_some_and(|o| o.enabled != w.enabled) {
                return plain(format!("{} the wire from {}", if w.enabled { "Turn on" } else { "Turn off" }, name_of(w.from)));
            }
        }
        return plain("Mix".to_owned());
    }
    if a.pads != b.pads {
        return ("Pads".to_owned(), "pads".to_owned());
    }
    plain("Parameter mapping".to_owned())
}

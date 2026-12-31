// SPDX-License-Identifier: AGPL-3.0-or-later
//! Undo and redo (RFC 0011, undo.cpp). The Session keeps a baseline: its model (parts, wires, pads, and its nodes, held)
//! as it was after the last edit. At each commit, and at each control tick when nothing is staged, a model that differs
//! becomes a step with both. Undoing applies only what the step changed onto the model as it is now. A removed node is
//! held by the steps, so it comes back with its state. Parameter values set through the control interface are steps of
//! their own.
//!
//! The model holds parts (including their splits and sends), wires, scenes, the untouched list, controls, pads, the master,
//! physical controls' assignments with the unlinked and momentary ones, poly aftertouch and `input.controls`, parameter
//! mappings, node roles, the key, nodes, off plugins and off modes. Together (controls, Sounds) joins it with its section.

use super::assignments::AssignmentOverride;
use super::controls::{part_nodes, same_macros, Macro};
use super::item_choice::{ChoiceStep, StoredChoice};
use super::morph::MorphEdit;
use super::{ChangeKind, MusicalKey, OffMode, PadMap, Part, Scene, Session, SplitKind, UntouchedPart, Wire, WireKind, WireOwner};
use oscairn_engine_core::graph::{Hosted, Mapping};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

const HISTORY_DEPTH: usize = 100;
/// Plugins no longer in the graph that the history may keep alive for undo: each can be large. Past this, the oldest
/// steps go.
const MAX_HELD_PLUGINS: usize = 8;
const MERGE_WINDOW: Duration = Duration::from_millis(1500);

/// What an edit can change, with the nodes it holds (Session::Model).
#[derive(Clone)]
pub(super) struct Model {
    parts: Vec<Part>,
    wires: Vec<Wire>,
    scenes: Vec<Scene>,
    untouched: Vec<(u32, u32)>,
    untouched_parts: Vec<UntouchedPart>,
    macros: Vec<Macro>,
    pads: PadMap,
    mappings: Vec<Mapping>,
    master: (f64, f64),
    key: MusicalKey,
    roles: BTreeMap<u32, String>,
    assignments: Vec<AssignmentOverride>,
    unlinked: Vec<String>,
    momentary: Vec<String>,
    poly_aftertouch: bool,
    controls: bool,
    play: super::assignments::PlayView,
    pub(super) nodes: BTreeMap<u32, (String, Hosted)>,
    pub(super) disabled: BTreeSet<u32>,
    off_modes: BTreeMap<u32, OffMode>,
    item_choices: BTreeMap<u32, Vec<StoredChoice>>, // RFC 0052
}

/// The parts, their wires and the plugins off as last saved or opened: what a page's edited marks differ from (#531). Without
/// the nodes a Model holds, so it keeps no plugin loaded.
#[derive(Clone, Default)]
pub struct SavedGraph {
    pub parts: Vec<Part>,
    pub wires: Vec<Wire>,
    pub disabled: BTreeSet<u32>,
}

#[derive(Clone, Copy)]
pub(super) struct ParameterChange {
    node: u32,
    param: u32,
    from: f64,
    to: f64,
    morph: Option<MorphEdit>, // the version of a morph it set, or both
}

/// One step: a model step (before and after), or a parameter step, or several values of one request.
#[derive(Clone)]
pub(super) struct Step {
    label: String,
    key: String, // the one thing it changed, for merging; empty when several
    when: Instant,
    before: Option<Arc<Model>>,
    pub(super) after: Option<Arc<Model>>,
    node: u32,
    param: u32,
    from: f64,
    to: f64,
    morph: Option<MorphEdit>,
    changes: Vec<ParameterChange>, // undone last to first
    choice: Option<Arc<ChoiceStep>>, // else an item picker's choice (RFC 0052)
    pub(super) serial: u64,        // the state it leaves (Session::state)
}

impl Step {
    fn new(label: String, key: String) -> Step {
        Step { label, key, when: Instant::now(), before: None, after: None, node: 0, param: 0, from: 0.0, to: 0.0, morph: None, changes: Vec::new(), choice: None, serial: 0 }
    }

    pub(super) fn held_paths(&self, into: &mut BTreeSet<String>) {
        for model in [&self.before, &self.after].into_iter().flatten() {
            for (_, hosted) in model.nodes.values() {
                if hosted.host.failure().is_empty() {
                    into.insert(hosted.host.descriptor(|d| d.path.to_string_lossy().into_owned()));
                }
            }
        }
    }
}

/// A later edit of the same parameter in one step: the first one's before, the last one's after.
fn merge_morph(first: &mut Option<MorphEdit>, last: Option<MorphEdit>) {
    match (first, last) {
        (Some(first), Some(last)) => first.to = last.to,
        (first, last) => *first = first.or(last),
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
pub(super) fn patch<T: Clone, K: Ord + Copy>(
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
        Model {
            parts: self.parts.clone(),
            wires: self.wires.clone(),
            scenes: self.scenes.list.clone(),
            untouched: self.scenes.untouched.clone(),
            untouched_parts: self.scenes.untouched_parts.clone(),
            macros: self.controls.list.clone(),
            pads: self.pads,
            mappings: self.graph.mappings(),
            master: (self.master_level, self.master_pan),
            key: self.key,
            roles: self.roles.clone(),
            assignments: self.physical.assignments.clone(),
            unlinked: self.physical.unlinked.clone(),
            momentary: self.physical.momentary.clone(),
            poly_aftertouch: self.poly_aftertouch(),
            controls: self.input_controls(),
            play: self.physical.play.clone(),
            nodes,
            disabled: self.disabled.clone(),
            off_modes: self.off_modes.clone(),
            item_choices: self.item_choices.clone(),
        }
    }

    /// Session::record: a step for what changed since the baseline.
    pub(super) fn record(&mut self) {
        if self.quiet > 0 || self.together > 0 {
            return;
        }
        if let Some(b) = self.baseline.clone() {
            self.mark_edited(&b);
        }
        let now = Arc::new(self.model());
        let Some(b) = self.baseline.replace(now.clone()) else { return };
        let same = b.parts == now.parts
            && user_wires(&b.wires) == user_wires(&now.wires)
            && part_wires(&b.wires) == part_wires(&now.wires)
            && b.scenes == now.scenes
            && b.untouched == now.untouched
            && b.untouched_parts == now.untouched_parts
            && same_macros(&b.macros, &now.macros)
            && b.pads == now.pads
            && b.mappings == now.mappings
            && b.master == now.master
            && b.key == now.key
            && b.roles == now.roles
            && (&b.assignments, &b.unlinked, &b.momentary) == (&now.assignments, &now.unlinked, &now.momentary)
            && (b.poly_aftertouch, b.controls) == (now.poly_aftertouch, now.controls)
            && same_nodes(&b.nodes, &now.nodes)
            && b.disabled == now.disabled
            && b.off_modes == now.off_modes
            && b.item_choices == now.item_choices
            && b.play == now.play;
        if !same {
            let (label, key) = summarize(&b, &now);
            let mut step = Step::new(label, key);
            (step.before, step.after) = (Some(b), Some(now));
            self.push(step);
        }
    }

    /// Session::markEdited (RFC 0021): a part loaded from a Sound shows when it has been edited since. A step that changes
    /// its chain, splits, plugins, the wires and mappings inside it or its own controls marks it, within that step, so
    /// undoing the edit unmarks it. Its seat (input, output, sends, fader) is not the Sound's.
    // A Sound load marks its source only after the load's own undo step is complete.
    fn mark_edited(&mut self, b: &Model) {
        let mut marked = Vec::new();
        for p in &self.parts {
            if p.from.sound.is_empty() || p.from.modified || self.loading.contains(&p.id) {
                continue;
            }
            let Some(bp) = b.parts.iter().find(|x| x.id == p.id) else { continue };
            if bp.from != p.from {
                continue;
            }
            let nodes = part_nodes(p);
            let mut changed = bp.chain != p.chain || bp.splits != p.splits || bp.groups != p.groups || part_nodes(bp) != nodes;
            for n in &nodes {
                let now = self.graph.node(*n).map(|h| &h.host);
                changed = changed || b.nodes.get(n).is_none_or(|was| now.is_none_or(|h| !Arc::ptr_eq(&was.1.host, h)));
            }
            let inside = |wires: &[Wire]| -> Vec<Wire> {
                wires.iter().filter(|w| nodes.contains(&w.from) && nodes.contains(&w.to)).map(|w| Wire { id: 0, ..w.clone() }).collect()
            };
            let own = |macros: &[Macro]| -> Vec<Macro> { macros.iter().filter(|m| m.part == p.id).cloned().collect() };
            let mapped = |all: &[Mapping]| -> Vec<(u32, u32, u32, u32)> {
                all.iter().filter(|m| nodes.contains(&m.source)).map(|m| (m.source, m.lane, m.target, m.param)).collect()
            };
            changed = changed
                || inside(&b.wires) != inside(&self.wires)
                || !same_macros(&own(&b.macros), &own(&self.controls.list))
                || mapped(&b.mappings) != mapped(&self.graph.mappings());
            if changed {
                marked.push(p.id);
            }
        }
        for p in self.parts.iter_mut().filter(|p| marked.contains(&p.id)) {
            p.from.modified = true;
        }
    }

    /// Session::markEdited(node): a parameter of a part's plugin set marks the part; not a change of its own, so the
    /// baseline takes it too and no extra step follows.
    pub(super) fn mark_edited_node(&mut self, node: u32) {
        let ids: Vec<u32> =
            self.parts.iter().filter(|p| !p.from.sound.is_empty() && !p.from.modified && part_nodes(p).contains(&node)).map(|p| p.id).collect();
        for id in ids {
            if let Some(p) = self.parts.iter_mut().find(|p| p.id == id) {
                p.from.modified = true;
            }
            if let Some(b) = &self.baseline {
                let mut b = (**b).clone();
                for x in b.parts.iter_mut().filter(|x| x.id == id) {
                    x.from.modified = true;
                }
                self.baseline = Some(Arc::new(b));
            }
            self.revision += 1;
            self.publish(ChangeKind::Graph, 0, 0, 0.0, false); // clients see the part marked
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
        self.serial += 1;
        (self.floor, self.saved) = (self.serial, self.serial);
        self.baseline = Some(Arc::new(self.model()));
        self.keep_saved_graph();
    }

    fn keep_saved_graph(&mut self) {
        self.saved_graph = SavedGraph { parts: self.parts.clone(), wires: self.wires.clone(), disabled: self.disabled.clone() };
    }
    /// The graph as last saved or opened.
    pub fn saved_graph(&self) -> &SavedGraph {
        &self.saved_graph
    }

    /// Session::state: the serial of what is there now, the last step's, or the floor with none left to undo.
    fn state(&self) -> u64 {
        self.undo.last().map_or(self.floor, |s| s.serial)
    }

    /// Says whether an edit, an undo, a redo or a load came between two calls: the two differ then.
    pub fn changes(&mut self) -> (u64, u64) {
        self.record_edits();
        (self.serial, self.state())
    }

    /// Session::markSaved: a save or an open. What is there now is saved, and the next edit is a step of its own, so
    /// undoing it comes back to here.
    pub(super) fn mark_saved(&mut self) {
        self.record();
        self.saved = self.state();
        self.mergeable = false;
        self.keep_saved_graph();
        self.saved_in_audition();
    }

    /// Session::unsaved: whether what is there now is not what was last saved.
    pub fn unsaved(&self) -> bool {
        if let Some(a) = &self.audition {
            return a.unsaved(); // an audition is no edit
        }
        self.state() != self.saved
    }

    /// An item picker's choice as a step of its own (RFC 0052), the map it changed part of it, not a step of its own.
    pub(super) fn push_choice(&mut self, label: String, choice: ChoiceStep) {
        let mut step = Step::new(label, String::new());
        step.choice = Some(Arc::new(choice));
        self.push(step);
        self.baseline = Some(Arc::new(self.model()));
    }

    /// A morph's version copied over the other (morph.rs): what each parameter was and is, as one step.
    pub(super) fn push_morph_copy(&mut self, label: &str, changes: Vec<(u32, u32, f64, f64, MorphEdit)>) {
        let mut step = Step::new(label.to_owned(), String::new());
        step.changes = changes.into_iter().map(|(node, param, from, to, morph)| ParameterChange { node, param, from, to, morph: Some(morph) }).collect();
        self.push(step);
        let nodes: BTreeSet<u32> = self.undo.last().map(|s| s.changes.iter().map(|c| c.node).collect()).unwrap_or_default();
        for node in nodes {
            self.mark_edited_node(node);
        }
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
                            merge_morph(&mut l.morph, c.morph);
                        }
                    } else {
                        last.to = step.to;
                        merge_morph(&mut last.morph, step.morph);
                    }
                    last.when = step.when;
                    self.serial += 1;
                    last.serial = self.serial;
                    self.redo.clear();
                    return;
                }
            }
        }
        self.serial += 1;
        step.serial = self.serial;
        self.undo.push(step);
        if self.undo.len() > HISTORY_DEPTH {
            self.floor = self.undo.remove(0).serial; // its held nodes go with it
        }
        self.redo.clear();
        self.mergeable = true;
        // Every step before a removal still holds the removed plugin, so count the plugins the whole history holds
        // that the graph no longer has, and drop the oldest steps past the limit.
        while self.undo.len() > 1 && self.held() > MAX_HELD_PLUGINS {
            self.floor = self.undo.remove(0).serial;
        }
    }
    fn held(&self) -> usize {
        let live: BTreeSet<_> = self.nodes.keys().filter_map(|&id| self.graph.node(id)).map(|n| Arc::as_ptr(&n.host)).collect();
        let models = self.undo.iter().flat_map(|s| [&s.before, &s.after]).flatten();
        let gone: BTreeSet<_> = models.flat_map(|m| m.nodes.values()).map(|n| Arc::as_ptr(&n.1.host)).filter(|h| !live.contains(h)).collect();
        gone.len()
    }

    /// Whether an undo or redo step, or what an audition set aside, holds this instance, to put it back as it is.
    pub(super) fn remembered(&self, host: &Arc<oscairn_engine_core::graph::Host>) -> bool {
        let steps = self.undo.iter().chain(&self.redo).flat_map(|s| [&s.before, &s.after]).flatten();
        steps.chain(self.audition.iter().flat_map(|a| a.models())).any(|m| m.nodes.values().any(|n| Arc::ptr_eq(&n.1.host, host)))
    }

    /// Session::setParameter: applyParameter, and a step when the value moved (one of the request's, in a group).
    pub fn set_parameter(&mut self, node: u32, param: u32, value: f64) -> Result<bool, String> {
        let before = self.parameter(node, param)?;
        let (ok, applied) = self.apply_parameter(node, param, value)?;
        if ok && self.quiet == 0 && applied != before {
            if self.grouping == 0 {
                self.record(); // an edit waiting for its step comes first (beginStep did, in a group)
            }
            let morph = self.edit_morph(node, param, before, applied);
            if let Some(e) = morph {
                self.note_written(node, param);
                self.morph_edited(e.from.is_some() != e.to.is_some())?;
            }
            let name = self.find_parameter(node, param).map_or_else(|_| param.to_string(), |p| p.name.to_string_lossy().into_owned());
            let label = self.nodes.get(&node).map_or(String::new(), |n| format!("{n} ")) + &name;
            if self.grouping > 0 {
                if self.grouped.is_empty() {
                    self.group_label = label;
                }
                self.grouped.push(ParameterChange { node, param, from: before, to: applied, morph });
            } else {
                let mut step = Step::new(label, format!("param:{node}:{param}"));
                (step.node, step.param, step.from, step.to, step.morph) = (node, param, before, applied, morph);
                self.push(step);
            }
            self.mark_edited_node(node);
        }
        Ok(ok)
    }

    /// `Session::Together`: join the edits in one operation into one undo step.
    pub fn begin_together(&mut self, label: &str) {
        self.record();
        if self.together == 0 {
            self.together_start = self.baseline.clone();
            self.together_label = label.to_owned();
        }
        self.together += 1;
    }

    pub fn end_together(&mut self) {
        if self.together == 0 {
            return;
        }
        self.together -= 1;
        if self.together > 0 || self.quiet > 0 {
            return;
        }
        let Some(start) = self.together_start.take() else { return };
        self.baseline = Some(start);
        let steps = self.undo.len();
        self.record();
        if self.undo.len() > steps && !self.together_label.is_empty() {
            if let Some(step) = self.undo.last_mut() {
                step.label = self.together_label.clone();
            }
        }
        self.together_label.clear();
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
                (step.node, step.param, step.from, step.to, step.morph) = (c.node, c.param, c.from, c.to, c.morph);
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
        if let Some(choice) = step.choice.clone() {
            if !self.apply_choice(&choice, true) {
                self.undo.push(step); // refused: the history stays
                return Ok(false);
            }
        } else if let (Some(before), Some(after)) = (&step.before, &step.after) {
            self.apply(after, before)?;
        } else if !step.changes.is_empty() {
            for c in step.changes.iter().rev() {
                if self.graph.contains(c.node) {
                    self.step_parameter(c.node, c.param, c.from, c.morph.map(|m| (m.control, m.from)))?;
                }
            }
        } else if self.graph.contains(step.node) {
            self.step_parameter(step.node, step.param, step.from, step.morph.map(|m| (m.control, m.from)))?;
        }
        self.redo.push(step);
        Ok(true)
    }

    /// Session::redo. False: nothing to redo.
    pub fn redo(&mut self) -> Result<bool, String> {
        self.record();
        let Some(step) = self.redo.pop() else { return Ok(false) };
        self.mergeable = false;
        if let Some(choice) = step.choice.clone() {
            if !self.apply_choice(&choice, false) {
                self.redo.push(step);
                return Ok(false);
            }
        } else if let (Some(before), Some(after)) = (&step.before, &step.after) {
            self.apply(before, after)?;
        } else if !step.changes.is_empty() {
            for c in &step.changes {
                if self.graph.contains(c.node) {
                    self.step_parameter(c.node, c.param, c.to, c.morph.map(|m| (m.control, m.to)))?;
                }
            }
        } else if self.graph.contains(step.node) {
            self.step_parameter(step.node, step.param, step.to, step.morph.map(|m| (m.control, m.to)))?;
        }
        self.undo.push(step);
        Ok(true)
    }

    /// Session::apply: the change from one model to the other, onto now, committed; the model after it the baseline.
    pub(super) fn apply(&mut self, from: &Model, to: &Model) -> Result<(), String> {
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
            let ringing = self.performance.leaving.remove(&id);
            if !playing(self, &t.1) {
                self.graph.restore(id, t.1.clone()).map_err(|r| r.0.to_owned())?;
                self.observe(id);
            } else if ringing {
                self.graph.set_retiring(id, to.disabled.contains(&id)); // still ringing out: it plays on, its notes held
                self.observe(id);
            }
            self.nodes.insert(id, t.0.clone());
        }
        for id in from.nodes.keys().chain(to.nodes.keys()).copied().collect::<BTreeSet<u32>>() {
            if self.graph.contains(id) && from.disabled.contains(&id) != to.disabled.contains(&id) {
                self.enable(id, !to.disabled.contains(&id));
            }
        }
        if from.off_modes != to.off_modes {
            self.off_modes = to.off_modes.iter().filter(|(n, _)| self.nodes.contains_key(n)).map(|(&n, &m)| (n, m)).collect();
        }

        // A part changes only in what the step changed: undoing a rename keeps a level a scene set since.
        patch(
            &mut self.parts,
            &from.parts,
            &to.parts,
            |p| p.id,
            |a, b| a == b,
            |n, f, t| {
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
                field(&mut n.splits, &f.splits, &t.splits);
                field(&mut n.output, &f.output, &t.output);
                field(&mut n.bus, &f.bus, &t.bus);
                field(&mut n.sends, &f.sends, &t.sends);
                field(&mut n.level, &f.level, &t.level);
                field(&mut n.pan, &f.pan, &t.pan);
                field(&mut n.mute, &f.mute, &t.mute);
                field(&mut n.solo, &f.solo, &t.solo);
                field(&mut n.from, &f.from, &t.from);
                field(&mut n.key, &f.key, &t.key);
                field(&mut n.groups, &f.groups, &t.groups);
            },
        );
        // User wires by ID; a part's own wires are rebuilt from it, keeping a changed Mix.
        let mut rebuilt = user_wires(&self.wires);
        patch(&mut rebuilt, &user_wires(&from.wires), &user_wires(&to.wires), |w| w.id, |a, b| a == b, |n, _, t| *n = t.clone());
        let (from_part, to_part) = (part_wires(&from.wires), part_wires(&to.wires));
        // One of a part the step took away goes with it: its plugins may still be here, in another part.
        for w in self.wires.iter().filter(|w| w.owner == WireOwner::Part && self.parts.iter().any(|p| p.id == w.part)) {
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

        patch(&mut self.scenes.list, &from.scenes, &to.scenes, |s| s.id, |a, b| a == b, |n, _, t| n.clone_from(t));
        self.scenes.forget_gone(); // a scene the step took away is not the selected one, as when it is removed
        if from.untouched != to.untouched {
            self.scenes.untouched.clone_from(&to.untouched);
        }
        if from.untouched_parts != to.untouched_parts {
            self.scenes.untouched_parts.clone_from(&to.untouched_parts);
            self.controller.invalidate();
        }
        self.patch_controls(&from.macros, &to.macros);
        if from.pads != to.pads {
            self.pads = to.pads; // held pads keep the notes they started (issue 959), as with set_pad_map
        }
        if from.master != to.master {
            (self.master_level, self.master_pan) = to.master;
        }
        if from.key != to.key {
            self.key = to.key;
        }
        if from.roles != to.roles {
            self.roles = to.roles.iter().filter(|(n, _)| self.nodes.contains_key(n)).map(|(&n, r)| (n, r.clone())).collect();
        }
        if from.item_choices != to.item_choices {
            self.item_choices = to.item_choices.iter().filter(|(n, _)| self.nodes.contains_key(n)).map(|(&n, c)| (n, c.clone())).collect();
        }
        if from.assignments != to.assignments {
            self.physical.assignments.clone_from(&to.assignments);
        }
        if from.unlinked != to.unlinked {
            self.physical.unlinked.clone_from(&to.unlinked);
            self.controller.set_unlinked(&self.physical.unlinked);
        }
        if from.momentary != to.momentary {
            self.physical.momentary.clone_from(&to.momentary);
            self.controller.invalidate();
        }
        self.set_poly_aftertouch(to.poly_aftertouch);
        self.set_input_controls(to.controls);
        self.physical.play.clone_from(&to.play);
        if from.mappings != to.mappings {
            for m in self.graph.mappings() {
                self.graph.unmap_param_target(m.source, m.lane);
            }
            for m in &to.mappings {
                if !(self.graph.contains(m.source) && self.graph.contains(m.target)) {
                    continue;
                }
                self.graph.map_param_target(m.source, m.lane, m.target, m.param).map_err(|r| r.0.to_owned())?;
            }
        }
        self.next_part = self.parts.iter().map(|p| p.id + 1).fold(self.next_part, u32::max);

        super::parts::fit_groups(&mut self.parts, &self.controls.list);
        self.build_parts()?;
        self.sync_wires()?;
        // A split's nodes follow its kind and lanes.
        let splits: Vec<_> = self.parts.iter().flat_map(|p| p.splits.iter().cloned()).collect();
        for split in splits {
            if split.kind == SplitKind::Ports {
                continue; // its plugin has no mode
            }
            let mode = match split.kind {
                SplitKind::LeftRight => 0.0,
                SplitKind::MidSide => 1.0,
                _ => 2.0,
            };
            if split.splitter != 0 && self.graph.contains(split.splitter) {
                self.apply_parameter(split.splitter, 1, mode)?;
                self.apply_parameter(split.splitter, 2, split.lanes.len().clamp(2, 4) as f64)?;
            }
            if split.joiner != 0 && self.graph.contains(split.joiner) {
                self.apply_parameter(split.joiner, 1, mode)?;
            }
        }
        // A plugin switched on or off or its off mode changed is played, undone or redone too: it fades (issue 477).
        if from.disabled != to.disabled || from.off_modes != to.off_modes {
            self.ramp_gains = true;
        }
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
            if only(&|r| r.sends.clone_from(&p.sends)) {
                return (format!("{} sends", p.name), key + "sends");
            }
            if only(&|r| r.solo = p.solo) {
                return plain(format!("{} solo", p.name));
            }
            if only(&|r| r.name.clone_from(&p.name)) {
                return (format!("Rename {}", p.name), key + "name");
            }
            if only(&|r| r.splits.clone_from(&p.splits)) {
                return (format!("{} lanes", p.name), key + "lanes");
            }
            if only(&|r| r.groups.clone_from(&p.groups)) {
                return plain(format!("{} groups", p.name));
            }
            if only(&|r| r.input = p.input.clone()) {
                return plain(format!("{} input", p.name));
            }
            return plain(format!("Edit {}", p.name));
        }
        [] => {}
        _ => return plain("Edit parts".to_owned()),
    }
    if let Some(id) = b.disabled.difference(&a.disabled).next() {
        return plain(format!("Turn off {}", name_of(*id)));
    }
    if let Some(id) = a.disabled.difference(&b.disabled).next() {
        return plain(format!("Turn on {}", name_of(*id)));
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
    if a.scenes != b.scenes {
        if a.scenes.len() < b.scenes.len() {
            return plain(format!("Add scene {}", b.scenes.last().map_or("", |s| s.name.as_str())));
        }
        if a.scenes.len() > b.scenes.len() {
            return plain("Remove a scene".to_owned());
        }
        if let Some((_, s)) = a.scenes.iter().zip(&b.scenes).find(|(x, y)| x != y) {
            return plain(format!("Scene {}", s.name));
        }
    }
    if a.untouched != b.untouched || a.untouched_parts != b.untouched_parts {
        return plain("What scenes leave alone".to_owned());
    }
    if !same_macros(&a.macros, &b.macros) {
        if a.macros.len() < b.macros.len() {
            return plain(format!("Add control {}", b.macros.last().map_or("", |m| m.name.as_str())));
        }
        if a.macros.len() > b.macros.len() {
            return plain("Remove a control".to_owned());
        }
        if let Some((_, m)) = a.macros.iter().zip(&b.macros).find(|(x, y)| !super::controls::same_macro(x, y)) {
            return (format!("Control {}", m.name), format!("macro:{}", m.id));
        }
    }
    if a.pads != b.pads {
        return ("Pads".to_owned(), "pads".to_owned());
    }
    if a.key != b.key {
        return plain("Key".to_owned());
    }
    if a.master != b.master {
        return ("Master".to_owned(), "master".to_owned());
    }
    if a.roles != b.roles {
        return plain("Node role".to_owned());
    }
    if a.off_modes != b.off_modes {
        return plain("Node off mode".to_owned());
    }
    if a.item_choices != b.item_choices {
        return plain("Item choices".to_owned());
    }
    if (&a.assignments, &a.unlinked, &a.momentary) != (&b.assignments, &b.unlinked, &b.momentary) {
        return plain("Physical controls".to_owned());
    }
    if a.poly_aftertouch != b.poly_aftertouch {
        return plain("Aftertouch".to_owned());
    }
    if a.controls != b.controls {
        return plain(if a.controls { "Controls off" } else { "Controls on" }.to_owned());
    }
    if a.play != b.play {
        return plain("Play view".to_owned());
    }
    plain("Parameter mapping".to_owned())
}

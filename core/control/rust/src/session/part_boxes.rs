// SPDX-License-Identifier: AGPL-3.0-or-later
//! A part's boxes together (RFC 0011): groups, and a box or a group moved to another part, copied into several, or shared
//! on a bus. Each of the last three is one edit, committed as one undo step; one that fails leaves everything as it was.

use super::parts::{chain_at, each_chain_mut, holds, span};
use super::performance::load::TemporaryDirectory;
use super::performance::sounds::next_free_name;
use super::{sends_audio, takes_audio, AssignmentKind, ChainPlace, Group, InputKind, Macro, MacroTarget, PartInput, Session, TargetKind, Wire, WireOwner, WireRef};
use super::SPLIT_MARK;
use std::collections::{BTreeMap, BTreeSet};

/// What is moved, copied or shared: one of the part's plugins, or one of its groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boxes {
    Node(u32),
    Group(u32),
}

/// A control that is about these plugins alone: every target one of their parameters, and driven by none of the others.
fn only_about(m: &Macro, nodes: &[u32]) -> bool {
    !m.targets.is_empty()
        && m.targets.iter().all(|t| t.kind == TargetKind::Parameter && nodes.contains(&t.node))
        && (m.source_node == 0 || nodes.contains(&m.source_node))
}

impl Session {
    /// An edit of several steps as one, committed inside and one step to undo; when it fails, all of it is taken back.
    fn transact<T>(&mut self, label: &str, edit: impl FnOnce(&mut Session) -> Result<T, String>) -> Result<T, String> {
        self.begin_together(label);
        let before = self.model();
        let result = edit(self).and_then(|t| self.commit().map(|()| t));
        if result.is_err() {
            let _ = self.apply(&self.model(), &before);
        }
        self.end_together();
        result
    }

    /// The entries `from` to `to` of a chain of the part as a group.
    pub fn add_group(&mut self, part: u32, place: ChainPlace, from: u32, to: u32, name: &str) -> Result<u32, String> {
        let mut p = self.find_part(part)?.clone();
        let run = (from <= to).then(|| chain_at(&mut p, place).map(|c| c.get(from as usize..=to as usize).map(<[u32]>::to_vec))).transpose()?.flatten();
        let Some(entries) = run else { return Err("chain position out of range".into()) };
        if p.groups.iter().any(|g| g.entries.iter().any(|e| entries.contains(e))) {
            return Err("one of these is in a group already".into());
        }
        let id = next_group(&p.groups)?;
        self.edit_group(part, |groups| groups.push(Group { id, name: name.to_owned(), entries, knobs: Vec::new() }))?;
        Ok(id)
    }

    /// A group taken apart: its boxes stay in the chain, and its knobs stay the part's controls.
    pub fn remove_group(&mut self, part: u32, group: u32) -> Result<(), String> {
        self.group(part, group)?;
        self.edit_group(part, |groups| groups.retain(|g| g.id != group))
    }

    pub fn set_group_name(&mut self, part: u32, group: u32, name: &str) -> Result<(), String> {
        self.group(part, group)?;
        self.edit_group(part, |groups| groups.iter_mut().filter(|g| g.id == group).for_each(|g| name.clone_into(&mut g.name)))
    }

    /// A knob on the group for a parameter in it: one of the part's controls, at the value the parameter has now.
    pub fn add_group_knob(&mut self, part: u32, group: u32, node: u32, param: u32, name: &str) -> Result<u32, String> {
        if !self.group_nodes(part, &self.group(part, group)?.entries.clone())?.contains(&node) {
            return Err("the plugin is not in this group".into());
        }
        let target = MacroTarget { kind: TargetKind::Parameter, node, param, ..MacroTarget::default() };
        let (now, own) = (self.current_fraction(&target)?, self.find_parameter(node, param)?.name.to_string_lossy().into_owned());
        let id = self.add_macro(if name.is_empty() { &own } else { name }, part)?;
        let made = self.set_macro_targets(id, &[target]).and_then(|()| {
            self.controls.list.iter_mut().filter(|m| m.id == id).for_each(|m| m.value = now.clamp(0.0, 1.0));
            self.edit_group(part, |groups| groups.iter_mut().filter(|g| g.id == group).for_each(|g| g.knobs.push(id)))
        });
        if let Err(e) = made {
            self.remove_macro(id)?;
            return Err(e);
        }
        Ok(id)
    }

    fn group(&self, part: u32, id: u32) -> Result<&Group, String> {
        self.find_part(part)?.groups.iter().find(|g| g.id == id).ok_or_else(|| "unknown group".to_owned())
    }
    fn edit_group(&mut self, part: u32, edit: impl FnOnce(&mut Vec<Group>)) -> Result<(), String> {
        self.edit_wires(|s| {
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == part) {
                edit(&mut p.groups);
            }
            Ok(())
        })
    }
    /// Every plugin under these entries, those in a split's lanes and the split's own too.
    fn group_nodes(&self, part: u32, entries: &[u32]) -> Result<BTreeSet<u32>, String> {
        let p = self.find_part(part)?;
        let (mut out, mut left, mut seen) = (BTreeSet::new(), entries.to_vec(), BTreeSet::new());
        while let Some(e) = left.pop() {
            if e & SPLIT_MARK == 0 {
                out.insert(e);
            } else if let Some(s) = p.splits.iter().find(|s| SPLIT_MARK | s.id == e).filter(|_| seen.insert(e)) {
                out.extend([s.splitter, s.joiner].into_iter().filter(|&n| n != 0));
                left.extend(s.lanes.iter().flat_map(|l| l.chain.iter().copied()));
            }
        }
        Ok(out)
    }

    /// The plugins chosen, in the chain's order, and what they are called.
    fn chosen(&self, part: u32, boxes: Boxes) -> Result<(Vec<u32>, String), String> {
        match boxes {
            Boxes::Node(node) => {
                if node & SPLIT_MARK != 0 || !holds(self.find_part(part)?, node) {
                    return Err("the node is not in this part".into());
                }
                Ok((vec![node], self.nodes.get(&node).cloned().unwrap_or_default()))
            }
            Boxes::Group(id) => {
                let g = self.group(part, id)?;
                // shortcut: a group with a split in it stays in its part; carry the split's lanes over when someone needs it.
                if g.entries.iter().any(|e| e & SPLIT_MARK != 0) {
                    return Err("a group with a split in it stays in its part".into());
                }
                Ok((g.entries.clone(), g.name.clone()))
            }
        }
    }

    /// Where the boxes go in a part's own chain: effects at its end, an instrument before the first box its sound could
    /// pass through, MIDI effects first. Never inside a group.
    fn arrival(&self, part: u32, nodes: &[u32]) -> Result<usize, String> {
        let p = self.find_part(part)?;
        let at = if nodes.iter().all(|&n| takes_audio(&self.graph, n)) {
            p.chain.len()
        } else if nodes.iter().any(|&n| sends_audio(&self.graph, n)) {
            p.chain.iter().position(|&e| e & SPLIT_MARK != 0 || takes_audio(&self.graph, e)).unwrap_or(p.chain.len())
        } else {
            0
        };
        let around = p.groups.iter().filter_map(|g| span(&p.chain, &g.entries)).find(|&(low, high)| low < at && at <= high);
        Ok(around.map_or(at, |(low, _)| low))
    }

    /// The boxes into a part's own chain at their place, with their group.
    fn arrive(&mut self, part: u32, nodes: &[u32], group: Option<Group>) -> Result<(), String> {
        let at = self.arrival(part, nodes)?;
        if let Some(p) = self.parts.iter_mut().find(|p| p.id == part) {
            p.chain.splice(at..at, nodes.iter().copied());
            if let Some(g) = group {
                let id = next_group(&p.groups)?;
                p.groups.push(Group { id, ..g });
            }
        }
        self.build_parts()
    }

    /// A plugin or a group of the part to another part, with its settings, its user wires, and the part's controls that are
    /// about it alone; the part's other controls let go of it.
    pub fn move_boxes(&mut self, part: u32, boxes: Boxes, to: u32) -> Result<(), String> {
        let (_, name) = self.chosen(part, boxes)?;
        self.transact(&format!("Move {name}"), |s| s.take_boxes(part, boxes, to))
    }

    fn take_boxes(&mut self, part: u32, boxes: Boxes, to: u32) -> Result<(), String> {
        let (nodes, _) = self.chosen(part, boxes)?;
        self.find_part(to)?;
        if to == part {
            return Err("it is in this part already".into());
        }
        // A control another one drives stays with that one.
        let driven: BTreeSet<u32> =
            self.controls.list.iter().flat_map(|m| &m.targets).filter(|t| t.kind == TargetKind::Macro).map(|t| t.macro_id).collect();
        let goes: BTreeSet<u32> =
            self.controls.list.iter().filter(|m| m.part == part && !driven.contains(&m.id) && only_about(m, &nodes)).map(|m| m.id).collect();
        for m in self.controls.list.iter_mut().filter(|m| m.part == part) {
            if goes.contains(&m.id) {
                m.part = to;
            } else {
                m.targets.retain(|t| !(t.kind == TargetKind::Parameter && nodes.contains(&t.node)));
            }
        }
        let let_go: Vec<u32> =
            self.controls.list.iter().filter(|m| m.part == part && nodes.contains(&m.source_node)).map(|m| m.id).collect();
        for id in let_go {
            self.set_macro_source(id, 0, 0)?;
        }
        // The part's own physical controls go with what they play, unless the other part has its own there.
        let taken: BTreeSet<String> = self.physical.assignments.iter().filter(|o| o.part == to).map(|o| o.control.clone()).collect();
        self.physical.assignments.retain_mut(|o| {
            let ours = match o.target.kind {
                AssignmentKind::Parameter => nodes.contains(&o.target.node),
                AssignmentKind::Control => goes.contains(&o.target.id),
                _ => false,
            };
            if o.part != part || !ours {
                return true;
            }
            o.part = to;
            !taken.contains(&o.control)
        });
        self.edit_wires(|s| {
            let mut group = None;
            if let Some(p) = s.parts.iter_mut().find(|p| p.id == part) {
                each_chain_mut(p, |c| c.retain(|n| !nodes.contains(n)));
                if let Boxes::Group(id) = boxes {
                    group = p.groups.iter().position(|g| g.id == id).map(|at| p.groups.remove(at));
                }
            }
            s.arrive(to, &nodes, group)
        })?;
        self.controller.invalidate();
        Ok(())
    }

    /// A plugin or a group of the part copied into other parts: each copy an instance of its own with the settings, the
    /// user wires and what the scenes hold of it, and a group's copy with knobs of its own. The new nodes, by part.
    pub fn copy_boxes(&mut self, part: u32, boxes: Boxes, to: &[u32]) -> Result<Vec<Vec<u32>>, String> {
        let (nodes, name) = self.chosen(part, boxes)?;
        let to: Vec<u32> = to.iter().enumerate().filter(|(i, p)| !to.iter().take(*i).any(|q| q == *p)).map(|(_, &p)| p).collect();
        if to.is_empty() {
            return Err("choose the parts it is copied into".into());
        }
        for &p in &to {
            self.find_part(p)?;
        }
        // shortcut: a sound of a shared instrument is its engine's, not a plugin's state; save the part as a Sound instead.
        if nodes.iter().any(|&n| self.graph.node(n).is_none_or(|x| x.host.context().is_some())) {
            return Err("a shared instrument is copied as a Sound: save the part and load it".into());
        }
        let group = match boxes {
            Boxes::Group(id) => Some(self.group(part, id)?.clone()),
            Boxes::Node(_) => None,
        };
        self.transact(&format!("Copy {name}"), |s| {
            let kept = TemporaryDirectory::new()?;
            for &n in &nodes {
                let host = s.graph.node(n).ok_or("unknown node")?.host.clone();
                host.save_snapshot(&kept.path.join(n.to_string()).to_string_lossy()).map_err(|f| f.message)?;
            }
            let users: Vec<Wire> =
                s.wires.iter().filter(|w| w.owner == WireOwner::User && (nodes.contains(&w.from) || nodes.contains(&w.to))).cloned().collect();
            to.iter().map(|&into| s.copy_into(into, &nodes, group.as_ref(), &users, &kept)).collect()
        })
    }

    fn copy_into(&mut self, into: u32, nodes: &[u32], group: Option<&Group>, users: &[Wire], kept: &TemporaryDirectory) -> Result<Vec<u32>, String> {
        let mut copies = BTreeMap::new();
        for &n in nodes {
            let name = next_free_name(self.nodes.get(&n).map_or("", String::as_str), |c| self.nodes.values().any(|x| x == c));
            let host = &self.graph.node(n).ok_or("unknown node")?.host;
            let (path, plugin) = host.descriptor(|d| (d.path.to_string_lossy().into_owned(), d.id.to_string_lossy().into_owned()));
            let copy = self.add_instance(&name, &path, &plugin)?;
            copies.insert(n, copy);
            let host = self.graph.node(copy).ok_or("unknown node")?.host.clone();
            host.load_snapshot(&kept.path.join(n.to_string()).to_string_lossy()).map_err(|f| f.message)?;
            // Values asked for that the plugin has not been sent yet are not in its state.
            let waiting: Vec<(u32, f64)> = self.pending.range((n, 0)..=(n, u32::MAX)).filter_map(|(&(_, p), _)| Some((p, self.parameter(n, p).ok()?))).collect();
            for (param, value) in waiting {
                self.apply_value(copy, param, value, false)?;
            }
            self.observe(copy);
            if self.disabled.contains(&n) {
                self.enable(copy, false);
            }
            if let Some(&mode) = self.off_modes.get(&n) {
                self.off_modes.insert(copy, mode);
            }
            if let Some(role) = self.roles.get(&n).cloned() {
                self.roles.insert(copy, role);
            }
            if let Some(choices) = self.item_choices.get(&n).cloned() {
                self.item_choices.insert(copy, choices);
            }
            let untouched: Vec<_> = self.scenes.untouched.iter().filter(|u| u.0 == n).map(|u| (copy, u.1)).collect();
            self.scenes.untouched.extend(untouched);
        }
        let new = |n: u32| copies.get(&n).copied().unwrap_or(n);
        let ours = |r: &WireRef| r.part == 0 && (copies.contains_key(&r.from) || copies.contains_key(&r.to));
        let moved = |r: &WireRef| WireRef { from: new(r.from), to: new(r.to), ..*r };
        for scene in &mut self.scenes.list {
            let values: Vec<_> = scene.values.iter().filter_map(|&((n, p), v)| Some(((*copies.get(&n)?, p), v))).collect();
            scene.values.extend(values);
            let off: Vec<u32> = scene.off.iter().filter_map(|n| copies.get(n).copied()).collect();
            scene.off.extend(off);
            let wires: Vec<_> = scene.off_wires.iter().filter(|r| ours(r)).map(moved).collect();
            scene.off_wires.extend(wires);
            let mixes: Vec<_> = scene.wires.iter().filter(|m| ours(&m.wire)).map(|m| super::WireMix { wire: moved(&m.wire), ..m.clone() }).collect();
            scene.wires.extend(mixes);
        }
        let knobs: Vec<Macro> = group.map_or(Vec::new(), |g| {
            let mine = |m: &&Macro| g.knobs.contains(&m.id) && only_about(m, nodes);
            self.controls.list.iter().filter(mine).cloned().collect()
        });
        let mut made = Vec::new();
        for m in knobs {
            let id = self.controls.next;
            self.controls.next += 1;
            let mut copy = Macro { id, part: into, source_node: if m.source_node == 0 { 0 } else { new(m.source_node) }, ..m.clone() };
            for t in &mut copy.targets {
                t.node = new(t.node);
            }
            for scene in &mut self.scenes.list {
                let at = scene.macros.iter().find(|v| v.0 == m.id).map(|v| (id, v.1));
                scene.macros.extend(at);
            }
            self.controls.list.push(copy);
            made.push(id);
        }
        let list: Vec<u32> = nodes.iter().map(|&n| new(n)).collect();
        let group = group.map(|g| Group { id: 0, name: g.name.clone(), entries: list.clone(), knobs: made });
        self.edit_wires(|s| {
            for w in users {
                s.wires.push(Wire { id: s.next_wire, from: new(w.from), to: new(w.to), ..w.clone() });
                s.next_wire += 1;
            }
            s.arrive(into, &list, group)
        })?;
        Ok(list)
    }

    /// An effect or a group of effects of the part shared: moved onto a bus (a new one when `bus` is none), fed by the
    /// chosen parts, each by a send at a level or, with none, by its output. The bus.
    pub fn share_boxes(&mut self, part: u32, boxes: Boxes, bus: Option<u32>, name: &str, from: &[(u32, Option<f64>)]) -> Result<u32, String> {
        let (nodes, own) = self.chosen(part, boxes)?;
        if from.is_empty() {
            return Err("choose the parts that feed the bus".into());
        }
        if !nodes.iter().all(|&n| takes_audio(&self.graph, n) && sends_audio(&self.graph, n)) {
            return Err("only effects are shared on a bus".into());
        }
        if let Some(bus) = bus {
            self.find_bus(bus)?;
        }
        self.transact(&format!("Share {own}"), |s| {
            let bus = match bus {
                Some(bus) => bus,
                None => s.add_part(if name.is_empty() { &own } else { name }, PartInput { kind: InputKind::Bus, ..PartInput::default() }, None)?,
            };
            s.take_boxes(part, boxes, bus)?;
            for &(feed, level) in from {
                match level {
                    Some(level) => s.set_send(feed, bus, Some(level))?,
                    None => s.set_part_output(feed, bus, None)?,
                }
            }
            Ok(bus)
        })
    }
}

fn next_group(groups: &[Group]) -> Result<u32, String> {
    groups.iter().map(|g| g.id).max().unwrap_or(0).checked_add(1).ok_or_else(|| "too many groups".to_owned())
}
